#[test]
fn keys_read_slowly_count_when_they_are_still_there() {
    let at = |y: i32| std::collections::HashMap::from([('1', (60, y)), ('2', (180, y)), ('3', (300, y))]);
    assert!(super::same_keys(&at(500), &at(503), "121"));
    assert!(!super::same_keys(&at(500), &at(560), "121"), "the pad has moved");
    assert!(!super::same_keys(&at(500), &Default::default(), "121"), "it is gone");
}

#[test]
fn the_same_small_target_in_every_row_is_named_once_with_a_count() {
    let names = ["\"Back\" (9x16pt)", "\"Pay\" (100x19pt)", "\"Pay\" (100x19pt)", "\"Pay\" (100x19pt)"];
    assert_eq!(super::same_counted(names.into_iter()), vec!["\"Back\" (9x16pt)", "\"Pay\" (100x19pt) ×3"]);
}

#[test]
fn tells_text_typed_in_another_script() {
    assert_eq!(super::foreign_script("१०"), Some("Devanagari"));
    assert_eq!(super::foreign_script("10"), None);
    assert_eq!(super::foreign_script("Café 10"), None);
    // An app showing a mix (a label with a local name) is not the keyboard's doing.
    assert_eq!(super::foreign_script("₹ 10 राशि"), None);
}

#[test]
fn the_box_is_left_out_on_the_screen_that_came_after() {
    use super::{Element, Rect, still_there};
    let el = |class: &str, text: &str, y: i32| Element {
        class: class.into(),
        text: text.into(),
        bounds: Rect { x1: 0, y1: y, x2: 100, y2: y + 40 },
        ..Default::default()
    };
    let tapped = el("Button", "Continue", 200);
    assert!(still_there(&[el("Button", "Help", 0), tapped.clone()], tapped.bounds, Some(&tapped)), "the same screen");
    assert!(!still_there(&[el("Button", "Pay", 200)], tapped.bounds, Some(&tapped)), "another button in its place");
    assert!(!still_there(&[el("Button", "Continue", 500)], tapped.bounds, Some(&tapped)), "it has moved");
    // A field has another text once it is typed in.
    let field = Element { editable: true, ..el("TextField", "", 200) };
    let typed = Element { editable: true, ..el("TextField", "hello", 200) };
    assert!(still_there(&[typed], field.bounds, Some(&field)));
}

#[test]
fn a_plain_picture_has_nothing_drawn_on_it() {
    let png = |draw: &dyn Fn(u32, u32) -> u8| {
        let img = image::GrayImage::from_fn(200, 400, |x, y| image::Luma([draw(x, y)]));
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    assert!(super::plain_picture(&png(&|_, _| 255)));
    assert!(super::plain_picture(&png(&|_, y| (y / 2) as u8)), "a gradient");
    assert!(super::plain_picture(&png(&|x, y| if y < 40 && x % 8 < 4 { 0 } else { 255 })), "only a title");
    assert!(!super::plain_picture(&png(&|x, y| if (200..216).contains(&y) && x % 8 < 4 { 0 } else { 255 })), "a line of text");
}

#[test]
fn a_tab_is_one_of_a_row() {
    use crate::device::{Element, Rect};
    let b = |x1: i32, y1: i32| Element {
        class: "Button".into(),
        clickable: true,
        bounds: Rect { x1, y1, x2: x1 + 80, y2: y1 + 44 },
        ..Default::default()
    };
    let els = [b(0, 800), b(100, 800), b(200, 800), b(0, 400)];
    assert!(super::in_a_row(&els[0], &els));
    assert!(!super::in_a_row(&els[3], &els));
    // One that says another is on, one of a list's equal buttons and an icon beside named buttons are no tabs.
    let named = |e: &Element, text: &str| Element { text: text.into(), ..e.clone() };
    let tabs = [named(&els[0], "Home"), named(&els[1], "Cart"), Element { selected: true, ..named(&els[2], "Me") }];
    assert!(super::in_a_row(&tabs[2], &tabs));
    assert!(!super::in_a_row(&tabs[0], &tabs));
    let cards = [named(&els[0], "Add"), named(&els[1], "Add"), named(&els[2], "Add")];
    assert!(!super::in_a_row(&cards[0], &cards));
    let wide = Element { bounds: Rect { x1: 200, y1: 800, x2: 340, y2: 844 }, ..named(&els[2], "Share with a friend") };
    let tools = [named(&els[0], "Like"), named(&els[1], "Save"), wide];
    assert!(!super::in_a_row(&tools[0], &tools));
    let mixed = [named(&els[0], "Add"), named(&els[1], "Reviews"), els[2].clone()];
    assert!(!super::in_a_row(&mixed[2], &mixed));
}

#[test]
fn crash_titles() {
    let d = "FATAL EXCEPTION: main\nProcess: com.x, PID: 1\njava.lang.NullPointerException: boom\n\tat com.x.home.HomeViewModel.onClick(HomeViewModel.kt:42)";
    assert_eq!(
        super::crash_title("java.lang.NullPointerException: boom", d, "com.x"),
        "Crash: NullPointerException in HomeViewModel.onClick"
    );
}

#[test]
fn layout_sees_movement_but_not_ticking_timers() {
    use crate::device::{Element, Rect};
    let el = |text: &str, x1: i32, x2: i32| Element {
        text: text.into(),
        class: "StaticText".into(),
        bounds: Rect { x1, y1: 300, x2, y2: 320 },
        ..Default::default()
    };
    let base = super::layout(&[el("Order summary", 30, 120), el("Offer ends in 15:32", 32, 118)]);
    // A countdown tick changes the digits and the width: still the same screen.
    assert_eq!(base, super::layout(&[el("Order summary", 30, 120), el("Offer ends in 15:31", 32, 116)]));
    // A screen sliding (same elements, new positions) is not settled.
    assert_ne!(base, super::layout(&[el("Order summary", -80, 10), el("Offer ends in 15:32", -78, 8)]));
}

#[test]
fn sees_screens_mid_transition() {
    use crate::device::{Element, Rect};
    let el = |x1: i32, x2: i32| Element { bounds: Rect { x1, y1: 300, x2, y2: 320 }, ..Default::default() };
    assert!(!super::off_side_edge(&[el(0, 390), el(16, 120)], 390), "a screen at rest");
    assert!(super::off_side_edge(&[el(-130, 260)], 390), "the old screen at its parallax offset");
    assert!(super::off_side_edge(&[el(200, 590)], 390), "the new screen sliding in");
    assert!(!super::off_side_edge(&[el(-500, -110)], 390), "fully off screen");
}

use super::fake::{Then, session};
use super::*;

const SHOP: &[(&str, &[&str])] = &[
    ("shop", &["Corner shop", "[Tea]", "[Coffee]", "(Pay)", "<Name>", "<Password>", "12 items", "[Sign in]", "[Sign in with email]"]),
    ("cart", &["Your cart", "Total $15.00", "[Order]"]),
    ("home", &["Hello null", "[Phone]"]),
];

fn step(yaml: &str) -> Action {
    crate::flow::parse_step(&serde_yaml::from_str(yaml).unwrap()).unwrap()
}

fn findings(s: &Session) -> Vec<(String, Owner)> {
    s.findings.items.iter().map(|f| (f.title.clone(), f.owner)).collect()
}

/// The end of a session of a test, with its folder.
fn done(mut s: Session) {
    s.discard();
    let _ = std::fs::remove_dir_all(&s.cfg.root);
}

/// Each step on the shop's first screen, and whether it is right. A wrong one that passes is the worst graphene can do.
#[test]
fn on_a_phone_no_wrong_step_passes_and_no_right_one_fails() {
    let (mut s, _) = session("truth", SHOP, &[("Tea", Then::Show("cart", 50))]);
    let wrong = [
        "assert_visible: Tee",
        "assert_visible: Te",
        "assert_visible: Total $15.00",
        "assert_visible: 2 items",
        "assert_visible: 1 items",
        "assert_visible: { text: Tea, enabled: false }",
        "assert_visible: { text: Pay, enabled: true }",
        "assert_visible: Hello null",
        "assert_not_visible: Tea",
        "assert_not_visible: 12 items",
        "assert_not_visible: Corner shop",
        "wait_for: Your cart",
        "tap: Pay",
        "tap: Order",
        "tap: Delete",
        "long_press: Order",
        "input: { into: Address, text: 1 Main Road }",
        "expect_api: /orders",
        "scroll_to: Biscuits",
    ];
    let right = [
        "assert_visible: Corner shop",
        "assert_visible: Tea",
        "assert_visible: 12 items",
        "assert_visible: { text: Pay, enabled: false }",
        "assert_visible: { text: Tea, enabled: true }",
        "assert_not_visible: Total $15.00",
        "assert_not_visible: Hello null",
        "assert_not_visible: Tee",
        "wait_for: Coffee",
        "scroll_to: Coffee",
        "input: { into: Name, text: Zoë }",
        "tap: Sign in",
        "tap: Tea",
        "assert_visible: Total $15.00",
        "assert_not_visible: Coffee",
    ];
    let mut wrongly: Vec<String> = vec![];
    for (steps, want) in [(&wrong[..], false), (&right[..], true)] {
        for yaml in steps {
            let out = s.perform(&step(yaml));
            if out.ok != want {
                wrongly.push(format!("{yaml}: ok is {}, {:?}", out.ok, out.error));
            }
        }
    }
    assert!(wrongly.is_empty(), "{wrongly:#?}");
    done(s);
}

#[test]
fn of_two_buttons_that_begin_alike_the_one_named_is_tapped_and_a_disabled_one_never() {
    let (mut s, phone) = session("alike", SHOP, &[]);
    assert!(s.perform(&step("tap: Sign in")).ok);
    assert!(s.perform(&step("tap: Sign in with email")).ok);
    let out = s.perform(&step("tap: Pay"));
    assert!(out.error.unwrap().contains("disabled"));
    assert_eq!(phone.lock().unwrap().did, ["tap Sign in", "tap Sign in with email"]);
    done(s);
}

#[test]
fn a_screen_that_comes_late_is_waited_for_and_one_that_comes_too_late_is_not_there() {
    let (mut s, _) = session("late", SHOP, &[("Tea", Then::Show("cart", 300)), ("Coffee", Then::Show("cart", 3000))]);
    assert!(s.perform(&step("tap: Tea")).ok);
    let out = s.perform(&step("assert_visible: Your cart"));
    assert!(out.ok, "{:?}", out.error);
    assert!(s.perform(&Action::Launch { clear_state: false }).ok);
    assert!(s.perform(&step("tap: Coffee")).ok);
    assert!(!s.perform(&step("assert_visible: Your cart")).ok);
    assert!(s.perform(&step("assert_visible: { text: Your cart, timeout: 6s }")).ok);
    done(s);
}

#[test]
fn a_crash_fails_the_step_that_made_it_and_is_the_apps() {
    for (name, report) in [("crash", true), ("closed", false)] {
        let (mut s, _) = session(name, SHOP, &[("Tea", Then::Crash(report))]);
        let out = s.perform(&step("tap: Tea"));
        assert!(!out.ok && out.error.unwrap().contains("crashed or closed"));
        let found = findings(&s);
        assert_eq!(found.len(), 1, "one problem, told once: {found:?}");
        assert_eq!(found[0].1, Owner::Client);
        assert_eq!(found[0].0.contains("IllegalStateException"), report, "{found:?}");
        assert_eq!(s.findings.items[0].severity, Severity::Critical);
        done(s);
    }
}

#[test]
fn a_phone_that_is_switched_off_is_no_problem_of_the_app() {
    let (mut s, _) = session("off", SHOP, &[("Tea", Then::Off)]);
    let out = s.perform(&step("tap: Tea"));
    assert!(!out.ok);
    if s.unreachable.is_none() {
        s.perform(&step("assert_visible: Your cart"));
    }
    assert_eq!(s.unreachable.as_deref(), Some("the phone is not there any more"));
    assert!(findings(&s).is_empty(), "{:?}", findings(&s));
    assert!(s.steps.iter().all(|s| s.status != StepStatus::Failed));
    done(s);
}

/// "Hello null" is on the home screen, or in another app: not a text of the app under test.
#[test]
fn the_phones_home_screen_is_not_checked_as_if_it_were_the_app() {
    let (mut s, _) = session("home", SHOP, &[]);
    let before = findings(&s);
    assert!(s.perform(&step("press: home")).ok);
    assert!(s.perform(&step("wait: 50")).ok);
    assert!(s.perform(&step("assert_visible: Phone")).ok);
    assert_eq!(findings(&s), before);
    assert!(!s.perform(&step("assert_visible: Tea")).ok, "the app is not in front");
    assert!(!findings(&s).iter().any(|(title, _)| title.contains("foreground") || title.contains("null")), "{:?}", findings(&s));
    // Back in the app it is checked again.
    assert!(s.perform(&Action::Launch { clear_state: false }).ok);
    assert!(s.perform(&step("assert_visible: Tea")).ok && !s.left);
    done(s);
}

#[test]
fn a_password_is_in_no_step_and_no_error() {
    let (mut s, phone) = session("password", SHOP, &[]);
    let out = s.perform(&step("input: { into: Password, text: Tr0ub4dor }"));
    assert!(out.ok, "{:?}", out.error);
    assert!(phone.lock().unwrap().did.contains(&"type Tr0ub4dor".to_string()), "it is typed");
    s.perform(&step("assert_visible: Tr0ub4dor"));
    let kept = format!("{}{:?}", serde_json::to_string(&s.steps).unwrap(), findings(&s));
    assert!(!kept.contains("Tr0ub4dor"), "{kept}");
    done(s);
}

#[test]
fn a_slow_launch_belongs_to_the_step_that_launched() {
    let (mut s, phone) = session("slow", SHOP, &[]);
    phone.lock().unwrap().opens_in = Duration::from_millis(5100);
    assert!(s.perform(&Action::Launch { clear_state: false }).ok);
    assert!(s.findings.items.iter().any(|f| f.title.starts_with("Slow app launch") && f.step == Some(2)), "{:?}", findings(&s));
    // A test that could not be run is forgotten with it.
    s.forget_steps(2);
    assert!(findings(&s).is_empty(), "{:?}", findings(&s));
    done(s);
}
