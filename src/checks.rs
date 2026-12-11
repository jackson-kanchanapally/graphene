//! Heuristic UI checks run on every new screen. They are cheap (pure
//! functions over the hierarchy) so they run on every step.

use crate::config::ChecksConfig;
use crate::device::{Element, Platform};
use crate::findings::{Category, Severity};

#[derive(Debug, Clone)]
pub struct UiIssue {
    pub category: Category,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub element: Option<Element>,
    /// Stable dedup key (independent of screen position).
    pub key: String,
}

pub struct Checker {
    error_res: Vec<regex_lite::Regex>,
    cfg: ChecksConfig,
}

impl Checker {
    pub fn new(cfg: &ChecksConfig) -> Self {
        let error_res = cfg.error_patterns.iter().filter_map(|p| regex_lite::Regex::new(&format!("(?i){p}")).ok()).collect();
        Checker { error_res, cfg: cfg.clone() }
    }

    /// The first error message on screen ("Something went wrong", "Unable to process your request"), if any.
    pub fn error_message<'a>(&self, els: &'a [Element]) -> Option<&'a str> {
        els.iter()
            .filter(|e| !e.editable && e.class != "Key")
            .map(|e| e.text.trim())
            .find(|t| !t.is_empty() && self.error_res.iter().any(|r| r.is_match(t)))
    }

    pub fn analyze(&self, els: &[Element], screen: (i32, i32), density: f32, platform: Platform, app_id: &str) -> Vec<UiIssue> {
        if !self.cfg.enabled {
            return vec![];
        }
        let mut out = vec![];
        // The system keyboard and a sheet's grabber are not the app's UI: they are not checked.
        let vis: Vec<&Element> = els
            .iter()
            .filter(|e| e.class != "Key" && !sheet_grabber(e))
            .filter(|e| e.bounds.w() > 0 && e.bounds.h() > 0 && e.bounds.y1 < screen.1 && e.bounds.y2 > 0)
            .collect();

        // System crash / ANR dialogs.
        for e in &vis {
            let t = e.text.to_lowercase();
            if t.contains("keeps stopping") || t.contains("has stopped") || t.contains("unfortunately,") {
                out.push(issue(
                    Category::Crash,
                    Severity::Critical,
                    "App crash dialog shown",
                    &format!("System dialog: \"{}\"", e.text),
                    e,
                    "crash-dialog",
                ));
            } else if t.contains("isn't responding") || t.contains("is not responding") {
                out.push(issue(
                    Category::Anr,
                    Severity::High,
                    "App not responding (ANR dialog)",
                    &format!("System dialog: \"{}\"", e.text),
                    e,
                    "anr-dialog",
                ));
            }
        }

        for e in &vis {
            let text = e.text.trim();
            if text.is_empty() || e.editable {
                continue;
            }
            // Visible error messages.
            if self.error_res.iter().any(|r| r.is_match(text)) {
                out.push(issue(
                    Category::Functional,
                    Severity::Medium,
                    &format!("Error message shown: \"{}\"", crate::util::truncate(text, 60)),
                    "The app displays an error message to the user. Check the network log for a failing request around this step.",
                    e,
                    "error-text",
                ));
            }
            // Unbound / placeholder data leaking into the UI.
            let leaked = self.cfg.placeholder_patterns.iter().find(|p| {
                let p = p.as_str();
                if p.chars().all(|c| c.is_alphanumeric()) && p.len() <= 9 {
                    // Word-like tokens: must be the whole text or a whole word.
                    text.eq_ignore_ascii_case(p) || text.split(|c: char| !c.is_alphanumeric()).any(|w| w == p)
                } else {
                    text.to_lowercase().contains(&p.to_lowercase())
                }
            });
            if let Some(p) = leaked {
                out.push(issue(
                    Category::Ui,
                    Severity::High,
                    &format!("Placeholder/unbound value rendered: \"{}\"", crate::util::truncate(text, 60)),
                    &format!("Text contains `{p}`, which usually means missing data binding, a null value or an unformatted string."),
                    e,
                    "placeholder",
                ));
            }
        }

        // Off-screen content (cut off horizontally), ignoring scroll containers.
        if self.cfg.offscreen {
            // Past both edges: an edge-to-edge image or background, drawn a little wider than the screen.
            let cut: Vec<&Element> = vis
                .iter()
                .copied()
                .filter(|e| !e.in_scroll && !e.scrollable && (!e.text.trim().is_empty() || e.clickable))
                .filter(|e| (-e.bounds.x1).max(e.bounds.x2 - screen.0) > 8 && e.bounds.w() < screen.0 * 2)
                .filter(|e| !(e.bounds.x1 < 0 && e.bounds.x2 > screen.0))
                .collect();
            let right = |e: &Element| e.bounds.x2 > screen.0;
            let rows_overlap = |a: &Element, b: &Element| a.bounds.y1 < b.bounds.y2 && b.bounds.y1 < a.bounds.y2;
            for (i, &e) in cut.iter().enumerate() {
                // Several cut off on one side: a screen still sliding in or out, or a page of a pager. Two or more
                // side by side in one row: a carousel that scrolls sideways (exposed without a scroll view).
                let same_side: Vec<(usize, &Element)> = cut.iter().copied().enumerate().filter(|(_, o)| right(o) == right(e)).collect();
                if same_side.len() >= 3 || same_side.iter().any(|&(j, o)| j != i && rows_overlap(o, e)) {
                    continue;
                }
                let over = (-e.bounds.x1).max(e.bounds.x2 - screen.0);
                out.push(issue(
                    Category::Ui,
                    Severity::Medium,
                    &format!("Content cut off at screen edge: \"{}\"", crate::util::short(&e.label(), 40)),
                    &format!("Element extends {over} units beyond the screen width ({}).", screen.0),
                    e,
                    "offscreen",
                ));
            }
        }

        // Overlapping tap targets / overlapping text.
        if self.cfg.overlap {
            // A popup's backdrop ("Dismiss context menu", "dismiss popup") and full-screen containers cover
            // everything by design.
            let whole = |e: &Element| e.bounds.area() * 10 >= (screen.0 as i64 * screen.1 as i64) * 9;
            let backdrop = |e: &Element| e.label().trim().to_lowercase().starts_with("dismiss");
            let clickable: Vec<&&Element> = vis.iter().filter(|e| e.clickable && e.enabled && !whole(e) && !backdrop(e)).collect();
            let mut pairs = vec![];
            for (i, a) in clickable.iter().enumerate() {
                for b in clickable.iter().skip(i + 1) {
                    if a.bounds.contains(&b.bounds) || b.bounds.contains(&a.bounds) {
                        continue;
                    }
                    let inter = a.bounds.intersection(&b.bounds);
                    let smaller = a.bounds.area().min(b.bounds.area()).max(1);
                    if inter * 100 / smaller > 30 {
                        pairs.push((a, b));
                    }
                }
            }
            if pairs.len() >= 3 {
                // Many at once: a popup or card drawn over the screen, whose controls stay reachable behind it.
                let names: Vec<String> =
                    pairs.iter().take(4).map(|(a, b)| format!("\"{}\" / \"{}\"", short(&a.label()), short(&b.label()))).collect();
                out.push(issue(
                    Category::Ui,
                    Severity::Medium,
                    &format!("Overlapping tap targets: {} pairs on this screen", pairs.len()),
                    &format!(
                        "Interactive elements overlap: {}{}. Usually a popup or card drawn over the screen while the \
                         controls behind it can still be tapped and reached by screen readers (make the popup modal).",
                        names.join(", "),
                        if pairs.len() > 4 { format!(" and {} more", pairs.len() - 4) } else { String::new() }
                    ),
                    pairs[0].0,
                    &format!("overlap-many-{}", pairs[0].1.label()),
                ));
            } else {
                for (a, b) in pairs {
                    out.push(issue(
                        Category::Ui,
                        Severity::Medium,
                        &format!("Overlapping tap targets: \"{}\" and \"{}\"", a.label(), b.label()),
                        "Two interactive elements overlap; taps may hit the wrong one.",
                        a,
                        &format!("overlap-{}", b.label()),
                    ));
                }
            }
            let texts: Vec<&&Element> =
                vis.iter().filter(|e| !e.text.trim().is_empty() && !e.clickable && !e.editable && !whole(e)).collect();
            for (i, a) in texts.iter().enumerate() {
                for b in texts.iter().skip(i + 1) {
                    if a.bounds.contains(&b.bounds) || b.bounds.contains(&a.bounds) || a.text == b.text {
                        continue;
                    }
                    let inter = a.bounds.intersection(&b.bounds);
                    let smaller = a.bounds.area().min(b.bounds.area()).max(1);
                    if inter * 100 / smaller > 25 {
                        out.push(issue(
                            Category::Ui,
                            Severity::Medium,
                            &format!(
                                "Overlapping text: \"{}\" / \"{}\"",
                                crate::util::truncate(&a.text, 30),
                                crate::util::truncate(&b.text, 30)
                            ),
                            "Two text elements are drawn on top of each other (layout constraint or long-text problem).",
                            a,
                            &format!("overlap-text-{}", b.text),
                        ));
                    }
                }
            }
        }

        // Accessibility.
        if self.cfg.accessibility {
            let unit = if platform == Platform::Ios { "pt" } else { "dp" };
            for e in vis.iter().filter(|e| e.clickable && e.enabled) {
                let (w, h) = (e.bounds.w() as f32 / density, e.bounds.h() as f32 / density);
                // A text field is measured by its text, not by the box around it that takes the tap.
                if (w < self.cfg.min_touch_target || h < self.cfg.min_touch_target) && w > 1.0 && h > 1.0 && !e.editable {
                    out.push(issue(
                        Category::Accessibility,
                        Severity::Low,
                        &format!("Small touch target: \"{}\" ({:.0}x{:.0}{unit})", e.label(), w, h),
                        &format!("Minimum recommended size is {}{unit} (Android 48dp, iOS 44pt).", self.cfg.min_touch_target),
                        e,
                        "small-target",
                    ));
                }
                let labelled = !e.text.trim().is_empty()
                    || !e.desc.trim().is_empty()
                    || vis.iter().any(|c| e.bounds.contains(&c.bounds) && (!c.text.trim().is_empty() || !c.desc.trim().is_empty()));
                if !labelled && !e.editable {
                    out.push(issue(
                        Category::Accessibility,
                        Severity::Low,
                        &format!(
                            "Unlabelled interactive element ({})",
                            if e.id.is_empty() { e.short_class().to_string() } else { e.short_id().to_string() }
                        ),
                        "Screen readers cannot announce this control. Add contentDescription (Android) / accessibilityLabel (iOS).",
                        e,
                        "unlabelled",
                    ));
                }
            }
        }

        // Blank screen.
        if self.cfg.blank_screen {
            let meaningful = vis.iter().filter(|e| !e.text.trim().is_empty() || !e.desc.trim().is_empty() || e.clickable).count();
            if meaningful == 0 && !app_id.is_empty() {
                out.push(UiIssue {
                    category: Category::Ui,
                    severity: Severity::Medium,
                    title: "Blank screen".into(),
                    detail: "No text or interactive elements are visible after the screen settled (stuck loading, empty state without content, or a rendering failure).".into(),
                    element: None,
                    key: "blank".into(),
                });
            }
        }
        out
    }
}

fn issue(category: Category, severity: Severity, title: &str, detail: &str, e: &Element, kind: &str) -> UiIssue {
    UiIssue {
        category,
        severity,
        title: title.to_string(),
        detail: detail.to_string(),
        element: Some(e.clone()),
        // Digits left out: a countdown or a clock in a label is still the same element.
        key: format!("{kind}|{}|{}", e.id, e.label()).chars().filter(|c| !c.is_ascii_digit()).collect(),
    }
}

fn short(s: &str) -> String {
    crate::util::short(s, 30)
}

/// The grabber of a system sheet, which iOS labels with the sheet's size.
fn sheet_grabber(e: &Element) -> bool {
    e.class == "Button" && matches!(e.label().trim(), "Half screen" | "Expanded" | "Collapsed" | "Sheet Grabber")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Rect;

    fn el(text: &str, b: Rect, clickable: bool) -> Element {
        Element { text: text.into(), class: "TextView".into(), bounds: b, clickable, enabled: true, ..Default::default() }
    }

    #[test]
    fn detects_common_issues() {
        let c = Checker::new(&ChecksConfig::default());
        let els = vec![
            el("Hello null", Rect { x1: 0, y1: 0, x2: 500, y2: 100 }, false),
            el("Something went wrong", Rect { x1: 0, y1: 200, x2: 500, y2: 300 }, false),
            el("", Rect { x1: 0, y1: 400, x2: 40, y2: 440 }, true),
            el("Very long label", Rect { x1: 900, y1: 500, x2: 1400, y2: 560 }, false),
        ];
        let issues = c.analyze(&els, (1080, 2400), 2.625, Platform::Android, "com.x");
        let titles: Vec<&str> = issues.iter().map(|i| i.title.as_str()).collect();
        assert!(titles.iter().any(|t| t.starts_with("Placeholder")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("Error message")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("Small touch target")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("Unlabelled")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("Content cut off")), "{titles:?}");
    }

    #[test]
    fn layouts_that_look_wrong_but_are_not_are_not_reported() {
        let c = Checker::new(&ChecksConfig::default());
        let r = |x1, y1, x2, y2| Rect { x1, y1, x2, y2 };
        let screen = (390, 844);
        let titles =
            |els: &[Element]| -> Vec<String> { c.analyze(els, screen, 1.0, Platform::Ios, "com.x").into_iter().map(|i| i.title).collect() };
        // Cards of a sideways carousel, an edge-to-edge banner, a whole screen sliding in.
        let carousel = [el("Card 2", r(300, 300, 570, 400), true), el("Card 3", r(586, 300, 856, 400), true)];
        assert!(titles(&carousel).is_empty(), "{:?}", titles(&carousel));
        let banner = [el("banner", r(-32, 0, 453, 270), false)];
        assert!(titles(&banner).is_empty());
        let sliding =
            [el("Title", r(200, 60, 500, 90), false), el("Row", r(220, 200, 600, 240), true), el("Pay", r(240, 700, 560, 750), true)];
        assert!(titles(&sliding).iter().all(|t| !t.starts_with("Content cut off")), "{:?}", titles(&sliding));
        // One label really cut off is still reported.
        assert!(titles(&[el("Account", r(300, 300, 420, 340), true)]).iter().any(|t| t.starts_with("Content cut off")));
        // A sheet's grabber, a text field's inner box, a popup's backdrop and the app's root element.
        let grabber = Element { class: "Button".into(), ..el("Half screen", r(158, 232, 231, 256), true) };
        let field = Element { editable: true, ..el("0", r(196, 303, 223, 359), true) };
        let backdrop = el("Dismiss context menu", r(0, 400, 390, 844), true);
        let under = el("QR Code", r(85, 600, 335, 640), true);
        let root = Element { class: "Application".into(), ..el("My App", r(0, 0, 390, 844), false) };
        let text = el("Welcome", r(-10, 100, 300, 140), false);
        let found = titles(&[grabber, field, backdrop, under, root, text]);
        assert!(
            found.iter().all(|t| !t.contains("Half screen") && !t.contains("\"0\"") && !t.contains("Dismiss") && !t.contains("My App")),
            "{found:?}"
        );
    }

    #[test]
    fn a_countdown_does_not_make_a_new_issue_every_second() {
        let a = issue(Category::Ui, Severity::Medium, "t", "d", &el("Expires in 09:41", Rect::default(), false), "overlap");
        let b = issue(Category::Ui, Severity::Medium, "t", "d", &el("Expires in 09:40", Rect::default(), false), "overlap");
        assert_eq!(a.key, b.key);
    }

    #[test]
    fn system_keyboard_is_not_checked() {
        let c = Checker::new(&ChecksConfig::default());
        let key = Element { class: "Key".into(), ..el("q", Rect { x1: 0, y1: 600, x2: 30, y2: 640 }, true) };
        let title = el("Enter amount", Rect { x1: 20, y1: 100, x2: 370, y2: 160 }, false);
        let found = c.analyze(&[title, key], (390, 844), 1.0, Platform::Ios, "com.x");
        assert!(found.is_empty(), "{:?}", found.iter().map(|i| &i.title).collect::<Vec<_>>());
    }

    #[test]
    fn finds_the_error_message_a_wait_gives_up_on() {
        let c = Checker::new(&ChecksConfig::default());
        let r = Rect { x1: 0, y1: 0, x2: 300, y2: 40 };
        for msg in ["Unable to process your request", "We couldn’t process your request. Please try again", "Could not complete payment"]
        {
            assert_eq!(c.error_message(&[el("UPI Lite", r, false), el(msg, r, false)]), Some(msg));
        }
        // Ordinary screens, a field holding typed text and failed rows in a history list are not errors.
        let field = Element { editable: true, ..el("something went wrong", r, false) };
        for els in [vec![el("Payment History", r, false), el("Failed", r, false)], vec![field]] {
            assert_eq!(c.error_message(&els), None);
        }
    }

    #[test]
    fn no_false_positive_on_words_containing_null() {
        let c = Checker::new(&ChecksConfig::default());
        let els = vec![el("Annulled orders", Rect { x1: 0, y1: 0, x2: 500, y2: 100 }, false)];
        assert!(c.analyze(&els, (1080, 2400), 2.625, Platform::Android, "com.x").is_empty());
    }
}
