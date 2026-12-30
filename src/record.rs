//! Record sessions as replayable flows, and heal flow steps whose element changed.
//!
//! When an AI (or a plain-English scenario) drives the app, every step is written as a flow step with a stable
//! selector for the element it touched, so the next run is one deterministic `graphene run` with no AI. When a
//! replayed step's element cannot be found (a label or id changed), graphene looks for it by the step's other
//! attributes or a close text match, uses it, and rewrites that one step in the flow file.

use serde_yaml::{Mapping, Value};

use crate::device::Element;
use crate::flow::{Action, Dir};
use crate::ui::{self, Selector};

/// What typed secrets without a variable are recorded as. Their values are never written to a file.
pub const SECRET_PLACEHOLDER: &str = "${APP_SECRET}";
/// What keypad entries without a variable are recorded as.
pub const PIN_PLACEHOLDER: &str = "${APP_PIN}";

fn s(v: &str) -> Value {
    Value::String(v.to_string())
}

fn map(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = Mapping::new();
    for (k, v) in pairs {
        m.insert(s(k), v);
    }
    Value::Mapping(m)
}

/// Dots or stars in the place of a password.
fn is_mask(t: &str) -> bool {
    !t.trim().is_empty() && t.trim().chars().all(|c| "•●∙·*⬤".contains(c))
}

/// The numbers in a text. Two buttons that differ in one ("Slot 2", "Slot 3") are two buttons.
pub fn numbers(t: &str) -> Vec<String> {
    t.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).map(str::to_string).collect()
}

/// The text on the screen that is the one looked for but for its numbers: "Total $24.00" for "Total $12.00".
pub fn with_other_numbers(els: &[Element], sel: &Selector, screen: (i32, i32)) -> Option<String> {
    let want = norm(sel.any.as_ref().or(sel.text.as_ref()).or(sel.desc.as_ref()).or(sel.contains.as_ref())?);
    let words = |t: &str| {
        t.chars().filter(|c| !c.is_ascii_digit() && !".,".contains(*c)).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
    };
    // (Something has to be left that says it is the same text.)
    if numbers(&want).is_empty() || words(&want).chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return None;
    }
    let found = ui::interesting(els, screen).into_iter().map(|e| e.label()).find(|l| {
        let l = norm(l);
        words(&l) == words(&want) && numbers(&l) != numbers(&want) && !numbers(&l).is_empty()
    });
    found.map(|l| one_line(&l))
}

fn one_line(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A selector that finds `el` again on a later run: its id and text together when it has both (a fingerprint
/// that healing can relax), the plain text when that is enough, a relative point for unlabelled elements.
pub fn stable_selector(el: &Element, els: &[Element], screen: (i32, i32)) -> Selector {
    let same = |e: &Element| e.bounds == el.bounds;
    let id = el.short_id().to_string();
    // Text with digits changes between runs (amounts, counts, dates): leave it out when there is an id.
    // Wrapped labels ("Add to\ncart") are saved on one line; matching ignores how whitespace is laid out.
    // (The dots of a filled-in password are not its name.)
    let text = if el.password && is_mask(&el.text) { String::new() } else { one_line(&el.text) };
    let stable_text = !text.is_empty() && !text.chars().any(|c| c.is_ascii_digit());
    if !text.is_empty() && !id.is_empty() || (text.is_empty() && el.desc.trim().is_empty() && !id.is_empty()) {
        let mut sel = Selector { id: Some(id), ..Default::default() };
        if stable_text {
            sel.text = Some(text.clone());
        }
        return with_index(sel, el, els, screen);
    }
    for label in [&text, &one_line(&el.desc)] {
        if label.is_empty() {
            continue;
        }
        let plain = Selector::any(label);
        if ui::find(els, &plain, screen).is_some_and(same) {
            return plain;
        }
        let exact = if *label == text {
            Selector { text: Some(label.clone()), ..Default::default() }
        } else {
            Selector { desc: Some(label.clone()), ..Default::default() }
        };
        return with_index(exact, el, els, screen);
    }
    if let Some(sel) = beside(el, els, screen) {
        return sel;
    }
    let (x, y) = el.touch_point();
    let pct = |v: i32, total: i32| format!("{:.0}%", v as f32 * 100.0 / total.max(1) as f32);
    Selector { point: Some(format!("{},{}", pct(x, screen.0), pct(y, screen.1))), ..Default::default() }
}

/// Where an element without a label is, relative to the text in its row: the check box left of "Remember me". Unlike a
/// position on the screen, that still holds when the screen is laid out anew.
pub fn beside(el: &Element, els: &[Element], screen: (i32, i32)) -> Option<Selector> {
    let middle = |e: &Element| e.bounds.center().1;
    let mut row: Vec<&Element> = ui::interesting(els, screen)
        .into_iter()
        .filter(|e| !(e.text.trim().is_empty() && e.desc.trim().is_empty()) && e.class != "Key")
        .filter(|e| e.bounds.y1 <= middle(el) && middle(el) < e.bounds.y2 || el.bounds.y1 <= middle(e) && middle(e) < el.bounds.y2)
        .collect();
    row.sort_by_key(|e| (e.bounds.center().0 - el.bounds.center().0).abs());
    row.into_iter().find_map(|e| {
        let label = e.label();
        // The longest part without digits: amounts, counts and dates change.
        let part = label.split(|c: char| c.is_ascii_digit() || c == '\n').map(|p| p.trim_matches(|c: char| !c.is_alphanumeric()));
        let part = part.max_by_key(|p| p.chars().count()).filter(|p| p.chars().filter(|c| c.is_alphabetic()).count() >= 3)?;
        let text = Some(Box::new(Selector { contains: Some(part.to_string()), ..Default::default() }));
        let class = Some(el.short_class().to_string());
        [
            Selector { class: class.clone(), left_of: text.clone(), ..Default::default() },
            Selector { class, right_of: text, ..Default::default() },
        ]
        .into_iter()
        .find(|s| ui::find(els, s, screen).is_some_and(|f| f.bounds == el.bounds))
    })
}

/// The selector to keep for `el`, which a person named by where it is ("Add" next to "Mug"): with that, since a number in
/// the order of the screen is another element once a row is added. Without a place in what was said, `stable` is it.
pub fn keep_place(said: &Selector, stable: Selector, el: &Element, els: &[Element], screen: (i32, i32)) -> Selector {
    if !said.has_place() {
        return stable;
    }
    let here = |s: &Selector| ui::find(els, s, screen).is_some_and(|f| f.bounds == el.bounds);
    // (By its own id and text, as far as it has them, and else as it was said.)
    let mut own = Selector { index: said.index, point: None, class: said.class.clone(), ..stable };
    // (`borrow-2` is as much a place in the list as a number is.)
    if own.text.is_some() || own.desc.is_some() || said.any.is_some() {
        own.id = own.id.filter(|id| numbers(id).is_empty());
    }
    if let Some(a) = own.any.take() {
        if one_line(&el.text) == a { own.text = Some(a) } else { own.desc = Some(a) }
    }
    let own = own.placed_as(said);
    if own.names_itself() && here(&own) { own } else { said.clone() }
}

/// An element that has a twin, by the text closest to it that only one place on the screen has: "Add" next to "Mug".
fn by_neighbour(sel: &Selector, el: &Element, els: &[Element], screen: (i32, i32)) -> Option<Selector> {
    let far = |e: &Element| {
        let gap = |a1: i32, a2: i32, b1: i32, b2: i32| (b1 - a2).max(a1 - b2).max(0);
        gap(e.bounds.x1, e.bounds.x2, el.bounds.x1, el.bounds.x2) + gap(e.bounds.y1, e.bounds.y2, el.bounds.y1, el.bounds.y2)
    };
    // (Amounts, counts and dates change.)
    let lasting = |l: &str| l.chars().count() <= 60 && l.chars().filter(|c| c.is_alphabetic()).count() >= 3 && numbers(l).is_empty();
    let mut near: Vec<(i32, String)> = ui::interesting(els, screen)
        .into_iter()
        .filter(|e| e.class != "Key" && !e.editable && e.bounds != el.bounds)
        .map(|e| (far(e), one_line(&e.label())))
        .filter(|(_, l)| lasting(l))
        .collect();
    near.sort();
    near.into_iter().take(6).find_map(|(_, label)| {
        let place = Selector { text: Some(label), ..Default::default() };
        if ui::find_all(els, &place, screen).len() != 1 {
            return None;
        }
        let s = Selector { index: None, next_to: Some(Box::new(place)), ..sel.clone() };
        ui::find(els, &s, screen).is_some_and(|f| f.bounds == el.bounds).then_some(s)
    })
}

/// The selector to keep for an element that was picked from a list of the screen by its number.
pub fn picked(el: &Element, els: &[Element], screen: (i32, i32)) -> Selector {
    let stable = stable_selector(el, els, screen);
    if stable.index.is_none() { stable } else { by_neighbour(&stable, el, els, screen).unwrap_or(stable) }
}

/// The file for a new test called `name` in `dir`: with a number when that name is taken. `true` when the one that has it is
/// the same test, step by step.
pub fn free_file(dir: &std::path::Path, name: &str, steps: &[Value]) -> (std::path::PathBuf, bool) {
    let slug = Some(crate::util::slug(name)).filter(|s| !s.is_empty()).unwrap_or_else(|| "test".into());
    let mut file = dir.join(format!("{slug}.yaml"));
    let mut n = 2;
    while file.exists() {
        let saved = std::fs::read_to_string(&file).ok().and_then(|t| serde_yaml::from_str::<Value>(&t).ok());
        if saved.as_ref().and_then(|v| v.get("steps")).and_then(Value::as_sequence).is_some_and(|s| s == steps) {
            return (file, true);
        }
        file = dir.join(format!("{slug}-{n}.yaml"));
        n += 1;
    }
    (file, false)
}

fn with_index(mut sel: Selector, el: &Element, els: &[Element], screen: (i32, i32)) -> Selector {
    let all = ui::find_all(els, &sel, screen);
    if all.len() > 1 {
        sel.index = all.iter().position(|e| e.bounds == el.bounds);
    }
    sel
}

pub fn selector_value(sel: &Selector) -> Value {
    let alone = Selector { any: None, ..sel.clone() }.describe().is_empty();
    if let Some(a) = sel.any.as_ref().filter(|_| alone) {
        return s(a);
    }
    let mut pairs = vec![];
    if let Some(a) = &sel.any {
        // (`text` with `says` names it as the shorthand does; without it, it has to be the whole text.)
        pairs.push((if sel.says.is_some() { "text" } else { "contains" }, s(a)));
    }
    for (k, v) in [
        ("text", &sel.text),
        ("id", &sel.id),
        ("desc", &sel.desc),
        ("class", &sel.class),
        ("contains", &sel.contains),
        ("point", &sel.point),
    ] {
        if let Some(v) = v {
            pairs.push((k, s(v)));
        }
    }
    for (k, v) in [
        ("above", &sel.above),
        ("below", &sel.below),
        ("left_of", &sel.left_of),
        ("right_of", &sel.right_of),
        ("child_of", &sel.child_of),
        ("next_to", &sel.next_to),
    ] {
        if let Some(v) = v {
            pairs.push((k, selector_value(v)));
        }
    }
    if !sel.has.is_empty() {
        pairs.push(("has", Value::Sequence(sel.has.iter().map(selector_value).collect())));
    }
    if let Some(v) = &sel.says {
        pairs.push(("says", s(v)));
    }
    for (k, v) in [("enabled", sel.enabled), ("checked", sel.checked), ("selected", sel.selected), ("focused", sel.focused)] {
        if let Some(v) = v {
            pairs.push((k, Value::Bool(v)));
        }
    }
    if let Some(i) = sel.index {
        pairs.push(("index", Value::Number(i.into())));
    }
    map(pairs)
}

fn ms(v: u64) -> Value {
    s(&format!("{v}ms"))
}

/// Put other texts in a step, wherever it has them: `${ACCOUNT}` for the account that was looked for.
pub fn replace_texts(v: &mut Value, by: &dyn Fn(&str) -> Option<String>) {
    match v {
        Value::String(t) => {
            if let Some(other) = by(t) {
                *t = other;
            }
        }
        Value::Sequence(l) => l.iter_mut().for_each(|x| replace_texts(x, by)),
        Value::Mapping(m) => m.iter_mut().for_each(|(_, x)| replace_texts(x, by)),
        _ => {}
    }
}

/// A flow step for an action. `raw_text` is the text as the user gave it (`${APP_PIN}`), recorded instead of the
/// expanded value. Returns `None` for steps not worth replaying (waits, notes).
pub fn step_value(a: &Action, raw_text: Option<&str>) -> Option<Value> {
    let with_target = |key: &str, target: &Selector, timeout: &Option<u64>| match timeout {
        Some(t) => map(vec![(key, map(vec![("target", selector_value(target)), ("timeout", ms(*t))]))]),
        None => map(vec![(key, selector_value(target))]),
    };
    Some(match a {
        Action::Launch { clear_state: false } => s("launch"),
        Action::Launch { clear_state: true } => map(vec![("launch", map(vec![("clear_state", Value::Bool(true))]))]),
        Action::Stop => s("stop"),
        Action::Install(p) => map(vec![("install", s(p))]),
        Action::Tap(t) => map(vec![("tap", selector_value(t))]),
        Action::LongPress(t) => map(vec![("long_press", selector_value(t))]),
        Action::Hover(t) => map(vec![("hover", selector_value(t))]),
        Action::Input { target, text, clear, enter, secret, .. } => {
            let text = match raw_text {
                Some(raw) if raw.contains("${") => raw.to_string(),
                _ if *secret => SECRET_PLACEHOLDER.to_string(),
                _ => text.clone(),
            };
            let mut pairs = vec![];
            if let Some(t) = target {
                pairs.push(("into", selector_value(t)));
            }
            pairs.push(("text", s(&text)));
            if *clear != target.is_some() {
                pairs.push(("clear", Value::Bool(*clear)));
            }
            if *enter {
                pairs.push(("enter", Value::Bool(true)));
            }
            if *secret && !crate::util::mentions_secret_var(&text) {
                pairs.push(("secret", Value::Bool(true)));
            }
            map(vec![("input", map(pairs))])
        }
        Action::Keypad { submit, .. } => {
            let keys = raw_text.filter(|r| r.contains("${")).unwrap_or(PIN_PLACEHOLDER);
            if *submit {
                map(vec![("keypad", map(vec![("keys", s(keys)), ("submit", Value::Bool(true))]))])
            } else {
                map(vec![("keypad", s(keys))])
            }
        }
        Action::Swipe(d) => map(vec![("swipe", s(dir_name(*d)))]),
        Action::SwipePoints { from, to, ms: dur } => map(vec![(
            "swipe",
            map(vec![
                ("from", from.point.as_deref().map_or_else(|| selector_value(from), s)),
                ("to", to.point.as_deref().map_or_else(|| selector_value(to), s)),
                ("duration", ms(*dur)),
            ]),
        )]),
        Action::ScrollTo { target, dir, max } => {
            // Stored as the finger direction; the step names the content direction.
            let content = match dir {
                Dir::Up => "down",
                Dir::Down => "up",
                d => dir_name(*d),
            };
            let mut pairs = vec![("target", selector_value(target)), ("direction", s(content))];
            if *max != crate::flow::SCROLLS {
                pairs.push(("max", Value::Number((*max as u64).into())));
            }
            map(vec![("scroll_to", map(pairs))])
        }
        Action::Press(k) => match k {
            crate::device::Key::Back => s("back"),
            crate::device::Key::Home => s("home"),
            crate::device::Key::Enter => s("enter"),
            k => map(vec![("press", s(&k.name().to_lowercase()))]),
        },
        Action::HideKeyboard => s("hide_keyboard"),
        Action::ClearState => s("clear_state"),
        // (The others come from flow files, whose steps are not recorded.)
        Action::Wait(_)
        | Action::Note(_)
        | Action::MultiTap { .. }
        | Action::SwipeFrom { .. }
        | Action::EraseText(_)
        | Action::WaitStill(_)
        | Action::ClearKeychain
        | Action::Permissions(_)
        | Action::InApp(..)
        | Action::Arguments(_)
        | Action::ScreenshotOf(..)
        | Action::SameScreenshot { .. }
        | Action::MatchDesign(_)
        | Action::Record(_)
        | Action::ToggleNetwork
        | Action::Travel { .. }
        | Action::Location(..)
        | Action::AddMedia(_)
        | Action::CopyText(_)
        | Action::Script(_)
        | Action::Check(_)
        | Action::Block(_)
        | Action::Late(_)
        | Action::Invalid(..) => return None,
        Action::WaitFor { target, timeout } => with_target("wait_for", target, timeout),
        Action::AssertVisible { target, timeout } => with_target("assert_visible", target, timeout),
        Action::AssertNotVisible { target, timeout } => with_target("assert_not_visible", target, timeout),
        Action::Screenshot(None) => s("screenshot"),
        Action::Screenshot(Some(n)) => map(vec![("screenshot", s(n))]),
        Action::OpenLink(u) => map(vec![("open_link", s(u))]),
        Action::ExpectApi { url_contains, method, status, timeout } => {
            let mut pairs = vec![("url_contains", s(url_contains))];
            if let Some(m) = method {
                pairs.push(("method", s(m)));
            }
            if let Some(st) = status {
                pairs.push(("status", Value::Number((*st as u64).into())));
            }
            if let Some(t) = timeout {
                pairs.push(("timeout", ms(*t)));
            }
            map(vec![("expect_api", map(pairs))])
        }
        Action::CheckUi => s("check_ui"),
        Action::Network(c) => map(vec![(
            "network",
            match c {
                crate::network::Condition::Normal => s("online"),
                crate::network::Condition::Offline => s("offline"),
                crate::network::Condition::Slow { latency_ms, kbps } => {
                    map(vec![("latency", ms(*latency_ms)), ("kbps", Value::Number((*kbps).into()))])
                }
                crate::network::Condition::Fail(a) => {
                    let mut step = vec![(if a.body.is_some() { "answer" } else { "fail" }, s(&a.url_contains))];
                    step.push(("status", Value::Number((a.status as u64).into())));
                    step.extend(a.body.as_deref().map(|b| ("body", s(b))));
                    map(step)
                }
            },
        )]),
        Action::Device(changes) => map(vec![(
            "device",
            map(changes
                .iter()
                .map(|(k, v)| {
                    let key = match k {
                        crate::device::Setting::Appearance => "appearance",
                        crate::device::Setting::TextSize => "text_size",
                        crate::device::Setting::Orientation => "orientation",
                    };
                    (key, s(v))
                })
                .collect()),
        )]),
    })
}

fn dir_name(d: Dir) -> &'static str {
    match d {
        Dir::Up => "up",
        Dir::Down => "down",
        Dir::Left => "left",
        Dir::Right => "right",
    }
}

/// One YAML value on one line (flow style), strings always double-quoted.
pub fn inline(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(t) => serde_json::to_string(t).unwrap_or_else(|_| format!("\"{t}\"")),
        Value::Sequence(seq) => format!("[{}]", seq.iter().map(inline).collect::<Vec<_>>().join(", ")),
        Value::Mapping(m) => {
            let parts: Vec<String> = m.iter().map(|(k, v)| format!("{}: {}", k.as_str().unwrap_or("?"), inline(v))).collect();
            format!("{{ {} }}", parts.join(", "))
        }
        Value::Tagged(t) => inline(&t.value),
    }
}

/// A step as it is written in a flow file, after `- `: `tap: "Sign in"`, `back`.
pub fn step_line(step: &Value) -> String {
    match step {
        Value::String(k) => k.clone(),
        Value::Mapping(m) if m.len() == 1 => {
            let (k, v) = m.iter().next().unwrap();
            format!("{}: {}", k.as_str().unwrap_or("?"), inline(v))
        }
        o => inline(o),
    }
}

/// A whole flow file from recorded steps.
pub fn flow_file(name: &str, feature: Option<&str>, header: &str, steps: &[Value]) -> String {
    let q = |t: &str| serde_json::to_string(t).unwrap_or_default();
    let mut out = String::new();
    for line in header.lines() {
        out.push_str(&format!("# {line}\n"));
    }
    out.push_str(&format!("name: {}\n", q(name)));
    if let Some(f) = feature {
        out.push_str(&format!("feature: {}\n", q(f)));
    }
    out.push_str("steps:\n");
    for st in steps {
        out.push_str(&format!("  - {}\n", step_line(st)));
    }
    out
}

/// May `e`, which has another name than the selector says, be what it means? Only in the place and the state that it says:
/// "Add" next to "Rug" is not the "Add" of the mug when the rug is sold out, and "the second Add" is not the only one left.
pub fn may_be(e: &Element, sel: &Selector, els: &[Element], screen: (i32, i32)) -> bool {
    let stated = [sel.enabled, sel.checked, sel.selected, sel.focused].iter().any(Option::is_some);
    let mut here = stable_selector(e, els, screen).in_state_of(sel);
    if sel.has_place() {
        here = here.placed_as(sel);
    }
    sel.index.is_none() && (!(sel.has_place() || stated) || ui::find(els, &here, screen).is_some_and(|f| f.bounds == e.bounds))
}

/// The element a step meant, when its selector no longer matches: the selector's attributes one at a time
/// (an id that stayed while the text changed, or the other way round), then a close text match. Only a single,
/// clear candidate counts, and none that `another` knows to be something else.
pub fn heal(els: &[Element], sel: &Selector, screen: (i32, i32), another: impl Fn(&Element) -> bool) -> Option<Element> {
    // ("Add" next to "Mug" when there is no mug: the "Add" that is there is of something else.)
    if !sel.place_is_there(els, screen) {
        return None;
    }
    let parts: Vec<Selector> = [
        sel.id.as_ref().map(|v| Selector { id: Some(v.clone()), ..Default::default() }),
        sel.text.as_ref().map(|v| Selector { text: Some(v.clone()), ..Default::default() }),
        sel.desc.as_ref().map(|v| Selector { desc: Some(v.clone()), ..Default::default() }),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.len() >= 2 {
        for p in &parts {
            if let [one] = ui::find_all(els, p, screen).as_slice() {
                if another(one) {
                    continue;
                }
                return Some((*one).clone());
            }
        }
    }
    let want = sel.any.as_ref().or(sel.text.as_ref()).or(sel.desc.as_ref()).or(sel.contains.as_ref())?;
    let want = norm(want);
    if want.chars().count() < 3 {
        return None;
    }
    let mut scored: Vec<(f32, &Element)> = ui::interesting(els, screen)
        .into_iter()
        .filter(|e| (e.clickable || e.editable) && !another(e))
        .filter(|e| numbers(&norm(&e.label())) == numbers(&want))
        .map(|e| (similarity(&want, &norm(&e.label())), e))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    match scored.as_slice() {
        [(best, e), rest @ ..] if *best >= 0.7 && rest.first().is_none_or(|(second, _)| best - second >= 0.15) => Some((*e).clone()),
        _ => None,
    }
}

use ui::fold_ws as norm;

/// What on the screen a step probably meant, for "did you mean": the labels most like the text it looked for and
/// did not find ("Add to bag" → "Add to cart"). Looser than [`heal`], which acts on its answer: this one only names
/// candidates for a person to check, so a word in the place of another still counts as alike.
pub fn closest(els: &[Element], sel: &Selector, screen: (i32, i32)) -> Vec<String> {
    let Some(want) = sel.any.as_ref().or(sel.text.as_ref()).or(sel.desc.as_ref()).or(sel.contains.as_ref()) else {
        return vec![];
    };
    let want = norm(want);
    if want.chars().count() < 3 {
        return vec![];
    }
    let mut scored: Vec<(f32, String)> = vec![];
    for e in ui::interesting(els, screen) {
        let label = e.label();
        let n = norm(&label);
        if n.is_empty() || n == want || scored.iter().any(|(_, l)| norm(l) == n) {
            continue;
        }
        let score = edit_ratio(&want, &n).max(shared_words(&want, &n));
        if score >= 0.6 {
            scored.push((score, label));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(3).map(|(_, l)| l).collect()
}

/// 1 minus the edit distance relative to the longer string.
pub fn edit_ratio(a: &str, b: &str) -> f32 {
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    for (i, ca) in ac.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in bc.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    1.0 - prev[bc.len()] as f32 / ac.len().max(bc.len()).max(1) as f32
}

/// The share of words two strings have in common.
fn shared_words(a: &str, b: &str) -> f32 {
    let wa: std::collections::HashSet<&str> = a.split(' ').collect();
    let wb: std::collections::HashSet<&str> = b.split(' ').collect();
    wa.intersection(&wb).count() as f32 / wa.union(&wb).count().max(1) as f32
}

/// 1 for equal strings, 0 for nothing in common: edit distance relative to the longer one, or shared words.
fn similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (edit, words) = (edit_ratio(a, b), shared_words(a, b));
    let wa: std::collections::HashSet<&str> = a.split(' ').collect();
    let wb: std::collections::HashSet<&str> = b.split(' ').collect();
    // One word in the place of another is another button, however much the rest is alike: "Check in" and
    // "Check out", "Enable alerts" and "Disable alerts".
    let only = |a: &str, other: &std::collections::HashSet<&str>| a.split(' ').filter(|w| !other.contains(w)).collect::<String>();
    let (oa, ob) = (only(a, &wb), only(b, &wa));
    if !oa.is_empty() && !ob.is_empty() && (oa.len() < a.replace(' ', "").len() || ob.len() < b.replace(' ', "").len()) {
        let swapped = similarity(&oa, &ob);
        if swapped < 0.6 {
            return swapped.min(edit);
        }
    }
    edit.max(words)
}

/// Replace step `index` (0-based) of a flow file with `new_step`, keeping everything else (comments,
/// formatting, `${VAR}`s) as it is, and note the old step in a comment. `None` when the file's layout is not
/// one this can edit safely.
pub fn rewrite_step(text: &str, index: usize, new_step: &Value, note: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let indent_of = |l: &str| l.len() - l.trim_start().len();
    let is_item = |l: &str| l.trim_start().starts_with("- ") || l.trim() == "-";
    // Where the steps list starts: after a top-level `steps:`, or the file itself is a list.
    let first = match lines.iter().position(|l| l.trim_end() == "steps:" && indent_of(l) == 0) {
        Some(i) => i + 1,
        None if lines.iter().find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).is_some_and(|l| is_item(l)) => 0,
        None => return None,
    };
    let item_indent = indent_of(lines[first..].iter().find(|l| is_item(l))?);
    let mut starts = vec![];
    let mut end = lines.len();
    for (i, l) in lines.iter().enumerate().skip(first) {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let ind = indent_of(l);
        if ind == item_indent && is_item(l) {
            starts.push(i);
        } else if ind < item_indent || (ind == item_indent && !is_item(l)) {
            end = i;
            break;
        }
    }
    let start = *starts.get(index)?;
    let mut stop = starts.get(index + 1).copied().unwrap_or(end);
    // Keep blank lines and comments that come before the next step.
    while stop > start + 1 && {
        let t = lines[stop - 1].trim();
        t.is_empty() || t.starts_with('#')
    } {
        stop -= 1;
    }
    let pad = " ".repeat(item_indent);
    let mut out: Vec<String> = lines[..start].iter().map(|l| l.to_string()).collect();
    for n in note.lines() {
        out.push(format!("{pad}# {n}"));
    }
    out.push(format!("{pad}- {}", step_line(new_step)));
    out.extend(lines[stop..].iter().map(|l| l.to_string()));
    let mut new_text = out.join("\n");
    if text.ends_with('\n') {
        new_text.push('\n');
    }
    // Only keep the edit if the file still parses to the same number of steps.
    let before = crate::flow::parse_flow(text, None).ok()?.steps.len();
    let after = crate::flow::parse_flow(&new_text, None).ok()?.steps.len();
    (before == after).then_some(new_text)
}

/// The step at `index` of a flow file, unexpanded (with its `${VAR}`s), with its element selector replaced.
pub fn retarget_step(text: &str, index: usize, sel: &Selector) -> Option<Value> {
    let doc: Value = serde_yaml::from_str(text).ok()?;
    let steps = match &doc {
        Value::Sequence(s) => s.clone(),
        _ => doc.get("steps")?.as_sequence()?.clone(),
    };
    let mut step = steps.get(index)?.clone();
    let Value::Mapping(m) = &mut step else { return None };
    let (key, val) = m.iter_mut().next()?;
    let key = key.as_str()?.to_ascii_lowercase();
    let new_sel = selector_value(sel);
    match val {
        Value::Mapping(inner) if ["input", "type", "enter_text", "fill"].contains(&key.as_str()) => {
            let k = ["into", "target", "field", "element"].iter().find(|k| inner.contains_key(s(k))).copied().unwrap_or("into");
            inner.insert(s(k), new_sel);
        }
        Value::Mapping(inner) if ["target", "element", "on"].iter().any(|k| inner.contains_key(s(k))) => {
            let k = ["target", "element", "on"].into_iter().find(|k| inner.contains_key(s(k)))?;
            inner.insert(s(k), new_sel);
        }
        v => *v = new_sel,
    }
    Some(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Rect;

    fn el(text: &str, id: &str, x: i32, y: i32) -> Element {
        Element {
            text: text.into(),
            id: id.into(),
            class: "Button".into(),
            bounds: Rect { x1: x, y1: y, x2: x + 100, y2: y + 40 },
            clickable: true,
            enabled: true,
            ..Default::default()
        }
    }

    const SCREEN: (i32, i32) = (400, 800);

    #[test]
    fn a_step_that_finds_nothing_names_what_it_may_have_meant() {
        let els =
            vec![el("Add to cart", "", 10, 10), el("Add to cart", "", 10, 60), el("Coffee mug", "", 10, 110), el("Search", "", 10, 160)];
        assert_eq!(closest(&els, &Selector::any("Add to bag"), SCREEN), vec!["Add to cart"], "named once");
        assert_eq!(closest(&els, &Selector::any("serch"), SCREEN), vec!["Search"]);
        assert!(closest(&els, &Selector::any("Settings"), SCREEN).is_empty(), "nothing alike: nothing to suggest");
        assert!(closest(&els, &Selector { id: Some("buy".into()), ..Default::default() }, SCREEN).is_empty());
    }

    #[test]
    fn recorded_steps_replay_as_the_same_actions() {
        let actions = vec![
            Action::Launch { clear_state: true },
            Action::Tap(Selector { id: Some("login".into()), text: Some("Log in".into()), ..Default::default() }),
            Action::Input {
                target: Some(Selector::any("Email")),
                text: "qa@example.com".into(),
                clear: true,
                enter: true,
                secret: false,
                given: None,
            },
            Action::ScrollTo { target: Selector::any("Terms"), dir: Dir::Up, max: 5 },
            Action::Swipe(Dir::Left),
            Action::Press(crate::device::Key::Back),
            Action::AssertVisible { target: Selector::any("Welcome"), timeout: Some(5000) },
            Action::AssertNotVisible { target: Selector { contains: Some("Error".into()), ..Default::default() }, timeout: None },
            Action::Screenshot(Some("home".into())),
            Action::ExpectApi { url_contains: "/login".into(), method: Some("POST".into()), status: Some(200), timeout: None },
            Action::CheckUi,
        ];
        let steps: Vec<Value> = actions.iter().filter_map(|a| step_value(a, None)).collect();
        let text = flow_file("Login", Some("Auth"), "recorded", &steps);
        let f = crate::flow::parse_flow(&text, None).unwrap();
        assert_eq!(f.feature.as_deref(), Some("Auth"));
        let back: Vec<String> = f.steps.iter().map(|a| format!("{a:?}")).collect();
        let orig: Vec<String> = actions.iter().map(|a| format!("{a:?}")).collect();
        assert_eq!(back, orig, "\n{text}");
    }

    #[test]
    fn secrets_are_recorded_as_variables() {
        let pin = step_value(&Action::Keypad { keys: "246810".into(), submit: false }, Some("${APP_PIN}")).unwrap();
        assert_eq!(step_line(&pin), "keypad: \"${APP_PIN}\"");
        let pin = step_value(&Action::Keypad { keys: "246810".into(), submit: false }, None).unwrap();
        assert!(!step_line(&pin).contains("246810"));
        let pw = Action::Input {
            target: Some(Selector::any("Password")),
            text: "hunter2".into(),
            clear: true,
            enter: false,
            secret: true,
            given: None,
        };
        let line = step_line(&step_value(&pw, None).unwrap());
        assert!(!line.contains("hunter2") && line.contains(SECRET_PLACEHOLDER), "{line}");
        let line = step_line(&step_value(&pw, Some("${APP_PASSWORD}")).unwrap());
        assert!(line.contains("${APP_PASSWORD}") && !line.contains("hunter2"), "{line}");
    }

    #[test]
    fn stable_selectors() {
        let els = vec![el("Log in", "com.x:id/login", 10, 10), el("Pay 300", "pay", 10, 100), el("Help", "", 10, 200), el("", "", 10, 300)];
        let s = stable_selector(&els[0], &els, SCREEN);
        assert_eq!((s.id.as_deref(), s.text.as_deref()), (Some("login"), Some("Log in")));
        let s = stable_selector(&els[1], &els, SCREEN);
        assert_eq!((s.id.as_deref(), s.text.as_deref()), (Some("pay"), None), "amounts change between runs");
        assert_eq!(stable_selector(&els[2], &els, SCREEN).any.as_deref(), Some("Help"));
        assert_eq!(stable_selector(&els[3], &els, SCREEN).point.as_deref(), Some("15%,40%"));
        // A check box without a label: by the text beside it, without the amounts in that.
        let row = vec![el("", "", 10, 300), el("Remind me below 200 a day", "", 150, 300), el("Help", "", 10, 200)];
        let s = stable_selector(&row[0], &row, SCREEN);
        assert_eq!(inline(&selector_value(&s)), "{ class: \"Button\", left_of: { contains: \"Remind me below\" } }");
        let twins = vec![el("Add", "", 10, 10), el("Add", "", 10, 100)];
        let s = stable_selector(&twins[1], &twins, SCREEN);
        assert_eq!((s.text.as_deref(), s.index), (Some("Add"), Some(1)));
    }

    #[test]
    fn a_test_whose_name_is_taken_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("graphene-free-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let steps = |t: &str| vec![s("launch"), map(vec![("tap", s(t))])];
        let save = |name: &str, t: &str| {
            let (file, same) = free_file(&dir, name, &steps(t));
            if !same {
                std::fs::write(&file, flow_file(name, None, "Recorded.", &steps(t))).unwrap();
            }
            (file.file_name().unwrap().to_string_lossy().to_string(), same)
        };
        assert_eq!(save("Add a lamp", "Lamp"), ("add-a-lamp.yaml".into(), false));
        assert_eq!(save("Add a lamp", "Mug"), ("add-a-lamp-2.yaml".into(), false));
        assert_eq!(save("Add a lamp", "Desk"), ("add-a-lamp-3.yaml".into(), false));
        assert_eq!(save("Add a lamp", "Mug"), ("add-a-lamp-2.yaml".into(), true), "the same test is not saved twice");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A row is added on top: the step still means the button it was recorded on.
    #[test]
    fn a_button_in_a_row_is_kept_by_its_row() {
        let list = |names: &[&str], id: &str| -> Vec<Element> {
            let row = |(i, name): (usize, &&str)| {
                let y = 10 + 60 * i as i32;
                let id = if id.is_empty() { String::new() } else { format!("{id}{i}") };
                [Element { clickable: false, class: "Text".into(), ..el(name, "", 10, y) }, el("Add", &id, 200, y)]
            };
            names.iter().enumerate().flat_map(row).collect()
        };
        let mug = Selector { next_to: Some(Box::new(Selector::any("Mug"))), ..Selector::any("Add") };
        for id in ["", "add-"] {
            let (before, after) = (list(&["Lamp", "Mug"], id), list(&["Desk", "Lamp", "Mug"], id));
            let at = ui::find(&before, &mug, SCREEN).unwrap();
            assert_eq!(at.bounds, before[3].bounds);
            let kept = keep_place(&mug, stable_selector(at, &before, SCREEN), at, &before, SCREEN);
            assert_eq!(inline(&selector_value(&kept)), "{ text: \"Add\", next_to: \"Mug\" }");
            // As it reads back from the file.
            let kept = Selector::from_yaml(&selector_value(&kept)).unwrap();
            assert_eq!(ui::find(&after, &kept, SCREEN).unwrap().bounds, after[5].bounds);
            // The mug is gone: the button of another row is not taken for it.
            assert!(heal(&list(&["Lamp"], id), &kept, SCREEN, |_| false).is_none());
        }

        // Picked by its number, as an AI agent does: by the text of its row, and by a number where no text is its own.
        let (before, after) = (list(&["Lamp", "Mug"], ""), list(&["Desk", "Lamp", "Mug"], ""));
        let kept = picked(&before[3], &before, SCREEN);
        assert_eq!(kept.index, None);
        assert_eq!(ui::find(&after, &kept, SCREEN).unwrap().bounds, after[5].bounds);
        let same = list(&["Mug", "Mug"], "");
        assert_eq!(picked(&same[3], &same, SCREEN).index, Some(1));
        // What was said without a place stays as it was.
        let any = Selector::any("Add");
        let kept = keep_place(&any, stable_selector(&same[1], &same, SCREEN), &same[1], &same, SCREEN);
        assert_eq!(inline(&selector_value(&kept)), "\"Add\"");
        // A selector by what is inside it reads back whole.
        let has = Selector { class: Some("Row".into()), has: vec![Selector::any("Mug")], ..Default::default() };
        assert_eq!(Selector::from_yaml(&selector_value(&has)).unwrap().has.len(), 1);
    }

    #[test]
    fn heals_renamed_and_re_identified_elements() {
        let no = |_: &Element| false;
        let els = vec![el("Sign in", "login", 10, 10), el("Create account", "signup", 10, 100)];
        // The text changed but the id stayed.
        let sel = Selector { id: Some("login".into()), text: Some("Log in".into()), ..Default::default() };
        assert_eq!(heal(&els, &sel, SCREEN, no).unwrap().text, "Sign in");
        // A close text match.
        assert_eq!(heal(&els, &Selector::any("Create an account"), SCREEN, no).unwrap().id, "signup");
        // Nothing close: no guess.
        assert!(heal(&els, &Selector::any("Checkout"), SCREEN, no).is_none());
        // Two equally close candidates: no guess.
        let twins = vec![el("Pay now", "", 10, 10), el("Pay later", "", 10, 100)];
        assert!(heal(&twins, &Selector::any("Pay soon"), SCREEN, no).is_none());
        // The opposite is not a close match.
        for (was, now) in [("Check in", "Check out"), ("Enable alerts", "Disable alerts")] {
            assert!(heal(&[el(now, "", 10, 10)], &Selector::any(was), SCREEN, no).is_none(), "{was} is not {now}");
        }
        // What was there beside it when the flow passed is something else.
        assert!(heal(&els, &Selector::any("Create an account"), SCREEN, |e| e.id == "signup").is_none());
        // Nor is it one in another place or state, or the only one left of several.
        let text = |t: &str, y: i32| Element { clickable: false, class: "Text".into(), joins: 1, ..el(t, "", 10, y) };
        let add = |t: &str, y: i32| Element { joins: 2, ..el(t, "", 10, y) };
        let cards = |b: &str| {
            vec![
                text("Rug", 10),
                Element { joins: 2, ..text("Sold out", 60) },
                text("Mug", 200),
                Element { joins: 2, ..text("$12", 250) },
                add(b, 300),
            ]
        };
        let next_to = |to: &str| Selector { next_to: Some(Box::new(Selector::any(to))), ..Selector::any("Add to cart") };
        for (label, to, may) in [("Add to cart", "Rug", false), ("Add to basket", "Rug", false), ("Add to my cart", "Mug", true)] {
            let els = cards(label);
            assert_eq!(may_be(&els[4], &next_to(to), &els, SCREEN), may, "{label:?} next to {to}");
        }
        let els = cards("Add to cart");
        assert!(!may_be(&els[4], &Selector { index: Some(1), ..Selector::any("Add to cart") }, &els, SCREEN));
        assert!(!may_be(&els[4], &Selector { enabled: Some(false), ..Selector::any("Add to card") }, &els, SCREEN));
        assert!(may_be(&els[4], &Selector::any("Add to card"), &els, SCREEN));
    }

    #[test]
    fn rewrites_one_step_and_keeps_the_rest() {
        let text = "# Login test\nname: Login\nenv: { EMAIL: qa@example.com }\nsteps:\n  - launch\n  # the button\n  - tap: \"Log in\"\n  - input:\n      into: Email\n      text: \"${EMAIL}\"\n\n  - assert_visible: Welcome\n";
        let step = retarget_step(text, 2, &Selector { id: Some("email_field".into()), ..Default::default() }).unwrap();
        assert_eq!(step_line(&step), "input: { into: { id: \"email_field\" }, text: \"${EMAIL}\" }");
        let out = rewrite_step(text, 2, &step, "healed: was \"Email\"").unwrap();
        assert!(out.contains("  # healed: was \"Email\"\n  - input: { into: { id: \"email_field\" }, text: \"${EMAIL}\" }\n\n  - assert_visible: Welcome\n"), "{out}");
        assert!(
            out.starts_with(
                "# Login test\nname: Login\nenv: { EMAIL: qa@example.com }\nsteps:\n  - launch\n  # the button\n  - tap: \"Log in\"\n"
            ),
            "{out}"
        );
        let tap = retarget_step(text, 1, &Selector::any("Sign in")).unwrap();
        assert_eq!(step_line(&tap), "tap: \"Sign in\"");
        // A bare list of steps works too.
        let out = rewrite_step("- launch\n- tap: Go\n", 1, &tap, "x").unwrap();
        assert_eq!(out, "- launch\n# x\n- tap: \"Sign in\"\n");
    }

    #[test]
    fn another_amount_is_not_the_same_element_renamed() {
        let no = |_: &Element| false;
        let els = vec![el("Total $12.00", "", 10, 10)];
        assert!(heal(&els, &Selector::any("Total $24.00"), SCREEN, no).is_none());
        assert!(heal(&els, &Selector::any("Totals $12.00"), SCREEN, no).is_some());
    }
}
