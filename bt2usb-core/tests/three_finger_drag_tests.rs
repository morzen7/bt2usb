use bt2usb_core::three_finger_drag::*;

fn c(id: u8, x: u16, y: u16) -> Contact {
    Contact {
        confidence: true,
        tip: true,
        id,
        x,
        y,
    }
}

fn frame(contacts: &[Contact]) -> Frame {
    let mut f = Frame::default();
    for &x in contacts {
        f.push(x);
    }
    f
}

fn three(dx: u16, dy: u16) -> Frame {
    frame(&[
        c(1, 1000 + dx, 1000 + dy),
        c(2, 1500 + dx, 1000 + dy),
        c(3, 2000 + dx, 1000 + dy),
    ])
}

fn tfd() -> ThreeFingerDrag {
    ThreeFingerDrag::new(Config::mt2())
}

#[test]
fn single_finger_passes_through() {
    let mut d = tfd();
    let f = frame(&[c(1, 100, 200)]);
    assert_eq!(d.process(&f, true), f);
}

#[test]
fn two_finger_scroll_passes_through() {
    let mut d = tfd();
    for i in 0..10 {
        let f = frame(&[c(1, 100 + i * 20, 200), c(2, 600 + i * 20, 200)]);
        assert_eq!(d.process(&f, true), f);
    }
}

#[test]
fn disabled_passes_three_fingers_through() {
    let mut d = tfd();
    for i in 0..20 {
        let f = three(i * 30, 0);
        assert_eq!(d.process(&f, false), f);
    }
}

#[test]
fn three_finger_drag_holds_button_and_moves_single_contact() {
    let mut d = tfd();
    d.process(&frame(&[]), true);

    // Fingers land: pending, nothing reported yet.
    let out = d.process(&three(0, 0), true);
    assert_eq!(out.tips(), 0);
    assert!(!out.button);

    // Small jitter below threshold: still pending.
    let out = d.process(&three(20, 10), true);
    assert_eq!(out.tips(), 0);
    assert!(!d.is_dragging());

    // Move past the threshold: drag starts at the centroid with button down.
    let out = d.process(&three(100, 0), true);
    assert!(d.is_dragging());
    assert_eq!(out.count, 1);
    assert!(out.button);
    let start_x = out.contacts[0].x;
    assert_eq!(start_x, 1600);

    // Further movement moves the contact by the centroid delta.
    let out = d.process(&three(300, 50), true);
    assert!(out.button);
    assert_eq!(out.contacts[0].x, start_x + 200);
    assert_eq!(out.contacts[0].y, 1050);
    let id = out.contacts[0].id;

    // All fingers lift: button-up first, then contact lift.
    let out = d.process(&frame(&[]), true);
    assert!(!out.button);
    assert!(out.contacts[0].tip);
    assert_eq!(out.contacts[0].id, id);
    let out = d.process(&frame(&[]), true);
    assert!(!out.button);
    assert_eq!(out.count, 1);
    assert!(!out.contacts[0].tip);
    assert!(!d.is_dragging());

    // Back to passthrough.
    let f = frame(&[c(4, 10, 10)]);
    assert_eq!(d.process(&f, true), f);
}

#[test]
fn staggered_landing_keeps_existing_contact_as_anchor() {
    let mut d = tfd();
    // One finger already down and reported.
    let one = frame(&[c(1, 1000, 1000)]);
    assert_eq!(d.process(&one, true), one);
    let two = frame(&[c(1, 1000, 1000), c(2, 1500, 1200)]);
    assert_eq!(d.process(&two, true), two);

    // Third finger lands: contact 1 (top-most) kept, contact 2 lifted.
    let out = d.process(&three(0, 0), true);
    assert_eq!(out.count, 2);
    let kept = out.contacts.iter().find(|x| x.id == 1).unwrap();
    assert!(kept.tip);
    assert_eq!((kept.x, kept.y), (1000, 1000));
    let lifted = out.contacts.iter().find(|x| x.id == 2).unwrap();
    assert!(!lifted.tip);

    // Drag starts on the anchor without a position jump.
    let out = d.process(&three(200, 0), true);
    assert!(out.button);
    assert_eq!(out.contacts[0].id, 1);
    assert_eq!((out.contacts[0].x, out.contacts[0].y), (1000, 1000));

    let out = d.process(&three(400, 0), true);
    assert_eq!(out.contacts[0].x, 1200);
}

#[test]
fn four_finger_gesture_is_not_hijacked() {
    let mut d = tfd();
    d.process(&frame(&[]), true);
    d.process(&three(0, 0), true);
    let four = frame(&[
        c(1, 1000, 1000),
        c(2, 1500, 1000),
        c(3, 2000, 1000),
        c(4, 2500, 1000),
    ]);
    assert_eq!(d.process(&four, true), four);
    assert!(!d.is_dragging());
    // Lifting down through three fingers must not start a drag.
    let f = three(300, 0);
    assert_eq!(d.process(&f, true), f);
    assert!(!d.is_dragging());
}

#[test]
fn three_finger_tap_produces_no_click() {
    let mut d = tfd();
    d.process(&frame(&[]), true);
    for _ in 0..5 {
        let out = d.process(&three(0, 0), true);
        assert!(!out.button);
        assert_eq!(out.tips(), 0);
    }
    let out = d.process(&frame(&[c(1, 1000, 1000)]), true);
    assert_eq!(out.tips(), 0);
    let out = d.process(&frame(&[]), true);
    assert_eq!(out.tips(), 0);
    assert!(!out.button);
}

#[test]
fn brief_finger_dropout_keeps_drag() {
    let mut d = tfd();
    d.process(&frame(&[]), true);
    d.process(&three(0, 0), true);
    d.process(&three(100, 0), true);
    assert!(d.is_dragging());
    let before = d.process(&three(200, 0), true).contacts[0].x;

    // Two-finger glitch for a few ticks: still dragging, contact frozen.
    for _ in 0..3 {
        let out = d.process(&frame(&[c(1, 5000, 4000), c(2, 5500, 4000)]), true);
        assert!(out.button);
        assert_eq!(out.contacts[0].x, before);
    }
    // Three fingers again: centroid re-baselined, no jump.
    let out = d.process(&three(200, 0), true);
    assert!(out.button);
    assert_eq!(out.contacts[0].x, before);
    let out = d.process(&three(250, 0), true);
    assert_eq!(out.contacts[0].x, before + 50);
}

#[test]
fn partial_lift_ends_drag_after_grace_and_suppresses_rest() {
    let cfg = Config::mt2();
    let mut d = ThreeFingerDrag::new(cfg);
    d.process(&frame(&[]), true);
    d.process(&three(0, 0), true);
    d.process(&three(100, 0), true);
    let two = frame(&[c(1, 1100, 1000), c(2, 1600, 1000)]);
    for _ in 0..cfg.grace_ticks {
        assert!(d.process(&two, true).button);
    }
    // Grace expired: button up, then lift, then nothing while fingers remain.
    let out = d.process(&two, true);
    assert!(!out.button && out.contacts[0].tip);
    let out = d.process(&two, true);
    assert!(!out.button && !out.contacts[0].tip);
    let out = d.process(&two, true);
    assert_eq!(out.count, 0);
    // All lifted → passthrough again.
    d.process(&frame(&[]), true);
    let f = frame(&[c(5, 10, 10)]);
    assert_eq!(d.process(&f, true), f);
}

#[test]
fn new_contact_avoids_bottom_right_click_zone() {
    let mut d = tfd();
    d.process(&frame(&[]), true);
    let low = |dx: u16| {
        frame(&[
            c(1, 5000 + dx, 4800),
            c(2, 5500 + dx, 4900),
            c(3, 6000 + dx, 5000),
        ])
    };
    d.process(&low(0), true);
    let out = d.process(&low(100), true);
    assert!(out.button);
    assert!(out.contacts[0].y <= Config::mt2().max_start_y);
}
