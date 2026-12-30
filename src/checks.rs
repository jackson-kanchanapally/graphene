//! Heuristic UI checks run on every new screen. They are cheap (pure
//! functions over the hierarchy) so they run on every step.

use crate::config::ChecksConfig;
use crate::device::{Element, Platform, Rect};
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

    /// Does this element tell the user that something went wrong? Not a button's short name ("Server error" in a
    /// menu), nor advice for when something does ("If a payment fails, please try again later").
    fn is_error(&self, e: &Element) -> bool {
        let text = e.text.trim();
        if e.clickable && text.split_whitespace().count() < 3 {
            return false;
        }
        let advice = |before: &str| before.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == "if" || w == "when");
        self.error_res.iter().any(|r| r.find(text).is_some_and(|m| !advice(&text[..m.start()])))
    }

    /// The first error message on screen ("Something went wrong", "Unable to process your request"), if any.
    pub fn error_message<'a>(&self, els: &'a [Element]) -> Option<&'a str> {
        els.iter()
            .filter(|e| !e.editable && e.class != "Key" && !e.text.trim().is_empty())
            .find(|e| self.is_error(e))
            .map(|e| e.text.trim())
    }

    /// Is there nothing between the title bar and the tab bar? (Going by the elements: what is drawn without any, like
    /// a game or a map, has to be looked for in a screenshot.)
    pub fn blank(&self, els: &[Element], screen: (i32, i32)) -> bool {
        // (A web page has no title bar of its own.)
        let (top, bottom) = if els.iter().any(|e| e.class == "web.Page") { (0, 100) } else { (14, 92) };
        self.cfg.blank_screen
            && !els
                .iter()
                .filter(|e| !matches!(e.class.as_str(), "Application" | "Window" | "Key" | "web.Page"))
                .filter(|e| e.bounds.w() > 0 && e.bounds.y2 > screen.1 * top / 100 && e.bounds.y1 < screen.1 * bottom / 100)
                .any(|e| !e.text.trim().is_empty() || !e.desc.trim().is_empty() || e.clickable || e.is_spinner() || drawn(e))
    }

    pub fn analyze(&self, els: &[Element], screen: (i32, i32), density: f32, platform: Platform, app_id: &str) -> Vec<UiIssue> {
        // The system keyboard and, right above its keys, its bar of suggestions (which have no names).
        let keys = els.iter().filter(|e| e.class == "Key" && e.bounds.h() > 0).map(|e| e.bounds.y1).min();
        let suggestion = |e: &Element| {
            keys.is_some_and(|top| e.bounds.y1 >= top - 60) && e.text.trim().is_empty() && e.desc.trim().is_empty() && e.id.is_empty()
        };
        if !self.cfg.enabled {
            return vec![];
        }
        let mut out = vec![];
        // The system keyboard and a sheet's grabber are not the app's UI: they are not checked.
        let vis: Vec<&Element> = els
            .iter()
            .filter(|e| e.class != "Key" && !suggestion(e) && !sheet_grabber(e))
            .filter(|e| e.bounds.w() > 0 && e.bounds.h() > 0 && e.bounds.y1 < screen.1 && e.bounds.y2 > 0)
            .collect();

        // Android's own crash / ANR dialogs, known by their buttons: "The bank is not responding" is a message of the app's.
        // (iOS has no such dialogs.)
        let system = platform == Platform::Android && vis.iter().any(|e| e.id.contains("aerr_"));
        for e in vis.iter().filter(|_| system) {
            let t = e.text.to_lowercase();
            if t.starts_with("system ui ") {
                continue; // Android's own trouble
            }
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
            if self.is_error(e) {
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
            let object = object_name(text);
            if let Some(p) = leaked.or(object.as_ref()) {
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
            // The next chip or tab of a row that scrolls sideways: it carries on an evenly spaced row of controls of
            // the same height, two or more of them in full view.
            let strip = |e: &Element| {
                let mut row: Vec<&Element> = vis
                    .iter()
                    .copied()
                    .filter(|o| o.clickable && (o.bounds.y1 - e.bounds.y1).abs() <= 3 && (o.bounds.h() - e.bounds.h()).abs() <= 3)
                    .collect();
                row.sort_by_key(|o| o.bounds.x1);
                row.dedup_by_key(|o| o.bounds);
                let gaps: Vec<i32> = row.windows(2).map(|w| w[1].bounds.x1 - w[0].bounds.x2).collect();
                let even = gaps.iter().max().zip(gaps.iter().min()).is_some_and(|(most, least)| *least >= 0 && most - least <= 4);
                e.clickable && row.len() >= 3 && even
            };
            for (i, &e) in cut.iter().enumerate() {
                if strip(e) {
                    continue;
                }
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
                    &format!("Content cut off at screen edge: \"{}\"", crate::util::short(&name(e), 40)),
                    &format!("Element extends {over} units beyond the screen width ({}).", screen.0),
                    e,
                    "offscreen",
                ));
            }
        }

        if let Some(p) = vis.iter().find(|e| e.class == "web.Page").filter(|p| self.cfg.offscreen && p.bounds.w() > screen.0 + 8) {
            let wide = |e: &&&Element| e.class != "web.Page" && !e.in_scroll && e.bounds.x2 > p.bounds.x1 + screen.0 + 8;
            let widest = vis.iter().filter(wide).max_by_key(|e| e.bounds.x2);
            let mut i = issue(
                Category::Ui,
                Severity::Medium,
                &format!("The page is wider than the window ({} of {} px)", p.bounds.w(), screen.0),
                &format!(
                    "It has to be scrolled sideways to see all of it, which is a nuisance on a phone.{}",
                    widest.map(|e| format!(" Sticking out: {}.", e.summary())).unwrap_or_default()
                ),
                widest.unwrap_or(p),
                "wide-page",
            );
            i.key = format!("wide-page|{}", p.bounds.w());
            // (What sticks out is named there.)
            out.retain(|i| !i.key.starts_with("offscreen|"));
            out.push(i);
        }

        // Pictures that did not load.
        for e in vis.iter().filter(|e| e.class == "web.BrokenImage") {
            let mut i = issue(
                Category::Ui,
                Severity::Medium,
                &format!("Image does not load: \"{}\"", crate::util::short(&name(e), 40)),
                "The browser got no picture from the image's address (missing file, wrong path, or not an image).",
                e,
                "broken-image",
            );
            // (By its file: the same picture on every page, or twice on one, is one that is missing.)
            if !e.id.is_empty() {
                i.key = format!("broken-image|{}", e.id);
            }
            out.push(i);
        }

        // Overlapping tap targets / overlapping text.
        if self.cfg.overlap {
            // A popup's backdrop ("Dismiss context menu", "dismiss popup") and full-screen containers cover
            // everything by design.
            let whole = |e: &Element| e.bounds.area() * 10 >= (screen.0 as i64 * screen.1 as i64) * 9;
            let backdrop = |e: &Element| name(e).trim().to_lowercase().starts_with("dismiss");
            let clickable: Vec<&&Element> =
                vis.iter().filter(|e| e.clickable && e.enabled && !whole(e) && !backdrop(e) && e.class != "web.Option").collect();
            // The rows of a list show through the glass of an iPhone's title bar and tab bar as they pass under it.
            let bars: Vec<Rect> = vis
                .iter()
                .filter(|e| platform == Platform::Ios && e.class == "Group" && e.bounds.w() * 2 > screen.0 && e.bounds.h() <= 200)
                .filter(|e| e.bounds.y1 < screen.1 * 14 / 100 || e.bounds.y2 > screen.1 * 86 / 100)
                .map(|e| e.bounds)
                .collect();
            let under = |a: &Element, b: &Element| bars.iter().any(|r| r.contains(&a.bounds) || r.contains(&b.bounds));
            let mut pairs = vec![];
            for (i, a) in clickable.iter().enumerate() {
                for b in clickable.iter().skip(i + 1) {
                    if a.bounds.contains(&b.bounds) || b.bounds.contains(&a.bounds) || under(a, b) {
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
                    pairs.iter().take(4).map(|(a, b)| format!("\"{}\" / \"{}\"", short(&name(a)), short(&name(b)))).collect();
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
                    &format!("overlap-many-{}", name(pairs[0].1)),
                ));
            } else {
                for (a, b) in pairs {
                    out.push(issue(
                        Category::Ui,
                        Severity::Medium,
                        &format!("Overlapping tap targets: \"{}\" and \"{}\"", name(a), name(b)),
                        "Two interactive elements overlap; taps may hit the wrong one.",
                        a,
                        &format!("overlap-{}", name(b)),
                    ));
                }
            }
            let texts: Vec<&&Element> =
                // (The text of a picture is its name, not something drawn over another text.)
                vis.iter().filter(|e| !e.text.trim().is_empty() && !e.clickable && !e.editable && !whole(e) && !drawn(e)).collect();
            for (i, a) in texts.iter().enumerate() {
                for b in texts.iter().skip(i + 1) {
                    if a.bounds.contains(&b.bounds) || b.bounds.contains(&a.bounds) || a.text == b.text {
                        continue;
                    }
                    // A label around its field, a line and a word of it: one text that is told twice.
                    let (ta, tb) = (crate::ui::fold_ws(&a.text), crate::ui::fold_ws(&b.text));
                    if ta.contains(&tb) || tb.contains(&ta) || under(a, b) {
                        continue;
                    }
                    // A row of a list that has scrolled under the (translucent) title bar.
                    let title = |e: &Element| e.class == "Heading" && e.bounds.y2 < screen.1 * 14 / 100;
                    if title(a) != title(b) {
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
            let web = platform == Platform::Web;
            let unit = match platform {
                Platform::Ios => "pt",
                Platform::Android => "dp",
                Platform::Web => "px",
            };
            // What WCAG 2.2 asks of a web page (2.5.8), which exempts links in a line of text and the browser's own controls.
            let least = if web { self.cfg.min_touch_target.min(24.0) } else { self.cfg.min_touch_target };
            let in_text = |e: &Element| {
                let around = |t: &&&Element| t.class == "web.Text" && t.text.len() > e.text.len() && t.bounds.intersection(&e.bounds) > 0;
                web && (matches!(e.class.as_str(), "web.CheckBox" | "web.RadioButton" | "web.Option") || vis.iter().any(|t| around(&t)))
            };
            for e in vis.iter().filter(|e| e.clickable && e.enabled) {
                let (w, h) = (e.bounds.w() as f32 / density, e.bounds.h() as f32 / density);
                // A text field is measured by its text, not by the box around it that takes the tap.
                let small = w < least || h < least;
                // A row of a scrolling list that is only partly in view has the size of the part that is.
                let cut = e.in_scroll
                    && vis.iter().any(|s| {
                        let (s, b) = (if s.scrollable { s.bounds } else { return false }, e.bounds);
                        s.contains(&b) && (b.y1 <= s.y1 + 1 || b.y2 >= s.y2 - 1 || b.x1 <= s.x1 + 1 && w < h || b.x2 >= s.x2 - 1 && w < h)
                    });
                // iOS makes the buttons of its navigation bar (36-38 pt) and those in its search field easier to hit
                // than they look.
                let bar = e.bounds.y2 < screen.1 * 14 / 100 && w.min(h) >= 30.0;
                let in_field = vis.iter().any(|f| f.editable && f.bounds.contains(&e.bounds));
                let eased = platform == Platform::Ios && e.class == "Button" && (bar || in_field);
                if small && !cut && !eased && w > 1.0 && h > 1.0 && !e.editable && !system_sized(e) && !in_text(e) {
                    out.push(issue(
                        Category::Accessibility,
                        Severity::Low,
                        &format!("Small touch target: \"{}\" ({}{:.0}x{:.0}{unit})", name(e), shows_value(e), w, h),
                        &if web {
                            format!("The least size is {least}px (WCAG 2.5.8, level AA); 44px is easy to hit with a finger.")
                        } else {
                            format!("Minimum recommended size is {least}{unit} (Android 48dp, iOS 44pt).")
                        },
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
                        if web {
                            "Screen readers cannot announce this control. Give it a text, an aria-label or a <label>; an image needs an alt text."
                        } else {
                            "Screen readers cannot announce this control. Add contentDescription (Android) / accessibilityLabel (iOS)."
                        },
                        e,
                        "unlabelled",
                    ));
                }
            }
        }

        // Blank screen.
        if !app_id.is_empty() && self.blank(els, screen) {
            out.push(UiIssue {
                    category: Category::Ui,
                    severity: Severity::Medium,
                    title: "Blank screen".into(),
                    detail: "The screen shows nothing below its title after it settled: no text, image, control or loading indicator (an empty state without a message, content that failed to load silently, or a rendering failure).".into(),
                    element: None,
                    key: "blank".into(),
                });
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
        key: format!("{kind}|{}|{}", e.id, name(e)).chars().filter(|c| !c.is_ascii_digit()).collect(),
    }
}

fn short(s: &str) -> String {
    crate::util::short(s, 30)
}

/// What to call an element in a finding: the name of a switch, not its value ("1").
fn name(e: &Element) -> String {
    let value = !e.text.is_empty() && e.text.chars().all(|c| c.is_ascii_digit());
    if value && !e.desc.trim().is_empty() { e.desc.trim().to_string() } else { e.label() }
}

/// The kind of a control that is called by what it is set to ("None"), which says nothing of which one it is.
fn shows_value(e: &Element) -> String {
    let picks = ["PopUp", "Spinner", "DropDown", "Picker"].iter().any(|c| e.class.contains(c));
    if picks { format!("{}, ", e.short_class()) } else { String::new() }
}

/// Does this class draw something itself, which need not have a text?
fn drawn(e: &Element) -> bool {
    ["Image", "WebView", "SurfaceView", "TextureView", "VideoView", "MapView", "Chart"].iter().any(|c| e.short_class().contains(c))
}

/// A Java or Kotlin object shown instead of its text: `com.example.User@1f2e3d4c`.
fn object_name(text: &str) -> Option<String> {
    text.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric())).find_map(|w| {
        let (class, hash) = w.split_once('@')?;
        let hex = (5..=8).contains(&hash.len()) && hash.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
        let name = class.rsplit_once('.')?.1;
        (hex && name.starts_with(|c: char| c.is_ascii_uppercase())).then(|| w.to_string())
    })
}

/// A control whose size the system sets: the app's developers can't make it a bigger target.
fn system_sized(e: &Element) -> bool {
    if e.is_ios_switch() {
        return true;
    }
    matches!(e.short_class(), "Slider" | "Stepper" | "DateTimeArea" | "DatePicker" | "DateTimePicker" | "SeekBar" | "PageIndicator")
}

/// The grabber of a system sheet, which iOS labels with the sheet's size.
fn sheet_grabber(e: &Element) -> bool {
    e.class == "Button" && matches!(e.label().trim(), "Half screen" | "Expanded" | "Collapsed" | "Sheet Grabber")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(text: &str, b: Rect, clickable: bool) -> Element {
        Element { text: text.into(), class: "TextView".into(), bounds: b, clickable, enabled: true, ..Default::default() }
    }

    #[test]
    fn a_message_of_the_app_is_no_dialog_of_the_system() {
        let c = Checker::new(&ChecksConfig::default());
        let at = |y: i32| Rect { x1: 100, y1: y, x2: 900, y2: y + 100 };
        let found = |els: &[Element], p: Platform| {
            c.analyze(els, (1080, 2400), 3.0, p, "com.example.shop")
                .into_iter()
                .filter(|i| matches!(i.category, Category::Anr | Category::Crash))
                .count()
        };
        let own =
            [el("The server is not responding", at(900), false), el("Your trial has stopped", at(1100), false), el("Wait", at(1300), true)];
        assert_eq!(found(&own, Platform::Android) + found(&own, Platform::Ios) + found(&own, Platform::Web), 0);
        let button = |id: &str, text: &str, y: i32| Element { id: format!("android:id/{id}"), ..el(text, at(y), true) };
        let anr = [el("Shop isn't responding", at(900), false), button("aerr_close", "Close app", 1100), button("aerr_wait", "Wait", 1300)];
        assert_eq!(found(&anr, Platform::Android), 1);
        let crash = [el("Shop keeps stopping", at(900), false), button("aerr_close", "Close app", 1100)];
        assert_eq!(found(&crash, Platform::Android), 1);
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
    fn a_label_around_its_field_and_a_row_under_a_glass_bar_do_not_overlap() {
        let c = Checker::new(&ChecksConfig::default());
        let r = |x1, y1, x2, y2| Rect { x1, y1, x2, y2 };
        let overlaps = |els: &[Element], p: Platform| {
            let all = c.analyze(els, (390, 844), 1.0, p, "com.x");
            all.into_iter().filter(|i| i.title.starts_with("Overlapping")).map(|i| i.title).collect::<Vec<_>>()
        };
        // (The form's line is as high as its text, the label inside it a little higher.)
        let form = [
            el("User name Password Log in", r(8, 100, 380, 118), false),
            el("User name", r(8, 98, 200, 122), false),
            el("Password", r(200, 98, 380, 122), false),
        ];
        assert_eq!(overlaps(&form, Platform::Web), Vec::<String>::new());
        let bar = Element { class: "Group".into(), ..el("Tab Bar", r(0, 761, 390, 844), false) };
        let rows =
            [bar, el("$22", r(20, 750, 60, 775), false), el("Add", r(300, 780, 344, 824), true), el("Cart", r(290, 765, 380, 819), true)];
        assert_eq!(overlaps(&rows, Platform::Ios), Vec::<String>::new());
        // Two texts that are drawn over each other still are.
        let real = [el("Your balance", r(8, 100, 200, 124), false), el("Pay by card", r(20, 108, 210, 130), false)];
        assert_eq!(overlaps(&real, Platform::Ios).len(), 1);
        assert_eq!(overlaps(&real, Platform::Web).len(), 1);
    }

    #[test]
    fn layouts_that_look_wrong_but_are_not_are_not_reported() {
        let c = Checker::new(&ChecksConfig::default());
        let r = |x1, y1, x2, y2| Rect { x1, y1, x2, y2 };
        let screen = (390, 844);
        let titles =
            |els: &[Element]| -> Vec<String> { c.analyze(els, screen, 1.0, Platform::Ios, "com.x").into_iter().map(|i| i.title).collect() };
        // A row of a list behind the logo at the bottom: the text of a picture is its name.
        let logo = Element { class: "Image".into(), ..el("brand_logo", r(150, 780, 250, 810), false) };
        let row = el("Last row of the list", r(60, 785, 320, 805), false);
        assert!(titles(&[row, logo]).iter().all(|t| !t.starts_with("Overlapping text")));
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
    fn object_names_are_no_addresses() {
        assert_eq!(super::object_name("Hello, com.example.User@1f2e3d4c!").as_deref(), Some("com.example.User@1f2e3d4c"));
        for ok in ["Mail asha.rao@example.com", "asha.rao@123456", "User@example"] {
            assert_eq!(super::object_name(ok), None, "{ok}");
        }
    }

    #[test]
    fn a_row_partly_in_view_is_no_small_target() {
        let c = Checker::new(&ChecksConfig::default());
        let list = Element { scrollable: true, ..el("", Rect { x1: 0, y1: 300, x2: 1080, y2: 2300 }, false) };
        let row = |y1, y2| Element { in_scroll: true, ..el("Order 7", Rect { x1: 0, y1, x2: 1080, y2 }, true) };
        let small = |r: Element| {
            let found = c.analyze(&[list.clone(), r], (1080, 2400), 2.625, Platform::Android, "com.x");
            found.iter().any(|i| i.title.starts_with("Small touch target"))
        };
        assert!(!small(row(2287, 2300)), "cut off by the list's edge");
        assert!(small(row(1000, 1013)));
    }

    #[test]
    fn a_page_with_only_a_title_is_blank() {
        let c = Checker::new(&ChecksConfig::default());
        let r = |y1, y2| Rect { x1: 16, y1, x2: 300, y2 };
        let app = Element { class: "Application".into(), ..el("My App", Rect { x1: 0, y1: 0, x2: 402, y2: 874 }, false) };
        let mut page = vec![app, el("Back", r(62, 106), true), el("Orders", r(73, 93), false)];
        assert!(c.blank(&page, (402, 874)));
        page.push(Element { class: "Spinner".into(), ..el("", r(460, 480), false) });
        assert!(!c.blank(&page, (402, 874)), "still loading");
        page.pop();
        page.push(el("No orders yet", r(460, 480), false));
        assert!(!c.blank(&page, (402, 874)));
    }

    #[test]
    fn error_words_that_are_no_error_message() {
        let c = Checker::new(&ChecksConfig::default());
        let r = Rect { x1: 20, y1: 100, x2: 370, y2: 160 };
        let is = |text: &str, button: bool| c.error_message(&[el(text, r, button)]).is_some();
        for t in ["Annual plans are an exception to this rule.", "If a payment fails, please try again later or call us."] {
            assert!(!is(t, false), "{t}");
        }
        assert!(!is("Server error", true), "a menu entry");
        for t in [
            "Server error",
            "Unable to fetch balance",
            "Please try again later",
            "java.lang.IllegalStateException: x",
            "Couldn’t save your card",
        ] {
            assert!(is(t, false), "{t}");
        }
        assert!(is("Something went wrong. Tap to retry", true), "a tappable banner");
        assert!(is("Something went wrong. Check if you are online.", false));
    }

    #[test]
    fn the_next_chip_of_a_sideways_row_is_not_cut_off() {
        let c = Checker::new(&ChecksConfig::default());
        let chip = |t: &str, x1: i32, x2: i32| el(t, Rect { x1, y1: 200, x2, y2: 244 }, true);
        let cut = |els: &[Element]| {
            c.analyze(els, (390, 844), 1.0, Platform::Ios, "com.x").iter().filter(|i| i.title.starts_with("Content cut off")).count()
        };
        let row = [chip("Date", 16, 96), chip("Status", 108, 208), chip("Type", 220, 310), chip("Account", 322, 440)];
        assert_eq!(cut(&row), 0);
        assert_eq!(cut(&row[2..]), 1, "one neighbour makes no row");
        assert_eq!(cut(&[chip("Cancel", 16, 60), chip("Help", 200, 250), chip("Pay now", 330, 440)]), 1, "not evenly spaced");
        let label = Element { clickable: false, ..chip("Total due", 322, 440) };
        assert_eq!(cut(&[row[0].clone(), row[1].clone(), row[2].clone(), label]), 1, "a text is no chip");
    }

    #[test]
    fn system_keyboard_is_not_checked() {
        let c = Checker::new(&ChecksConfig::default());
        let key = Element { class: "Key".into(), ..el("q", Rect { x1: 0, y1: 600, x2: 30, y2: 640 }, true) };
        let title = el("Enter amount", Rect { x1: 20, y1: 100, x2: 370, y2: 160 }, false);
        let suggestion = el("", Rect { x1: 250, y1: 555, x2: 390, y2: 595 }, true);
        let found = c.analyze(&[title, key, suggestion], (390, 844), 1.0, Platform::Ios, "com.x");
        assert!(found.is_empty(), "{:?}", found.iter().map(|i| &i.title).collect::<Vec<_>>());
    }

    #[test]
    fn finds_the_error_message_a_wait_gives_up_on() {
        let c = Checker::new(&ChecksConfig::default());
        let r = Rect { x1: 0, y1: 0, x2: 300, y2: 40 };
        for msg in ["Unable to process your request", "We couldn’t process your request. Please try again", "Could not complete payment"]
        {
            assert_eq!(c.error_message(&[el("Your cart", r, false), el(msg, r, false)]), Some(msg));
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
        let els = vec![el("Annulled orders", Rect { x1: 0, y1: 900, x2: 500, y2: 1000 }, false)];
        assert!(c.analyze(&els, (1080, 2400), 2.625, Platform::Android, "com.x").is_empty());
    }
}
