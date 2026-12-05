//! Three-finger drag for Precision Touchpad (PTP) output.
//!
//! macOS offers "three-finger drag" (Accessibility → Pointer Control) natively,
//! and in MT2 passthrough mode the host handles it. Windows and Linux have no
//! equivalent, so in PTP mode we synthesize it in firmware: while exactly three
//! fingers rest on the pad and move together, the host sees a *single* contact
//! that follows the fingers' centroid with Button 1 held — i.e. an ordinary
//! click-and-drag on a clickpad. Lifting the fingers releases the button.
//!
//! State machine (one `process()` call per 4 ms output tick):
//!
//! ```text
//!  Passthrough ──3 fingers land──▶ Pending ──centroid moves > threshold──▶ Dragging
//!       ▲                            │  │                                    │
//!       │            4+ fingers ◀────┘  └── <3 fingers ──▶ Suppress ◀── Releasing
//!       └────────────── all fingers lifted ◀─────────────────┘                ▲
//!                                            fingers lifted / grace expired ──┘
//! ```
//!
//! * **Pending** waits for real movement so 3-finger taps and 4-finger swipes
//!   (fingers usually land one by one) don't produce a spurious click. While
//!   pending, at most one previously reported contact (the "anchor") is kept
//!   frozen in place; the others are lifted. Keeping one contact alive avoids
//!   the host seeing a short 1- or 2-finger tap (which would click).
//! * **Dragging** reports a single contact (the anchor, or a fresh one at the
//!   centroid) moving by the centroid's deltas, with the button held. A short
//!   grace period tolerates momentary finger-count glitches.
//! * **Releasing** sends button-up, then lifts the contact.
//! * **Suppress** reports nothing until every finger has left the pad, so the
//!   fingers still lifting after a drag don't turn into a scroll or a tap.
//!
//! Coordinates are PTP logical units (unsigned, 0 = top-left).

/// Maximum contacts in a PTP report.
pub const MAX_CONTACTS: usize = 5;

/// One PTP contact slot.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Contact {
    pub confidence: bool,
    pub tip: bool,
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// One PTP frame: contacts plus the physical (or synthetic) button state.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Frame {
    pub contacts: [Contact; MAX_CONTACTS],
    pub count: u8,
    pub button: bool,
}

impl Frame {
    /// Append a contact (ignored when full).
    pub fn push(&mut self, c: Contact) {
        if (self.count as usize) < MAX_CONTACTS {
            self.contacts[self.count as usize] = c;
            self.count += 1;
        }
    }

    fn active(&self) -> &[Contact] {
        &self.contacts[..(self.count as usize).min(MAX_CONTACTS)]
    }

    /// Number of contacts with the tip switch set (fingers on the surface).
    pub fn tips(&self) -> u8 {
        self.active().iter().filter(|c| c.tip).count() as u8
    }

    /// Centroid of tip-down contacts, or `None` if there are none.
    fn centroid(&self) -> Option<(i32, i32)> {
        let (mut sx, mut sy, mut n) = (0i32, 0i32, 0i32);
        for c in self.active().iter().filter(|c| c.tip) {
            sx += c.x as i32;
            sy += c.y as i32;
            n += 1;
        }
        (n > 0).then(|| (sx / n, sy / n))
    }
}

/// Tunables. Units are PTP logical units (~47.6 units/mm on the MT2 mapping)
/// and 4 ms ticks.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Logical X maximum (contacts are clamped to `0..=x_max`).
    pub x_max: u16,
    /// Logical Y maximum.
    pub y_max: u16,
    /// Centroid travel (max of |dx|, |dy|) needed to start a drag.
    pub start_threshold: u16,
    /// A freshly created drag contact starts no lower than this Y, keeping the
    /// button press out of the host's bottom-edge right-click zone.
    pub max_start_y: u16,
    /// Ticks the drag survives with a finger count other than three.
    pub grace_ticks: u8,
}

impl Config {
    /// Defaults for the Magic Trackpad 2 → PTP mapping (7612 × 5065 units).
    pub const fn mt2() -> Self {
        Self {
            x_max: 7612,
            y_max: 5065,
            start_threshold: 70, // ≈ 1.5 mm
            max_start_y: 3800,   // ≈ 75 % of the pad height
            grace_ticks: 12,     // ≈ 48 ms
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Passthrough,
    Pending {
        anchor: Option<Contact>,
        cx0: i32,
        cy0: i32,
    },
    Dragging {
        contact: Contact,
        /// Accumulated position (unclamped would drift; we clamp on output).
        px: i32,
        py: i32,
        prev: Option<(i32, i32)>,
        grace: u8,
    },
    /// Button-up was sent; next tick lifts `contact`.
    Releasing {
        contact: Contact,
    },
    Suppress,
}

/// Three-finger drag filter applied to PTP frames.
pub struct ThreeFingerDrag {
    cfg: Config,
    state: State,
    prev_in_tips: u8,
    last_out: Frame,
}

impl ThreeFingerDrag {
    pub const fn new(cfg: Config) -> Self {
        Self {
            cfg,
            state: State::Passthrough,
            prev_in_tips: 0,
            last_out: Frame {
                contacts: [Contact {
                    confidence: false,
                    tip: false,
                    id: 0,
                    x: 0,
                    y: 0,
                }; MAX_CONTACTS],
                count: 0,
                button: false,
            },
        }
    }

    /// True while a synthetic drag holds the button.
    pub fn is_dragging(&self) -> bool {
        matches!(self.state, State::Dragging { .. })
    }

    /// Filter one input frame. With `enabled == false`, frames pass through
    /// unchanged once any in-progress drag has been cleanly released.
    pub fn process(&mut self, input: &Frame, enabled: bool) -> Frame {
        let tips = input.tips();
        let out = self.step(input, tips, enabled);
        self.prev_in_tips = tips;
        self.last_out = out;
        out
    }

    fn step(&mut self, input: &Frame, tips: u8, enabled: bool) -> Frame {
        match self.state {
            State::Passthrough => {
                if enabled && tips == 3 && self.prev_in_tips < 3 {
                    let (cx0, cy0) = input.centroid().unwrap_or((0, 0));
                    // Keep the top-most contact the host already knows about.
                    let anchor = self
                        .last_out
                        .active()
                        .iter()
                        .filter(|c| c.tip)
                        .min_by_key(|c| c.y)
                        .copied();
                    self.state = State::Pending { anchor, cx0, cy0 };
                    let mut out = Frame {
                        button: input.button,
                        ..Frame::default()
                    };
                    for c in self.last_out.active().iter().filter(|c| c.tip) {
                        if Some(c.id) == anchor.map(|a| a.id) {
                            out.push(*c);
                        } else {
                            out.push(Self::lifted(*c));
                        }
                    }
                    out
                } else {
                    *input
                }
            }

            State::Pending { anchor, cx0, cy0 } => {
                if tips >= 4 || !enabled {
                    self.state = State::Passthrough;
                    return *input;
                }
                if tips < 3 {
                    self.state = State::Suppress;
                    let mut out = Frame {
                        button: input.button,
                        ..Frame::default()
                    };
                    if let Some(a) = anchor {
                        out.push(Self::lifted(a));
                    }
                    return out;
                }
                let (cx, cy) = input.centroid().unwrap_or((cx0, cy0));
                let moved = (cx - cx0).abs().max((cy - cy0).abs());
                if moved > self.cfg.start_threshold as i32 {
                    let contact = anchor.unwrap_or_else(|| {
                        let id = input
                            .active()
                            .iter()
                            .find(|c| c.tip)
                            .map(|c| c.id)
                            .unwrap_or(0);
                        Contact {
                            confidence: true,
                            tip: true,
                            id,
                            x: cx.clamp(0, self.cfg.x_max as i32) as u16,
                            y: cy.clamp(0, self.cfg.max_start_y as i32) as u16,
                        }
                    });
                    self.state = State::Dragging {
                        contact,
                        px: contact.x as i32,
                        py: contact.y as i32,
                        prev: Some((cx, cy)),
                        grace: 0,
                    };
                    return Self::single(contact, true);
                }
                let mut out = Frame {
                    button: input.button,
                    ..Frame::default()
                };
                if let Some(a) = anchor {
                    out.push(a);
                }
                out
            }

            State::Dragging {
                mut contact,
                mut px,
                mut py,
                mut prev,
                mut grace,
            } => {
                if tips == 0 {
                    self.state = State::Releasing { contact };
                    return Self::single(contact, false);
                }
                if tips == 3 {
                    let (cx, cy) = input.centroid().unwrap_or((0, 0));
                    if let Some((lx, ly)) = prev {
                        px = (px + cx - lx).clamp(0, self.cfg.x_max as i32);
                        py = (py + cy - ly).clamp(0, self.cfg.y_max as i32);
                    }
                    prev = Some((cx, cy));
                    grace = 0;
                } else {
                    // Finger count glitch or partial lift: freeze and re-baseline
                    // the centroid when three fingers are back.
                    prev = None;
                    grace = grace.saturating_add(1);
                    if grace > self.cfg.grace_ticks {
                        self.state = State::Releasing { contact };
                        return Self::single(contact, false);
                    }
                }
                contact.x = px as u16;
                contact.y = py as u16;
                self.state = State::Dragging {
                    contact,
                    px,
                    py,
                    prev,
                    grace,
                };
                Self::single(contact, true)
            }

            State::Releasing { contact } => {
                self.state = if tips == 0 {
                    State::Passthrough
                } else {
                    State::Suppress
                };
                Self::single(Self::lifted(contact), false)
            }

            State::Suppress => {
                if tips == 0 {
                    self.state = State::Passthrough;
                    *input
                } else {
                    Frame {
                        button: input.button,
                        ..Frame::default()
                    }
                }
            }
        }
    }

    fn lifted(c: Contact) -> Contact {
        Contact {
            confidence: true,
            tip: false,
            ..c
        }
    }

    fn single(c: Contact, button: bool) -> Frame {
        let mut f = Frame {
            button,
            ..Frame::default()
        };
        f.push(c);
        f
    }
}
