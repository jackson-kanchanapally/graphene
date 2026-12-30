//! Element selectors, matching and screen fingerprints.

use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

use crate::device::{Element, Rect};

/// How a step targets an element. In YAML a bare string is shorthand for
/// "text, description or id equal to this (then contains, case-insensitive)".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Selector {
    pub text: Option<String>,
    pub id: Option<String>,
    pub desc: Option<String>,
    pub class: Option<String>,
    /// Matches text, desc or id containing this (case-insensitive).
    pub contains: Option<String>,
    /// Pick the n-th match (0-based).
    pub index: Option<usize>,
    /// "x,y" absolute or "50%,80%" relative point. Skips element lookup.
    pub point: Option<String>,
    /// Element number from the last `screen` listing (MCP / agent mode).
    pub element: Option<usize>,
    /// A pattern (regular expression, or plain text) the whole text or description matches, whatever the case.
    pub matches: Option<String>,
    /// The same for the id.
    pub id_matches: Option<String>,
    pub enabled: Option<bool>,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub focused: Option<bool>,
    /// Where it is relative to another element; the nearest one is taken. Each, like `child_of` and `has`, takes
    /// a plain text as a step does (`below: "Total"`) or the long form (`below: { text: Total }`).
    #[serde(deserialize_with = "nested")]
    pub above: Option<Box<Selector>>,
    #[serde(deserialize_with = "nested")]
    pub below: Option<Box<Selector>>,
    #[serde(deserialize_with = "nested")]
    pub left_of: Option<Box<Selector>>,
    #[serde(deserialize_with = "nested")]
    pub right_of: Option<Box<Selector>>,
    /// The one closest to this element, whichever side it is on.
    #[serde(deserialize_with = "nested")]
    pub next_to: Option<Box<Selector>>,
    /// What it says for its name: "Total" says "$12.00" as `Total: $12.00`, or with the amount beside or below it.
    /// Amounts are compared as numbers.
    pub says: Option<String>,
    /// `above` … `right_of` go by distance alone, as Maestro's do.
    #[serde(skip)]
    pub by_distance: bool,
    /// Inside this element.
    #[serde(deserialize_with = "nested")]
    pub child_of: Option<Box<Selector>>,
    /// With all of these inside it: one, or a list.
    #[serde(deserialize_with = "nested_list")]
    pub has: Vec<Selector>,
    /// Width, height and how far off each may be.
    pub size: Option<(Option<i32>, Option<i32>, i32)>,
    /// `text` (has any), `long-text` (200 characters or more), `square`.
    pub traits: Vec<String>,
    /// Where in the element to touch it ("90%,50%" or "10,10") instead of its middle.
    pub offset: Option<String>,
    /// Internal: free-form shorthand.
    #[serde(skip)]
    pub any: Option<String>,
}

/// A step's description as people read it, without the selectors' syntax: `Tap text="Home"` → `Tap "Home"`,
/// `class=Switch [1]` → `the 2nd Switch`, `contains="Pay"` → `the one with "Pay"`. For the terminal only:
/// what is kept of a step (run.json, the workbook) keeps its description.
pub fn plain_step(desc: &str) -> String {
    let nth = |n: usize| {
        let k = n + 1;
        let end = match (k % 10, k % 100) {
            (1, x) if x != 11 => "st",
            (2, x) if x != 12 => "nd",
            (3, x) if x != 13 => "rd",
            _ => "th",
        };
        format!("{k}{end}")
    };
    let mut s = desc.to_string();
    for (re, with) in
        [(r#"\b(?:text|desc)="([^"]*)""#, "\"$1\"".to_string()), (r#"\bcontains="([^"]*)""#, "the one with \"$1\"".to_string())]
    {
        s = regex_lite::Regex::new(re).map_or(s.clone(), |r| r.replace_all(&s, with.as_str()).into_owned());
    }
    // (A kind with its place among those found: "the 2nd Switch".)
    if let Ok(re) = regex_lite::Regex::new(r"\bclass=(\S+)(?: \[(\d+)\])?") {
        s = re
            .replace_all(&s, |c: &regex_lite::Captures| match c.get(2).and_then(|n| n.as_str().parse::<usize>().ok()) {
                Some(n) => format!("the {} {}", nth(n), &c[1]),
                None => format!("a {}", &c[1]),
            })
            .into_owned();
    }
    if let Ok(re) = regex_lite::Regex::new(r" \[(\d+)\]") {
        s = re
            .replace_all(&s, |c: &regex_lite::Captures| {
                format!(" ({} found)", c[1].parse::<usize>().map_or_else(|_| c[1].to_string(), nth))
            })
            .into_owned();
    }
    s
}

/// A selector inside another (`below`, `child_of`…): a plain text or number, as a step takes, or the long form.
fn nested<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Box<Selector>>, D::Error> {
    let v = Option::<serde_yaml::Value>::deserialize(d)?;
    match v {
        None | Some(serde_yaml::Value::Null) => Ok(None),
        Some(v) => Selector::from_yaml(&v).map(|s| Some(Box::new(s))).map_err(serde::de::Error::custom),
    }
}

/// `has:` with one selector or a list of them, each as `nested` takes it.
fn nested_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Selector>, D::Error> {
    match serde_yaml::Value::deserialize(d)? {
        serde_yaml::Value::Null => Ok(vec![]),
        serde_yaml::Value::Sequence(items) => items.iter().map(|v| Selector::from_yaml(v).map_err(serde::de::Error::custom)).collect(),
        one => Selector::from_yaml(&one).map(|s| vec![s]).map_err(serde::de::Error::custom),
    }
}

impl Selector {
    pub fn any(s: &str) -> Self {
        Selector { any: Some(s.to_string()), ..Default::default() }
    }

    pub fn from_yaml(v: &serde_yaml::Value) -> anyhow::Result<Selector> {
        match v {
            serde_yaml::Value::String(s) => Ok(Selector::any(s)),
            serde_yaml::Value::Number(n) => Ok(Selector::any(&n.to_string())),
            serde_yaml::Value::Mapping(_) => Ok(serde_yaml::from_value(v.clone())?),
            other => anyhow::bail!("invalid selector: {other:?}"),
        }
    }

    /// Does it say where the element is by another one: next to, below, inside it?
    pub fn has_place(&self) -> bool {
        let by = [&self.above, &self.below, &self.left_of, &self.right_of, &self.child_of, &self.next_to];
        by.into_iter().any(Option::is_some) || !self.has.is_empty()
    }

    /// Are the elements on the screen that say where this one is?
    pub fn place_is_there(&self, els: &[Element], screen: (i32, i32)) -> bool {
        let by = [&self.above, &self.below, &self.left_of, &self.right_of, &self.child_of, &self.next_to];
        by.into_iter().flatten().map(|b| &**b).chain(&self.has).all(|s| find(els, s, screen).is_some())
    }

    /// The same element, in the place that `other` says.
    pub fn placed_as(self, other: &Selector) -> Selector {
        let o = other.clone();
        Selector {
            above: o.above,
            below: o.below,
            left_of: o.left_of,
            right_of: o.right_of,
            child_of: o.child_of,
            next_to: o.next_to,
            has: o.has,
            by_distance: o.by_distance,
            ..self
        }
    }

    /// Does it say anything of the element itself, and not only where it is?
    pub fn names_itself(&self) -> bool {
        self.text.is_some() || self.id.is_some() || self.desc.is_some() || self.any.is_some() || self.class.is_some()
    }

    /// Does it name a field for a password?
    pub fn names_password(&self) -> bool {
        let named = [&self.any, &self.text, &self.id, &self.desc, &self.contains, &self.matches, &self.id_matches];
        named.into_iter().flatten().any(|n| crate::util::is_password_name(n))
    }

    pub fn describe(&self) -> String {
        let mut parts = vec![];
        if let Some(a) = &self.any {
            parts.push(format!("\"{a}\""));
        }
        if let Some(v) = &self.text {
            parts.push(format!("text=\"{v}\""))
        }
        if let Some(v) = &self.id {
            parts.push(format!("id={v}"))
        }
        if let Some(v) = &self.desc {
            parts.push(format!("desc=\"{v}\""))
        }
        if let Some(v) = &self.matches {
            parts.push(format!("\"{v}\""))
        }
        if let Some(v) = &self.id_matches {
            parts.push(format!("id={v}"))
        }
        if let Some(v) = &self.class {
            parts.push(format!("class={v}"))
        }
        if let Some(v) = &self.contains {
            parts.push(format!("contains=\"{v}\""))
        }
        if let Some(v) = &self.point {
            parts.push(format!("point({v})"))
        }
        if let Some(v) = &self.element {
            parts.push(format!("element #{v}"))
        }
        for (yes, no, v) in [
            ("enabled", "disabled", self.enabled),
            ("checked", "unchecked", self.checked),
            ("selected", "unselected", self.selected),
            ("focused", "unfocused", self.focused),
        ] {
            if let Some(v) = v {
                parts.push((if v { yes } else { no }).into());
            }
        }
        for (word, v) in [
            ("above", &self.above),
            ("below", &self.below),
            ("left of", &self.left_of),
            ("right of", &self.right_of),
            ("inside", &self.child_of),
            ("next to", &self.next_to),
        ] {
            if let Some(v) = v {
                parts.push(format!("{word} ({})", v.describe()));
            }
        }
        for h in &self.has {
            parts.push(format!("containing ({})", h.describe()));
        }
        parts.extend(self.traits.iter().map(|t| format!("any {t}")));
        if let Some((w, h, _)) = self.size {
            let n = |v: Option<i32>| v.map_or("any".to_string(), |v| v.to_string());
            parts.push(format!("{}x{}", n(w), n(h)));
        }
        if let Some(v) = &self.says {
            parts.push(format!("saying \"{v}\""));
        }
        if let Some(v) = self.index {
            parts.push(format!("[{v}]"))
        }
        parts.join(" ")
    }

    /// Where to touch the element found.
    pub fn touch_point(&self, e: &Element) -> (i32, i32) {
        let b = e.bounds;
        let inside = Selector { point: self.offset.clone(), ..Default::default() }.resolve_point((b.w(), b.h()));
        inside.map_or_else(|| e.touch_point(), |(x, y)| (b.x1 + x, b.y1 + y))
    }

    /// Resolve a point selector against the screen size.
    pub fn resolve_point(&self, screen: (i32, i32)) -> Option<(i32, i32)> {
        let p = self.point.as_ref()?;
        let (a, b) = p.split_once(',')?;
        let conv = |s: &str, total: i32| -> Option<i32> {
            let s = s.trim();
            if let Some(pct) = s.strip_suffix('%') {
                Some((pct.trim().parse::<f32>().ok()? / 100.0 * total as f32) as i32)
            } else {
                s.parse::<f32>().ok().map(|v| v as i32)
            }
        };
        Some((conv(a, screen.0)?, conv(b, screen.1)?))
    }
}

/// Lowercase with every run of whitespace (newlines from wrapped labels included) as one space.
pub fn fold_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn eq_ci(a: &str, b: &str) -> bool {
    fold_ws(a) == fold_ws(b)
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    let needle = fold_ws(needle);
    !needle.is_empty() && fold_ws(hay).contains(&needle)
}

/// Like `contains_ci`, but a number is only in a text as a number of its own: "0" is not in "$1.00", "10" not in "$10,000".
fn mentions(hay: &str, needle: &str) -> bool {
    let needle = fold_ws(needle);
    if needle.is_empty() || !needle.chars().all(|c| c.is_ascii_digit()) {
        return contains_ci(hay, &needle);
    }
    let hay = fold_ws(hay);
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    hay.match_indices(&needle).any(|(i, _)| {
        let (mut before, mut after) = (hay[..i].chars().rev(), hay[i + needle.len()..].chars());
        let (b, a) = (before.next(), after.next());
        !(digit(b) || digit(a) || matches!(b, Some('.' | ',')) && digit(before.next()) || a == Some(',') && digit(after.next()))
    })
}

/// What follows `name` in a text that has it as a word of its own: ": $24.00" for "Total" in "Total: $24.00", nothing in
/// "Subtotal $20.00".
fn after_name(text: &str, name: &str) -> Option<String> {
    let (text, name) = (fold_ws(text), fold_ws(name));
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let at = text.match_indices(&name).find(|(i, m)| !word(text[..*i].chars().last()) && !word(text[i + m.len()..].chars().next()))?.0;
    (!name.is_empty()).then(|| text[at + name.len()..].to_string())
}

/// What the screen says for a name: the rest of the element's own text, or else the texts right beside and below it.
fn said(e: &Element, name: Option<&str>, els: &[Element], screen: (i32, i32)) -> Vec<String> {
    let own = |t: &str| match name {
        Some(n) => after_name(t, n),
        None => Some(fold_ws(t)),
    };
    let trimmed = |t: String| {
        let t = t.trim_start_matches(|c: char| c.is_whitespace() || ":-–—=(".contains(c));
        let t = ["is ", "are "].iter().find_map(|w| t.strip_prefix(w)).unwrap_or(t);
        t.trim_end_matches(|c: char| c.is_whitespace() || ".!)".contains(c)).to_string()
    };
    let rest: Vec<String> = [&e.text, &e.desc].into_iter().filter_map(|t| own(t)).map(trimmed).filter(|t| !t.is_empty()).collect();
    if !rest.is_empty() {
        return rest;
    }
    let (b, h) = (e.bounds, e.bounds.h().max(1));
    let texts = || els.iter().filter(|x| visible(x, screen) && !x.text.trim().is_empty() && x.bounds != b && !x.bounds.contains(&b));
    let right = texts().filter(|x| x.bounds.x1 >= b.x2 - 2 && in_line((x.bounds.y1, x.bounds.y2), (b.y1, b.y2)));
    let under =
        texts().filter(|x| x.bounds.y1 >= b.y2 - 2 && x.bounds.y1 - b.y2 <= h * 3 / 2 && in_line((x.bounds.x1, x.bounds.x2), (b.x1, b.x2)));
    let mut out: Vec<String> = vec![];
    out.extend(right.min_by_key(|x| x.bounds.x1).map(|x| trimmed(fold_ws(&x.text))));
    out.extend(under.min_by_key(|x| x.bounds.y1).map(|x| trimmed(fold_ws(&x.text))));
    out
}

/// A text that is one number with little around it: the number, and what is around it ("$1,200.50" → 1200.5, "$").
fn amount(t: &str) -> Option<(f64, String)> {
    let first = t.find(|c: char| c.is_ascii_digit())?;
    let last = t.rfind(|c: char| c.is_ascii_digit())? + 1;
    let n = &t[first..last];
    if !n.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',') {
        return None;
    }
    // The decimal point: the last of the two signs, unless it is a comma before each group of three.
    let decimal = match (n.rfind('.'), n.rfind(',')) {
        (Some(p), Some(c)) => Some(p.max(c)),
        (Some(p), None) => Some(p),
        (None, Some(c)) => (n.len() - c != 4).then_some(c),
        (None, None) => None,
    };
    let plain: String =
        n.char_indices().filter_map(|(i, c)| if Some(i) == decimal { Some('.') } else { c.is_ascii_digit().then_some(c) }).collect();
    let around: String = t[..first].chars().chain(t[last..].chars()).filter(|c| !c.is_whitespace()).collect();
    let (minus, around) = (t[..first].contains(['-', '−']), around.replace(['-', '−'], ""));
    plain.parse::<f64>().ok().map(|v| (if minus { -v } else { v }, around))
}

/// Does the screen's value mean the one expected? "12" is "$12.00", and neither "$12.50" nor "12 items".
fn same_value(shown: &str, wanted: &str) -> bool {
    let (shown, wanted) = (fold_ws(shown), fold_ws(wanted));
    if shown == wanted {
        return true;
    }
    match (amount(&shown), amount(&wanted)) {
        (Some((a, about)), Some((b, around))) => {
            let bare = around.is_empty() && !about.contains('%') && about.chars().filter(|c| c.is_alphabetic()).count() <= 3;
            (a - b).abs() < 1e-9 && (around == about || bare)
        }
        _ => false,
    }
}

/// What the screen has instead, when what a selector names is there and only its value or state is another: `says "$24.00"`,
/// `is disabled`.
pub fn other_value(els: &[Element], sel: &Selector, screen: (i32, i32)) -> Option<String> {
    let named = Selector { says: None, enabled: None, checked: None, selected: None, ..sel.clone() };
    if sel.says.is_some() {
        let name = sel.any.as_deref().or(sel.text.as_deref());
        let holders = named_in(els, &named, screen);
        let mut all: Vec<String> = holders.iter().flat_map(|e| said(e, name, els, screen)).collect();
        all.dedup();
        all.truncate(3);
        return (!all.is_empty()).then(|| format!("says {}", all.iter().map(|t| format!("\"{t}\"")).collect::<Vec<_>>().join(" and ")));
    }
    let e = *find_all(els, &named, screen).first()?;
    [
        (sel.enabled, e.enabled, "enabled", "disabled"),
        (sel.checked, e.checked.unwrap_or(false), "checked", "not checked"),
        (sel.selected, e.selected, "selected", "not selected"),
    ]
    .into_iter()
    .find_map(|(want, is, yes, no)| want.filter(|w| *w != is).map(|_| format!("is {}", if is { yes } else { no })))
}

/// Everything whose text has the selector's name as words of its own, or that it matches otherwise.
fn named_in<'a>(els: &'a [Element], sel: &Selector, screen: (i32, i32)) -> Vec<&'a Element> {
    let Some(name) = sel.any.as_deref().or(sel.text.as_deref()) else { return find_all(els, sel, screen) };
    let has = |e: &Element| after_name(&e.text, name).is_some() || after_name(&e.desc, name).is_some();
    els.iter().filter(|e| visible(e, screen) && has(e) && fits(e, sel, els, screen)).collect()
}

/// How far apart two boxes are, and then their middles.
fn apart(a: &Rect, b: &Rect) -> (i64, i64) {
    let gap = |a1: i32, a2: i32, b1: i32, b2: i32| i64::from((b1 - a2).max(a1 - b2).max(0)).pow(2);
    let ((x, y), (ax, ay)) = (a.center(), b.center());
    (gap(a.x1, a.x2, b.x1, b.x2) + gap(a.y1, a.y2, b.y1, b.y2), i64::from(x - ax).pow(2) + i64::from(y - ay).pow(2))
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn id_matches(el_id: &str, want: &str) -> bool {
    if el_id.is_empty() || want.is_empty() {
        return false;
    }
    let short = el_id.rsplit('/').next().unwrap_or(el_id);
    el_id == want || short == want || norm(short) == norm(want)
}

/// Is it on the screen, at least in part?
pub fn in_view(e: &Element, screen: (i32, i32)) -> bool {
    visible(e, screen)
}

fn visible(e: &Element, screen: (i32, i32)) -> bool {
    e.bounds.w() > 0 && e.bounds.h() > 0 && e.bounds.x2 > 0 && e.bounds.y2 > 0 && e.bounds.x1 < screen.0 && e.bounds.y1 < screen.1
}

/// Does a whole text match a pattern: as plain text, or as a regular expression?
struct Pattern<'a>(&'a str, Option<regex_lite::Regex>);

impl<'a> Pattern<'a> {
    fn new(p: &'a str) -> Self {
        let special = p.contains(|c: char| "\\.+*?()|[]{}^$".contains(c));
        Pattern(p, special.then(|| regex_lite::Regex::new(&format!("(?is)^(?:{p})$")).ok()).flatten())
    }

    fn hit(&self, s: &str) -> bool {
        !s.is_empty()
            && (eq_ci(s, self.0) || self.1.as_ref().is_some_and(|r| r.is_match(s) || s.contains('\n') && r.is_match(&s.replace('\n', " "))))
    }
}

/// The conditions of a selector beyond its text and id.
fn fits(e: &Element, sel: &Selector, els: &[Element], screen: (i32, i32)) -> bool {
    let flag = |want: Option<bool>, is: bool| want.is_none_or(|w| w == is);
    // iOS does not say which field has the focus: the one that is typed into, when the keyboard is up and only one can be.
    let focused = e.focused
        || e.editable
            && els.iter().any(|x| x.class == "Key")
            && !els.iter().any(|x| x.focused)
            && els.iter().filter(|x| x.editable && visible(x, screen)).count() == 1;
    let near = |v: i32, want: Option<i32>, off: i32| want.is_none_or(|w| (v - w).abs() <= off);
    let is = |t: &String| match t.as_str() {
        "text" => !e.text.trim().is_empty() || !e.desc.trim().is_empty(),
        "long-text" => e.text.chars().count().max(e.desc.chars().count()) >= 200,
        "square" => (e.bounds.w() - e.bounds.h()).abs() * 100 < 3 * e.bounds.w().max(e.bounds.h()),
        _ => false,
    };
    sel.traits.iter().all(is)
        && flag(sel.enabled, e.enabled)
        && flag(sel.checked, e.checked.unwrap_or(false))
        && flag(sel.selected, e.selected)
        && flag(sel.focused, focused)
        && sel.size.is_none_or(|(w, h, off)| near(e.bounds.w(), w, off) && near(e.bounds.h(), h, off))
        && sel
            .child_of
            .as_ref()
            .is_none_or(|p| find_all(els, p, screen).iter().any(|p| p.bounds != e.bounds && p.bounds.contains(&e.bounds)))
        && sel.has.iter().all(|c| find_all(els, c, screen).iter().any(|c| c.bounds != e.bounds && e.bounds.contains(&c.bounds)))
}

/// Do two spans (the heights of two elements, or their widths) lie in one line: half of the smaller one at least?
fn in_line(a: (i32, i32), b: (i32, i32)) -> bool {
    (a.1.min(b.1) - a.0.max(b.0)) * 2 >= (a.1 - a.0).min(b.1 - b.0)
}

/// Keep what is above, below or beside the elements the selector names, the nearest first. Beside is in the same
/// row: the check box left of a text, not a wide button further up whose middle happens to be nearer. Above and below
/// prefer the same column.
fn by_place<'a>(out: Vec<&'a Element>, sel: &Selector, els: &[Element], screen: (i32, i32)) -> Vec<&'a Element> {
    let mut out: Vec<(bool, i64, &Element)> = out.into_iter().map(|e| (false, 0, e)).collect();
    type Beside = fn(&Rect, &Rect) -> bool;
    let sides: [(&Option<Box<Selector>>, Beside); 4] = [
        (&sel.above, |e, o| e.y2 <= o.y1 || e.y1 < o.y1 && e.y2 < o.y2),
        (&sel.below, |e, o| e.y1 >= o.y2 || e.y1 > o.y1 && e.y2 > o.y2),
        (&sel.left_of, |e, o| e.x2 <= o.x1 || e.x1 < o.x1 && e.x2 < o.x2),
        (&sel.right_of, |e, o| e.x1 >= o.x2 || e.x1 > o.x1 && e.x2 > o.x2),
    ];
    let mut placed = false;
    if let Some(other) = &sel.next_to {
        placed = true;
        let anchors = find_all(els, other, screen);
        // (The name itself, or a card that has both in it, is not beside it.)
        out.retain(|(_, _, e)| !anchors.iter().any(|a| a.bounds == e.bounds || e.bounds.contains(&a.bounds)));
        out.retain(|_| !anchors.is_empty());
        out.sort_by_key(|(_, _, e)| anchors.iter().map(|a| apart(&e.bounds, &a.bounds)).min());
        out.iter_mut().enumerate().for_each(|(i, o)| o.1 = i as i64);
    }
    for (i, other, beside) in sides.iter().enumerate().filter_map(|(i, (o, f))| o.as_ref().map(|o| (i, o, f))) {
        placed = true;
        let sideways = i >= 2;
        let lined = |e: &Rect, a: &Rect| match sideways {
            _ if sel.by_distance => true,
            true => in_line((e.y1, e.y2), (a.y1, a.y2)),
            false => in_line((e.x1, e.x2), (a.x1, a.x2)),
        };
        let anchors = find_all(els, other, screen);
        out = out
            .into_iter()
            .filter_map(|(off, far, e)| {
                let (x, y) = e.bounds.center();
                let d = |a: &&Element| {
                    let (ax, ay) = a.bounds.center();
                    (!lined(&e.bounds, &a.bounds), i64::from(x - ax).pow(2) + i64::from(y - ay).pow(2))
                };
                let nearest = anchors.iter().filter(|a| beside(&e.bounds, &a.bounds)).map(d).min();
                nearest.filter(|(o, _)| !(sideways && *o)).map(|(o, d)| (off || o, far + d, e))
            })
            .collect();
    }
    if placed {
        out.sort_by_key(|(off, d, _)| (*off, *d));
    }
    out.into_iter().map(|(_, _, e)| e).collect()
}

/// Find matching elements, best first.
pub fn find_all<'a>(els: &'a [Element], sel: &Selector, screen: (i32, i32)) -> Vec<&'a Element> {
    if let Some(wanted) = &sel.says {
        let name = sel.any.as_deref().or(sel.text.as_deref());
        let named = Selector { says: None, ..sel.clone() };
        let mut out = named_in(els, &named, screen);
        out.retain(|e| said(e, name, els, screen).iter().any(|s| same_value(s, wanted)));
        return out;
    }
    let vis: Vec<&Element> = els.iter().filter(|e| visible(e, screen)).collect();
    let mut out: Vec<&Element> = if let Some(a) = &sel.any {
        // Exact first, then contains.
        let exact: Vec<&Element> = vis.iter().copied().filter(|e| eq_ci(&e.text, a) || eq_ci(&e.desc, a) || id_matches(&e.id, a)).collect();
        if !exact.is_empty() {
            exact
        } else {
            let by_text: Vec<&Element> = vis.iter().copied().filter(|e| mentions(&e.text, a) || mentions(&e.desc, a)).collect();
            if !by_text.is_empty() {
                by_text
            } else {
                // Last resort: id contains the words ("Email" → email_input).
                let n = norm(a);
                vis.iter().copied().filter(|e| !e.id.is_empty() && n.len() >= 3 && norm(e.short_id()).contains(&n)).collect()
            }
        }
    } else {
        let (text, id) = (sel.matches.as_deref().map(Pattern::new), sel.id_matches.as_deref().map(Pattern::new));
        vis.iter()
            .copied()
            .filter(|e| text.as_ref().is_none_or(|p| p.hit(&e.text) || p.hit(&e.desc)))
            .filter(|e| id.as_ref().is_none_or(|p| p.hit(&e.id) || p.hit(e.short_id())))
            .filter(|e| sel.text.as_ref().is_none_or(|t| eq_ci(&e.text, t)))
            .filter(|e| sel.id.as_ref().is_none_or(|t| id_matches(&e.id, t)))
            .filter(|e| sel.desc.as_ref().is_none_or(|t| eq_ci(&e.desc, t)))
            .filter(|e| sel.class.as_ref().is_none_or(|t| e.class.ends_with(t.as_str())))
            .filter(|e| sel.contains.as_ref().is_none_or(|t| contains_ci(&e.text, t) || contains_ci(&e.desc, t) || contains_ci(&e.id, t)))
            .collect()
    };
    // ("Pay" is not enabled because a heading that says "Pay" is.)
    if sel.any.is_some() {
        let against = |e: &&Element| sel.enabled == Some(true) && !e.enabled || sel.checked == Some(false) && e.checked == Some(true);
        if out.iter().any(against) {
            return vec![];
        }
    }
    out.retain(|e| fits(e, sel, els, screen));
    // Prefer clickable, then smaller (more specific) elements; keep document order otherwise.
    out.sort_by_key(|e| (!e.clickable && !e.editable, e.bounds.area() / 1000));
    out = by_place(out, sel, els, screen);
    // (A Maestro selector counts from the top of the screen down, and so does a person: "the second 'Add'".)
    if sel.index.is_some() && (sel.matches.is_some() || sel.id_matches.is_some() || sel.any.is_some()) {
        if sel.any.is_some() && out.iter().any(|e| e.clickable || e.editable) {
            out.retain(|e| e.clickable || e.editable);
        }
        out.sort_by_key(|e| (e.bounds.y1, e.bounds.x1));
        out.dedup_by_key(|e| e.bounds);
    }
    if let Some(i) = sel.index {
        return out.get(i).map(|e| vec![*e]).unwrap_or_default();
    }
    out
}

/// Whether `e` matches the selector as written, not only by containing its shorthand text.
pub fn exact(e: &Element, sel: &Selector) -> bool {
    sel.says.is_some() || sel.any.as_ref().is_none_or(|a| eq_ci(&e.text, a) || eq_ci(&e.desc, a) || id_matches(&e.id, a))
}

/// Everything the screen shows, positions included, to tell when it has stopped changing.
pub fn fingerprint(els: &[Element]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for e in els {
        (&e.class, &e.text, &e.desc, e.bounds).hash(&mut h);
    }
    h.finish()
}

/// The same, with what a control is set to and which has the focus: whether anything at all came of a tap.
pub fn state(els: &[Element]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    fingerprint(els).hash(&mut h);
    for e in els {
        (e.checked, e.selected, e.enabled, e.focused).hash(&mut h);
    }
    h.finish()
}

/// Is the place where `e` is touched out of a finger's reach at the bottom of the screen: past its edge, or under something
/// drawn over it, as a list's row is behind a fixed footer? What is drawn later lies on top. What lies inside `e` and is
/// listed right after it belongs to it, except for an iOS button, which has no elements of its own: that is a footer's logo.
pub fn under_footer(e: &Element, els: &[Element], screen: (i32, i32)) -> bool {
    let Some(i) = els.iter().position(|x| x.bounds == e.bounds && x.class == e.class && x.text == e.text) else { return false };
    let y = e.touch_point().1;
    let own = els[i + 1..].iter().take_while(|o| e.class != "Button" && e.bounds.contains(&o.bounds)).count();
    y * 100 >= screen.1 * 99
        || y * 100 > screen.1 * 85
            && els[i + 1 + own..]
                .iter()
                .filter(|o| visible(o, screen) && o.class != "Key")
                .any(|o| !o.bounds.contains(&e.bounds) && o.bounds.y2 < screen.1 && e.bounds.intersection(&o.bounds) * 10 > o.bounds.area())
}

pub fn find<'a>(els: &'a [Element], sel: &Selector, screen: (i32, i32)) -> Option<&'a Element> {
    find_all(els, sel, screen).into_iter().next()
}

/// An element matching `sel` that is in the tree but above or below the screen (iOS lists the rows of a scrolled
/// page with their positions), and only when it is clear which: one match, or the first below.
pub fn find_beyond<'a>(els: &'a [Element], sel: &Selector, screen: (i32, i32)) -> Option<&'a Element> {
    let beyond = |e: &&Element| {
        let b = e.bounds;
        b.w() > 0 && b.h() > 0 && b.x1 < screen.0 && b.x2 > 0 && (b.y1 >= screen.1 || b.y2 <= 0)
    };
    // (`find` looks at what is on screen: shown to it one by one, as if each were.)
    let on_screen = |e: &Element| {
        let h = e.bounds.h().min(screen.1 - 2);
        Element { bounds: Rect { y1: 1, y2: 1 + h, ..e.bounds }, ..e.clone() }
    };
    let found: Vec<&Element> = els.iter().filter(beyond).filter(|e| find(&[on_screen(e)], sel, screen).is_some()).collect();
    // An exact match over one that merely contains the text.
    found.iter().copied().find(|e| exact(e, sel)).or_else(|| found.first().copied())
}

/// An element matching `sel` anywhere on a web page: also further down or up, in a list or carousel that scrolls, or
/// with something over it. One that only has to be scrolled to comes before one that is covered.
pub fn find_anywhere<'a>(els: &'a [Element], sel: &Selector) -> Option<&'a Element> {
    // (All of them are shown to `find_all`, for the sake of "below" and the like, moved to where all are in view.)
    let covered = |e: &Element| e.bounds.x2 < crate::device::web::COVERED;
    for aside in [false, true] {
        let some: Vec<usize> = (0..els.len()).filter(|i| covered(&els[*i]) == aside).collect();
        let back = if aside { 100_000 } else { 0 };
        let far = some.iter().map(|i| &els[*i].bounds);
        let (left, top) = far.fold((0, 0), |(l, t), b| (l.min(b.x1 + back), t.min(b.y1)));
        let shifted: Vec<Element> = some
            .iter()
            .map(|i| {
                let (mut e, dx) = (els[*i].clone(), back - left);
                let b = e.bounds;
                e.bounds = Rect { x1: b.x1 + dx, y1: b.y1 - top, x2: b.x2 + dx, y2: b.y2 - top };
                e
            })
            .collect();
        let hits = find_all(&shifted, sel, (i32::MAX, i32::MAX));
        let place = |h: &Element| shifted.iter().position(|e| std::ptr::eq(e, h)).map(|i| &els[some[i]]);
        let best = hits.iter().copied().find(|h| exact(h, sel)).or_else(|| hits.first().copied()).and_then(place);
        if best.is_some() {
            return best;
        }
    }
    None
}

/// The field that a caption on a web page is for, when nothing on the page says so: the nearest one below or right of it.
pub fn field_of<'a>(els: &'a [Element], caption: &Element, screen: (i32, i32)) -> Option<&'a Element> {
    let c = caption.bounds;
    let near = |e: &&Element| {
        let b = e.bounds;
        let under = b.y1 >= c.y1 && b.y1 - c.y2 < 40 && b.x1 < c.x2 && c.x1 < b.x2;
        let beside = b.x1 >= c.x2 - 2 && b.x1 - c.x2 < 200 && b.y1 < c.y2 && c.y1 < b.y2;
        under || beside
    };
    let gap = |e: &&Element| (e.bounds.y1 - c.y1).abs() + (e.bounds.x1 - c.x1).abs();
    els.iter().filter(|e| e.editable && visible(e, screen)).filter(near).min_by_key(gap)
}

/// Elements worth showing to a human / LLM: labelled or interactive, visible.
pub fn interesting(els: &[Element], screen: (i32, i32)) -> Vec<&Element> {
    let mut seen = std::collections::HashSet::new();
    els.iter()
        .filter(|e| visible(e, screen))
        .filter(|e| e.clickable || e.editable || !e.text.trim().is_empty() || !e.desc.trim().is_empty())
        .filter(|e| e.class != "Application")
        .filter(|e| seen.insert((e.label(), e.bounds)))
        .collect()
}

/// Compact numbered listing used by MCP and the AI agent.
pub fn listing(els: &[&Element]) -> String {
    let mut s = String::new();
    for (i, e) in els.iter().enumerate() {
        let mut flags = vec![];
        if e.clickable {
            flags.push("tap")
        }
        if e.editable {
            flags.push("input")
        }
        if e.scrollable {
            flags.push("scroll")
        }
        if !e.enabled {
            flags.push("disabled")
        }
        if e.focused {
            flags.push("focused")
        }
        let (cx, cy) = e.touch_point();
        let mut line = format!("[{i}] {} \"{}\"", e.short_class(), crate::util::short(&e.label(), 80));
        if !e.id.is_empty() {
            line.push_str(&format!(" id={}", e.short_id()));
        }
        if !e.desc.is_empty() && e.desc != e.label() {
            line.push_str(&format!(" desc=\"{}\"", crate::util::truncate(&e.desc, 60)));
        }
        line.push_str(&format!(" @({cx},{cy})"));
        if !flags.is_empty() {
            line.push_str(&format!(" [{}]", flags.join(",")));
        }
        s.push_str(&line);
        s.push('\n');
    }
    s
}

/// Structural fingerprint of a screen: stable across text that changes
/// (timestamps, counters) but different for different screens.
pub fn signature(els: &[Element]) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for e in els {
        e.class.hash(&mut h);
        e.id.hash(&mut h);
        if e.clickable && e.id.is_empty() {
            // Unlabelled-by-id buttons are identified by their text.
            e.text.chars().filter(|c| c.is_alphabetic()).collect::<String>().hash(&mut h);
        }
        // ("Cart, 2 items" is the same button as before.)
        e.desc.chars().filter(|c| !c.is_ascii_digit()).collect::<String>().hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// Short name for a screen (first prominent text), used in reports.
pub fn screen_name(els: &[Element]) -> String {
    let short = |e: &&Element| !e.text.trim().is_empty() && e.text.len() < 40 && !e.editable && e.bounds.y1 >= 0 && e.bounds.x2 > 0;
    // A web page has the site's name and menu at the top of every page: its heading says which one it is.
    if let Some(h) = els.iter().filter(|e| e.class == "web.Heading").filter(short).max_by_key(|e| (e.bounds.h(), -e.bounds.y1)) {
        return h.text.trim().to_string();
    }
    els.iter()
        .filter(short)
        .min_by_key(|e| (e.bounds.y1 / 40, -(e.bounds.h())))
        .map(|e| e.text.trim().to_string())
        .unwrap_or_else(|| "Screen".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Rect;

    #[test]
    fn a_step_reads_without_the_selectors_syntax() {
        let cases = [
            ("Tap class=Switch [1]", "Tap the 2nd Switch"),
            ("Tap class=Button", "Tap a Button"),
            ("Scroll to text=\"Home\"", "Scroll to \"Home\""),
            ("Verify text=\"Order placed\" is visible", "Verify \"Order placed\" is visible"),
            ("Tap contains=\"Cart\"", "Tap the one with \"Cart\""),
            ("Tap desc=\"Close\" [0]", "Tap \"Close\" (1st found)"),
            ("Tap text=\"Item\" [11]", "Tap \"Item\" (12th found)"),
            ("Tap \"Add\"", "Tap \"Add\""),
            ("Wait 3000 ms", "Wait 3000 ms"),
        ];
        for (step, plain) in cases {
            assert_eq!(plain_step(step), plain, "{step}");
        }
    }

    fn el(text: &str, id: &str, clickable: bool) -> Element {
        Element {
            text: text.into(),
            id: id.into(),
            class: "android.widget.Button".into(),
            bounds: Rect { x1: 0, y1: 0, x2: 100, y2: 50 },
            clickable,
            enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn tells_exact_from_partial_matches() {
        let els = vec![el("Payment from Sam", "", true)];
        let s = (1080, 2400);
        let pay = Selector::any("PAY");
        let e = find(&els, &pay, s).unwrap();
        assert!(!exact(e, &pay));
        assert!(exact(e, &Selector::any("payment from sam")));
        assert!(exact(e, &Selector { contains: Some("Pay".into()), ..Default::default() }));
        let mut moved = els.clone();
        moved[0].bounds.y1 += 10;
        assert_eq!(fingerprint(&els), fingerprint(&els.clone()));
        assert_ne!(fingerprint(&els), fingerprint(&moved));
    }

    #[test]
    fn wrapped_labels_match_their_one_line_text() {
        let els = vec![el("Sign\nup", "", true), el("Add to\n cart", "", true)];
        let s = (1080, 2400);
        assert_eq!(find(&els, &Selector::any("Add to cart"), s).unwrap().text, "Add to\n cart");
        let exact = Selector { text: Some("add to CART".into()), ..Default::default() };
        assert!(find(&els, &exact, s).is_some());
        let part = Selector { contains: Some("to car".into()), ..Default::default() };
        assert!(find(&els, &part, s).is_some());
    }

    #[test]
    fn shorthand_prefers_exact() {
        let els = vec![el("Login with Google", "", true), el("Login", "com.x:id/login", true)];
        let s = (1080, 2400);
        assert_eq!(find(&els, &Selector::any("Login"), s).unwrap().id, "com.x:id/login");
        assert_eq!(find(&els, &Selector::any("login"), s).unwrap().id, "com.x:id/login");
        assert_eq!(find(&els, &Selector::any("Google"), s).unwrap().text, "Login with Google");
        let by_id = Selector { id: Some("login".into()), ..Default::default() };
        assert!(find(&els, &by_id, s).is_some());
    }

    #[test]
    fn patterns_states_and_places() {
        let s = (400, 800);
        let at = |text: &str, x: i32, y: i32| Element { bounds: Rect { x1: x, y1: y, x2: x + 80, y2: y + 40 }, ..el(text, "", true) };
        let mut els =
            vec![at("Order 7", 0, 100), at("Delete", 200, 100), at("Order 8", 0, 200), at("Delete", 200, 200), at("Total (INR)", 0, 300)];
        els[3].enabled = false;
        let sel = |m: &str| Selector { matches: Some(m.into()), ..Default::default() };
        let y = |x: &Selector| find(&els, x, s).map(|e| e.bounds.y1);
        assert_eq!(y(&sel("order 8")), Some(200));
        assert_eq!(y(&sel("Order")), None, "the whole text has to match");
        assert_eq!(y(&sel("Order.*")), Some(100));
        assert_eq!(y(&sel("Total (INR)")), Some(300), "plain text with special characters");
        assert_eq!(y(&Selector { right_of: Some(Box::new(sel("Order 8"))), ..sel("Delete") }), Some(200));
        assert_eq!(y(&Selector { above: Some(Box::new(sel("Order 8"))), ..sel("Delete") }), Some(100));
        assert_eq!(y(&Selector { index: Some(1), ..sel("Delete") }), Some(200));
        assert_eq!(y(&Selector { enabled: Some(false), ..Default::default() }), Some(200));
        let card = Element { bounds: Rect { x1: 0, y1: 190, x2: 400, y2: 250 }, clickable: false, ..el("card", "", false) };
        els.push(card);
        assert_eq!(find(&els, &Selector { child_of: Some(Box::new(sel("card"))), ..sel("Order.*") }, s).unwrap().text, "Order 8");
        assert_eq!(find(&els, &Selector { has: vec![sel("Order 8")], ..Default::default() }, s).unwrap().text, "card");
        let corner = Selector { offset: Some("100%,50%".into()), ..sel("Order 7") };
        assert_eq!(corner.touch_point(&els[0]), (80, 120));
    }

    #[test]
    fn a_row_behind_a_fixed_footer_is_told() {
        let at = |text: &str, x1, y1, x2, y2| Element { bounds: Rect { x1, y1, x2, y2 }, ..el(text, "", true) };
        let screen = (400, 900);
        let els = [at("Orders", 20, 850, 380, 890), at("logo", 100, 840, 160, 865)];
        assert!(under_footer(&els[0], &els, screen));
        // A tab of a tab bar is drawn over the rows, not under them; nor is what a row contains over it.
        assert!(!under_footer(&els[1], &els, screen));
        let els = [at("Orders", 20, 850, 380, 890), at("New", 300, 860, 340, 880)];
        assert!(!under_footer(&els[0], &els, screen));
        // A logo of the footer lies within the card's outline, and is no part of it: other rows come between, or it is a
        // button of iOS, whose parts are not listed.
        let mut els = vec![at("Offers", 16, 840, 380, 895), at("Orders", 20, 700, 380, 760), at("logo", 100, 850, 160, 870)];
        assert!(under_footer(&els[0], &els, screen));
        els.remove(1);
        assert!(!under_footer(&els[0], &els, screen));
        els[0].class = "Button".into();
        assert!(under_footer(&els[0], &els, screen));
        // Its upper edge is on the screen, and where it would be touched is not.
        let els = [at("Offers", 16, 850, 380, 950)];
        assert!(under_footer(&els[0], &els, screen));
    }

    #[test]
    fn a_number_is_not_found_inside_another() {
        assert!(mentions("$100.00", "100") && mentions("Step 2 of 3", "2") && mentions("Total 0", "0"));
        assert!(!mentions("Paid $1.00", "0") && !mentions("$10,000", "10") && !mentions("$1,100", "100") && !mentions("2100", "100"));
        assert!(mentions("Payment", "pay"), "words as before");
    }

    #[test]
    fn a_selector_inside_another_takes_a_plain_text_as_a_step_does() {
        let short: Selector = serde_yaml::from_str("{ text: \"$50\", below: \"Gift card\" }").unwrap();
        let long: Selector = serde_yaml::from_str("{ text: \"$50\", below: { text: \"Gift card\" } }").unwrap();
        assert_eq!(short.below.as_ref().unwrap().any.as_deref(), Some("Gift card"));
        assert_eq!(long.below.as_ref().unwrap().text.as_deref(), Some("Gift card"));
        let s: Selector = serde_yaml::from_str("{ class: Cell, child_of: List, has: Delete, right_of: 7 }").unwrap();
        assert_eq!(s.child_of.unwrap().any.as_deref(), Some("List"));
        assert_eq!(s.has.len(), 1);
        assert_eq!(s.right_of.unwrap().any.as_deref(), Some("7"));
        let list: Selector = serde_yaml::from_str("{ has: [Delete, { text: Edit }] }").unwrap();
        assert_eq!(list.has.len(), 2);
        // What a recording writes reads back the same.
        let again: Selector = serde_yaml::from_value(crate::record::selector_value(&short)).unwrap();
        assert_eq!(again.describe(), short.describe());
    }

    #[test]
    fn beside_is_in_the_same_row() {
        let at = |text: &str, x1, y1, x2, y2| Element { bounds: Rect { x1, y1, x2, y2 }, ..el(text, "", true) };
        // The middle of the wide row further up is nearer to the text's than the check box is.
        let mut els = vec![at("History", 20, 400, 380, 450), at("", 14, 560, 38, 584), at("Remind me when it runs low", 50, 555, 390, 589)];
        let sel: Selector = serde_yaml::from_str("{ class: Button, left_of: { contains: Remind me } }").unwrap();
        let screen = (400, 800);
        assert_eq!(find(&els, &sel, screen).unwrap().bounds.x1, 14);
        // As Maestro does it: the nearest middle.
        assert_eq!(find(&els, &Selector { by_distance: true, ..sel.clone() }, screen).unwrap().text, "History");
        // The check box is gone: nothing is beside the text, rather than another button.
        els.remove(1);
        assert!(find(&els, &sel, screen).is_none());
        // Below: the same column first, else the nearest.
        let els = [at("Total", 20, 100, 120, 130), at("Help", 300, 140, 380, 170), at("Pay", 20, 200, 120, 240)];
        let below: Selector = serde_yaml::from_str("{ class: Button, below: { text: Total } }").unwrap();
        assert_eq!(find(&els, &below, screen).unwrap().text, "Pay");
        assert_eq!(find(&els[..2], &below, screen).unwrap().text, "Help");
    }

    #[test]
    fn finds_rows_beyond_the_screen() {
        let s = (400, 800);
        let row = |t: &str, y: i32| Element { bounds: Rect { x1: 0, y1: y, x2: 400, y2: y + 40 }, ..el(t, "", true) };
        let els = vec![row("Terms of use", -300), row("Home", 10), row("Terms", 1500), row("Hidden", 900)];
        assert_eq!(find_beyond(&els, &Selector::any("Terms"), s).unwrap().bounds.y1, 1500, "an exact match over one that contains it");
        assert!(find_beyond(&els, &Selector::any("Home"), s).is_none());
    }

    #[test]
    fn points() {
        let s = Selector { point: Some("50%,25%".into()), ..Default::default() };
        assert_eq!(s.resolve_point((1000, 2000)), Some((500, 500)));
    }

    #[test]
    fn a_value_a_neighbour_and_an_order_choose_the_element() {
        let at = |text: &str, x: i32, y: i32, clickable: bool| Element {
            bounds: Rect { x1: x, y1: y, x2: x + 80, y2: y + 30 },
            ..el(text, "", clickable)
        };
        let screen = (400, 800);
        let els = [
            at("Lamp", 10, 100, true),
            at("Add", 200, 100, true),
            at("Mug", 10, 200, true),
            at("Add", 200, 200, true),
            at("Total $24.00", 10, 400, false),
        ];
        let find = |s: Selector| find(&els, &s, screen).map(|e| (e.text.clone(), e.bounds.y1));
        assert_eq!(find(Selector { index: Some(1), ..Selector::any("Add") }), Some(("Add".into(), 200)));
        let mug = Some(Box::new(Selector::any("Mug")));
        assert_eq!(find(Selector { next_to: mug, ..Selector::any("Add") }), Some(("Add".into(), 200)));
        let total = |v: &str| Selector { says: Some(v.into()), ..Selector::any("total") };
        for (value, shown) in [("24", true), ("$24.00", true), ("12", false), ("24.50", false), ("2", false)] {
            assert_eq!(find(total(value)).is_some(), shown, "{value}");
        }
        assert!(other_value(&els, &total("12"), screen).is_some_and(|v| v.contains("$24.00")));
    }
}
