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
    /// What a plain text means: the text, description or id is this, or else contains it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub any: Option<String>,
}

/// What a selector in a flow can say.
const KEYS: &[&str] = &[
    "any",
    "text",
    "id",
    "desc",
    "class",
    "contains",
    "index",
    "point",
    "element",
    "matches",
    "id_matches",
    "enabled",
    "checked",
    "selected",
    "focused",
    "above",
    "below",
    "left_of",
    "right_of",
    "next_to",
    "says",
    "child_of",
    "has",
    "size",
    "traits",
    "offset",
];

/// Refuse a key that means nothing: a misspelled one, ignored, leaves a step that takes any element at all, and a check
/// that always passes. `known`: what can be said there.
pub fn only_keys(v: &serde_yaml::Value, known: &[&str]) -> anyhow::Result<()> {
    let keys = v.as_mapping().into_iter().flat_map(|m| m.keys());
    for k in keys {
        let k = k.as_str().map_or_else(|| format!("{k:?}"), str::to_string);
        if known.contains(&k.as_str()) {
            continue;
        }
        let alike = |n: &&str| crate::record::edit_ratio(&k, n);
        let near = known.iter().max_by(|a, b| alike(a).total_cmp(&alike(b))).filter(|n| alike(n) >= 0.6);
        let near = near.map_or_else(String::new, |n| format!(", did you mean `{n}`?"));
        anyhow::bail!("unknown key `{k}`{near} (known here: {})", known.join(", "));
    }
    Ok(())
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
            serde_yaml::Value::Mapping(_) => {
                only_keys(v, KEYS)?;
                let mut v = v.clone();
                // (An amount is one without quotes too: `says: 24.50`.)
                if let Some(says) = v.get_mut("says").filter(|s| s.is_number()) {
                    *says = serde_yaml::to_string(says)?.trim().into();
                }
                let sel: Selector = serde_yaml::from_value(v)?;
                if sel.offset.is_none() && sel.describe().is_empty() {
                    anyhow::bail!("say which element: a text, or `{{ id: … }}`");
                }
                Ok(sel)
            }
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

    /// The same element, on or off, enabled or not as `other` says.
    pub fn in_state_of(self, other: &Selector) -> Selector {
        Selector { enabled: other.enabled, checked: other.checked, selected: other.selected, focused: other.focused, ..self }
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
    // (An iPhone makes "it’s" of a typed "it's", as many apps do in their own texts: nobody means one and not the other.)
    let quote = |c: char| match c {
        '‘' | '’' => '\'',
        '“' | '”' => '"',
        c => c,
    };
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().chars().map(quote).collect()
}

fn eq_ci(a: &str, b: &str) -> bool {
    fold_ws(a) == fold_ws(b)
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    let needle = fold_ws(needle);
    !needle.is_empty() && fold_ws(hay).contains(&needle)
}

/// Like `contains_ci`, but what begins or ends with a number or a word has it whole: "2 items" is not in "12 items", "$15"
/// not in "$15.50", "Paid" not in "Unpaid". The end of a word may be missing ("Pay" is in "Payment"), unless only a
/// letter or two of it is there ("No" is not in "Notes").
fn mentions(hay: &str, needle: &str) -> bool {
    // (Labels side by side can be one text without a space: "Sign inWelcome back" has "Welcome back" as words of its own.)
    let mut apart = String::new();
    for c in hay.chars() {
        if c.is_uppercase() && apart.chars().next_back().is_some_and(char::is_lowercase) {
            apart.push(' ');
        }
        apart.push(c);
    }
    let needle = fold_ws(needle);
    let has = |hay: String| {
        let there = |i: usize| begins_there(&hay[..i], &needle) && ends_there(&needle, &hay[i + needle.len()..]);
        hay.match_indices(&needle).any(|(i, _)| there(i))
    };
    !needle.is_empty() && (has(fold_ws(hay)) || has(fold_ws(&apart)))
}

fn is_digit(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_digit())
}

/// (Only letters that can be small or capital: Chinese, Thai or Arabic has no spaces, or joins short words to the next.)
fn is_letter(c: Option<char>) -> bool {
    c.is_some_and(char::is_lowercase)
}

/// Does the number or word that `needle` begins with begin there, and not in what is before it?
fn begins_there(before: &str, needle: &str) -> bool {
    let mut b = before.chars().rev();
    let (last, first) = (b.next(), needle.chars().next());
    if is_digit(first) {
        return !(is_digit(last) || matches!(last, Some('.' | ',')) && is_digit(b.next()));
    }
    !(is_letter(first) && is_letter(last))
}

/// Does the number that `needle` ends with end there, and does its last word when that is short?
fn ends_there(needle: &str, after: &str) -> bool {
    let mut a = after.chars();
    let next = a.next();
    // (YAML makes 15.5 of an amount written as 15.50 without quotes.)
    if next == Some('0') && !is_digit(a.clone().next()) && needle.parse::<f64>().is_ok() && needle.rfind('.') == Some(needle.len() - 2) {
        return true;
    }
    if is_digit(needle.chars().last()) {
        let digits: String = a.clone().take_while(char::is_ascii_digit).collect();
        // ("$15" is what "$15.00" says, and "30.12" is the beginning of the date 30.12.2026.)
        let cents = || {
            let whole = needle.rsplit(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ',')).next().unwrap_or_default();
            let more = a.clone().skip(digits.len()).collect::<String>();
            !whole.contains('.') && !(more.starts_with('.') && is_digit(more.chars().nth(1))) && digits.contains(|c| c != '0')
        };
        return !(is_digit(next) || next == Some(',') && !digits.is_empty() || next == Some('.') && !digits.is_empty() && cents());
    }
    let word = needle.chars().rev().take_while(|c| c.is_lowercase()).count();
    !(matches!(word, 1 | 2) && is_letter(next))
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
        Some(n) => after_name(t, n).map(|t| t.trim_start_matches(['-', '−']).to_string()),
        None => Some(fold_ws(t)),
    };
    let trimmed = |t: String| {
        // ("Total - $24" and "Total-$24" say $24, and "Balance -$20" says -$20.)
        let sign = |t: &str| t.starts_with(['-', '−']) && t.chars().nth(1).is_some_and(|c| !c.is_whitespace());
        let mut t = t.as_str();
        while let Some(c) = t.chars().next().filter(|c| c.is_whitespace() || ":-−–—=(".contains(*c) && !sign(t)) {
            t = &t[c.len_utf8()..];
        }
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
    let all = find_all(els, &named, screen);
    let e = *all.iter().find(|e| sel.checked.is_some() && e.checked.is_some()).or(all.first())?;
    [
        (sel.enabled, e.enabled, "enabled", "disabled"),
        (sel.checked.filter(|_| e.checked.is_some()), e.checked.unwrap_or(false), "checked", "not checked"),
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
        // (A label says nothing of being on or off. To Maestro everything that is not on is off.)
        && sel.checked.is_none_or(|w| if sel.by_distance { e.checked.unwrap_or(false) == w } else { e.checked == Some(w) })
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

/// The same for a quarter: a button in the middle of a card is a little lower than the name on the card's first line.
fn nearly_in_line(a: (i32, i32), b: (i32, i32)) -> bool {
    (a.1.min(b.1) - a.0.max(b.0)) * 4 >= (a.1 - a.0).min(b.1 - b.0).max(1)
}

/// Where `e` is in the list it was taken from.
fn index_in(e: &Element, els: &[Element]) -> Option<usize> {
    els.iter().position(|x| std::ptr::eq(x, e))
}

/// How deep in the tree the innermost thing is that holds both elements (0: nothing says that they belong together).
fn shared(els: &[Element], a: usize, b: usize) -> usize {
    els.get(a.min(b) + 1..=a.max(b)).into_iter().flatten().map(|e| e.joins).min().unwrap_or(usize::MAX)
}

/// The elements that share more with the one at `i` than `depth`: the card or row of a list that it is in.
fn part_of(els: &[Element], i: usize, depth: usize) -> std::ops::RangeInclusive<usize> {
    let first = (0..i).rev().take_while(|k| els[k + 1].joins > depth).last().unwrap_or(i);
    let last = (i + 1..els.len()).take_while(|k| els[*k].joins > depth).last().unwrap_or(i);
    first..=last
}

/// Does the element at `e` belong to another item of the list that the one at `anchor` is in: another card, made like its
/// card, with a name in the same place? (Not the button beside a value under its caption: those two rows are made
/// differently.) `several`: is there such an element in more than one of them?
fn anothers(els: &[Element], anchor: usize, e: usize, several: bool) -> bool {
    let depth = shared(els, anchor, e);
    let mine = part_of(els, anchor, depth);
    let theirs = part_of(els, e, depth);
    if depth == 0 || mine.contains(&e) {
        return false;
    }
    let peer = theirs.start() + (anchor - mine.start());
    let named = theirs.contains(&peer) && peer != e && els[peer].class == els[anchor].class && els[peer].depth == els[anchor].depth;
    let alike = mine.clone().zip(theirs).all(|(a, b)| els[a].class == els[b].class);
    named && !els[peer].label().is_empty() && alike && (mine.end() > mine.start() || several)
}

/// The same where the tree says nothing (iOS lists everything flat): names and buttons in turn down the screen, a name
/// first, are cards, and a button belongs to the name above it.
fn stacked(cands: &[&Element], anchor: &Element, els: &[Element], screen: (i32, i32)) -> Option<Rect> {
    let a = anchor.bounds;
    let peer = |e: &&Element| {
        let b = e.bounds;
        visible(e, screen)
            && e.class == anchor.class
            && !e.label().is_empty()
            && (b.x1 - a.x1).abs() <= 2
            && (b.h() - a.h()).abs() <= 4
            && !cands.iter().any(|c| std::ptr::eq(*c, *e))
    };
    let mut names: Vec<Rect> = els.iter().filter(peer).map(|e| e.bounds).collect();
    names.sort_by_key(|b| b.y1);
    names.dedup();
    let in_a_row = |c: &&Element| names.iter().any(|n| in_line((c.bounds.y1, c.bounds.y2), (n.y1, n.y2)));
    let between = |from: i32, to: i32| cands.iter().any(|c| c.bounds.center().1 > from && c.bounds.center().1 < to);
    let first = names.first()?.y1;
    if names.len() < 2 || cands.iter().any(in_a_row) || between(i32::MIN, first) || !names.windows(2).all(|w| between(w[0].y2, w[1].y1)) {
        return None;
    }
    let next = names.iter().map(|b| b.y1).find(|y| *y > a.y1).unwrap_or(i32::MAX);
    Some(Rect { x1: i32::MIN, y1: a.y2, x2: i32::MAX, y2: next })
}

/// What is next to the element `other` names, the closest first: what is in the same card or row by the tree, and of those
/// (or where the tree does not say) the nearest. When the closest one is not on the screen, or all that are there belong
/// to other cards, there is nothing: pressing the button of another product is worse than finding none.
fn beside<'a>(out: Vec<&'a Element>, other: &Selector, sel: &Selector, els: &'a [Element], screen: (i32, i32)) -> Vec<&'a Element> {
    let anchors = find_all(els, other, screen);
    // (The name itself, or a card that has both in it, is not beside it.)
    let apart_from_it = |e: &&Element| !anchors.iter().any(|a| a.bounds == e.bounds || e.bounds.contains(&a.bounds));
    let mut out: Vec<&Element> = out.into_iter().filter(apart_from_it).collect();
    let (Some(first), false) = (out.first().copied(), anchors.is_empty()) else { return vec![] };
    let bare = Selector { next_to: None, index: None, says: None, ..sel.clone() };
    let here = out.len();
    // What it could also be, out of view.
    let shown = |e: &Element| Element { bounds: Rect { x1: 0, y1: 0, x2: 1, y2: 1 }, ..e.clone() };
    let away = |e: &&Element| {
        !visible(e, screen)
            && e.bounds.w() > 0
            && e.bounds.h() > 0
            && (e.clickable || e.editable) == (first.clickable || first.editable)
            && exact(e, &bare) == exact(first, &bare)
            && find(&[shown(e)], &bare, screen).is_some()
    };
    out.extend(els.iter().filter(away).filter(apart_from_it));
    // (Something that lies over it puts it far to the left: see `web::COVERED`.)
    let place = |b: &Rect| match b.x2 < crate::device::web::COVERED {
        true => Rect { x1: b.x1 + 100_000, x2: b.x2 + 100_000, ..*b },
        false => *b,
    };
    let at = |e: &Element| index_in(e, els).unwrap_or(0);
    // For each: its nearest name, by the tree and then by distance.
    type Near = (std::cmp::Reverse<usize>, (i64, i64));
    let near = |e: &Element| -> Option<(Near, &Element)> {
        let by = |a: &&'a Element| (std::cmp::Reverse(shared(els, at(a), at(e))), apart(&place(&e.bounds), &a.bounds));
        anchors.iter().map(|a| (by(a), *a)).min_by_key(|(n, _)| *n)
    };
    let mut all: Vec<(Near, &Element, &Element, bool)> =
        out.iter().enumerate().filter_map(|(i, e)| near(e).map(|(n, a)| (n, *e, a, i < here))).collect();
    all.sort_by_key(|(n, ..)| *n);
    let Some(&(closest, _, anchor, _)) = all.first() else { return vec![] };
    if closest.0.0 == 0 {
        let cands: Vec<&Element> = all.iter().map(|(_, e, ..)| *e).collect();
        if let Some(card) = stacked(&cands, anchor, els, screen) {
            all.retain(|(_, e, ..)| (card.y1..card.y2).contains(&e.bounds.center().1));
        }
    } else {
        let level: Vec<&Element> = all.iter().filter(|(n, ..)| n.0 == closest.0).map(|(_, e, ..)| *e).collect();
        if level.iter().all(|e| anothers(els, at(anchor), at(e), level.len() > 1)) {
            return vec![];
        }
    }
    if !all.first().is_some_and(|(.., seen)| *seen) {
        return vec![];
    }
    all.into_iter().filter(|(.., seen)| *seen).map(|(_, e, ..)| e).collect()
}

/// For a step that found nothing, when the reason is not that it is missing.
pub fn why_not(els: &[Element], sel: &Selector, screen: (i32, i32)) -> Option<String> {
    if belongs_elsewhere(els, sel, screen) {
        let name = sel.next_to.as_ref().map(|n| n.describe()).unwrap_or_default();
        return Some(format!(
            "it is there, but beside something else, and not beside {name} (its own may be further down the screen: `scroll_to` it first)"
        ));
    }
    let named = Selector { checked: None, ..sel.clone() };
    let there = find_all(els, &named, screen);
    let stateless = sel.checked.is_some() && !there.is_empty() && there.iter().all(|e| e.checked.is_none());
    stateless.then(|| {
        "it is there, but nothing says whether it is on or off: the check names a text that is no switch or check box, or the \
         app does not tell (accessibility) its state"
            .into()
    })
}

/// Is there what the selector names, and the element it should be next to, but it belongs to something else?
pub fn belongs_elsewhere(els: &[Element], sel: &Selector, screen: (i32, i32)) -> bool {
    let without = Selector { next_to: None, ..sel.clone() };
    sel.next_to.as_ref().is_some_and(|o| find(els, o, screen).is_some())
        && find(els, &without, screen).is_some()
        && find(els, sel, screen).is_none()
}

/// A text read from the screenshot at `hit`: does the tree know what the selector names in that very place, and has it
/// turned it down (something lies over it, or it is another card's)? Then the picture has nothing to add.
pub fn turned_down(els: &[Element], sel: &Selector, hit: &Rect, screen: (i32, i32)) -> bool {
    let bare = Selector { index: None, says: None, ..sel.clone().placed_as(&Selector::default()) };
    let there = |b: &Rect| {
        let left = if b.x2 < crate::device::web::COVERED { 100_000 } else { 0 };
        b.x1 + left < hit.x2 && hit.x1 < b.x2 + left && b.y1 < hit.y2 && hit.y1 < b.y2
    };
    let shown = |e: &Element| Element { bounds: Rect { x1: 0, y1: 0, x2: 1, y2: 1 }, ..e.clone() };
    els.iter().any(|e| there(&e.bounds) && find(&[shown(e)], &bare, screen).is_some())
}

/// Keep what is above, below or beside the elements the selector names, the nearest first. Beside is in the same
/// row: the check box left of a text, not a wide button further up whose middle happens to be nearer. Above and below
/// prefer the same column.
fn by_place<'a>(out: Vec<&'a Element>, sel: &Selector, els: &'a [Element], screen: (i32, i32)) -> Vec<&'a Element> {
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
        out = beside(out.into_iter().map(|(_, _, e)| e).collect(), other, sel, els, screen)
            .into_iter()
            .enumerate()
            .map(|(i, e)| (false, i as i64, e))
            .collect();
    }
    for (i, other, beside) in sides.iter().enumerate().filter_map(|(i, (o, f))| o.as_ref().map(|o| (i, o, f))) {
        placed = true;
        let sideways = i >= 2;
        let anchors = find_all(els, other, screen);
        // (What is only nearly in the row counts when nothing is in it.)
        let in_row = |e: &Rect, a: &Rect| in_line((e.y1, e.y2), (a.y1, a.y2));
        let empty_row =
            sideways && !out.iter().any(|(.., e)| anchors.iter().any(|a| beside(&e.bounds, &a.bounds) && in_row(&e.bounds, &a.bounds)));
        let lined = |e: &Rect, a: &Rect| match sideways {
            _ if sel.by_distance => true,
            true => in_row(e, a) || empty_row && nearly_in_line((e.y1, e.y2), (a.y1, a.y2)),
            false => in_line((e.x1, e.x2), (a.x1, a.x2)),
        };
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
            // (A switch or check box is known by its label.)
            .filter(|e| {
                sel.text.as_ref().is_none_or(|t| eq_ci(&e.text, t) || sel.checked.is_some() && e.checked.is_some() && eq_ci(&e.desc, t))
            })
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
    // (What is next to or below something is only found among the others: all of them, moved to where they are in view.)
    if sel.has_place() {
        let top = els.iter().map(|e| e.bounds.y1).min().unwrap_or(0).min(0);
        let down = |e: &Element| Element { bounds: Rect { y1: e.bounds.y1 - top, y2: e.bounds.y2 - top, ..e.bounds }, ..e.clone() };
        let all: Vec<Element> = els.iter().map(down).collect();
        let hit = find(&all, sel, (screen.0, i32::MAX))?;
        return index_in(hit, &all).map(|i| &els[i]).filter(beyond);
    }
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
        let mut from = 0;
        let shifted: Vec<Element> = some
            .iter()
            .map(|i| {
                let (mut e, dx) = (els[*i].clone(), back - left);
                // (What was left out in between may have joined them less closely.)
                e.joins = els[from..=*i].iter().map(|e| e.joins).min().unwrap_or(0);
                from = i + 1;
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

    /// The name is on the first of two lines, and the button in the middle of the card.
    #[test]
    fn a_button_in_the_middle_of_a_card_is_right_of_its_name() {
        let s = (420, 912);
        let at = |text: &str, x1, y1, x2, y2, tap| Element { bounds: Rect { x1, y1, x2, y2 }, ..el(text, "", tap) };
        let card = |name: &str, button: &str, y: i32| {
            vec![
                at(name, 88, y, 138, y + 17, false),
                at(button, 284, y + 9, 384, y + 28, true),
                at("2 items", 88, y + 19, 159, y + 36, false),
            ]
        };
        let els = [card("Order 7", "Track", 189), card("Order 8", "Track", 279), card("Order 9", "Pay", 369)].concat();
        let y = |button: &str, side: &str, name: &str| {
            let sel: Selector = serde_yaml::from_str(&format!("{{ text: {button}, {side}: {name} }}")).unwrap();
            find(&els, &sel, s).map(|e| e.bounds.y1)
        };
        assert_eq!(y("Track", "right_of", "Order 7"), Some(198));
        assert_eq!(y("Track", "right_of", "Order 8"), Some(288));
        assert_eq!(y("Track", "right_of", "Order 9"), None, "that card has another button");
        assert_eq!(y("Order 8", "left_of", "Track"), Some(279));
        assert_eq!(y("Track", "next_to", "Order 8"), Some(288));
        // What is in the row itself goes before what is only nearly in it.
        let mut with = els.clone();
        with.push(at("Track", 200, 279, 260, 296, true));
        let sel: Selector = serde_yaml::from_str("{ text: Track, right_of: Order 8 }").unwrap();
        assert_eq!(find_all(&with, &sel, s).iter().map(|e| e.bounds.y1).collect::<Vec<_>>(), [279]);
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
        let there = [
            ("12 items", "12 items"),
            ("You have 12 items", "12 item"),
            ("Total $15.00", "Total $15"),
            ("Total $15.00", "$15.00"),
            ("On 30.12.2026", "30.12"),
            ("At 12:30.", "12:30"),
            ("Order 12, paid", "Order 12"),
            ("Version 2.1.4", "Version 2.1"),
            ("2 × Mug", "2 ×"),
            ("Total $15.50", "15.5"),
            ("ご注文は2件です", "注文は2件"),
            ("आपके 2 ऑर्डर", "2 ऑर्डर"),
            ("Login with Google", "google"),
            ("Password Sign inWelcome back", "Welcome back"),
            ("Paid with PayPal", "PayPal"),
        ];
        for (text, part) in there {
            assert!(mentions(text, part), "{part} is in {text}");
        }
        let not_there = [
            ("12 items", "2 items"),
            ("Total $15.50", "Total $15"),
            ("Total $15.00", "Total $1"),
            ("Order 12", "Order 1"),
            ("$1,500", "$1"),
            ("$15.005", "$15.00"),
            ("At 12:30", "2:30"),
            ("Unpaid", "Paid"),
            ("Disconnected", "connected"),
            ("Inactive", "active"),
            ("Version 2.10", "Version 2.1"),
            ("15.51", "15.5"),
            ("Notes", "No"),
            ("Tea", "Te"),
            ("Once more", "On"),
        ];
        for (text, part) in not_there {
            assert!(!mentions(text, part), "{part} is not in {text}");
        }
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
        // A minus is a sign, and a dash is not.
        let says = |text: &str, v: &str| super::find(&[at(text, 10, 400, false)], &total(v), screen).is_some();
        for (text, value) in [
            ("Total -$20.00", "-20"),
            ("Total: −$20.00", "-$20.00"),
            ("Total - $20.00", "$20.00"),
            ("Total-$20.00", "$20.00"),
            ("Total – $20", "20"),
        ] {
            assert!(says(text, value), "{text:?} says {value}");
            let other = value.strip_prefix('-').map_or_else(|| format!("-{value}"), str::to_string);
            assert!(!says(text, &other), "{text:?} does not say {other}");
        }
        let beside = [at("Total", 10, 400, false), at("-$20.00", 200, 400, false)];
        assert!(super::find(&beside, &total("-20"), screen).is_some() && super::find(&beside, &total("20"), screen).is_none());
    }

    #[test]
    fn next_to_stays_in_the_same_card() {
        let at = |text: &str, class: &str, y1: i32, h: i32, depth: usize, joins: usize| Element {
            class: class.into(),
            bounds: Rect { x1: 20, y1, x2: 200, y2: y1 + h },
            depth,
            joins,
            ..el(text, "", class == "Button")
        };
        // Cards below one another: a name, a price, a button. `button` says how far down in its card the button is.
        let cards = |names: &[&str], button: i32, tree: bool| -> Vec<Element> {
            let d = |n: usize| if tree { n } else { 0 };
            let card = |(i, n): (usize, &&str)| {
                let y = 100 + i as i32 * 240;
                [at(n, "Text", y, 30, 3, d(1)), at("$5", "Text", y + 32, 18, 4, d(2)), at("Add", "Button", y + button, 40, 3, d(2))]
            };
            names.iter().enumerate().flat_map(card).collect()
        };
        let add = |to: &str| Selector { next_to: Some(Box::new(Selector::any(to))), ..Selector::any("Add") };
        let y = |els: &[Element], to: &str, h: i32| find(els, &add(to), (400, h)).map(|e| e.bounds.y1);
        for tree in [true, false] {
            // All in view, the button at the far end of its card: nearer to the name of the next one.
            let far = cards(&["Lamp", "Rug", "Mug"], 190, tree);
            assert_eq!(y(&far, "Rug", 2000), Some(530), "tree: {tree}");
            assert_eq!(y(&far, "Mug", 2000), Some(770), "tree: {tree}");
            // The mug's own button is below the edge of the screen: not the rug's instead.
            assert_eq!(y(&far, "Mug", 700), None, "tree: {tree}");
            assert_eq!(find_beyond(&far, &add("Mug"), (400, 700)).map(|e| e.bounds.y1), Some(770), "tree: {tree}");
            assert_eq!(find_anywhere(&far, &add("Mug")).map(|e| e.bounds.y1), Some(770), "tree: {tree}");
            // Nor when it is not even listed (Android lists only what is on the screen).
            let cut = &far[..far.len() - 1];
            assert_eq!(y(cut, "Mug", 2000), None, "tree: {tree}");
            assert!(belongs_elsewhere(cut, &add("Mug"), (400, 2000)));
            assert!(!belongs_elsewhere(cut, &add("Rug"), (400, 2000)));
        }
        // One that is sold out has another button.
        let mut sold = cards(&["Lamp", "Rug", "Mug"], 60, true);
        sold[5].text = "Sold out".into();
        assert_eq!(y(&sold, "Rug", 2000), None);
        assert_eq!(y(&sold, "Mug", 2000), Some(640));
        // A caption with its value and button in the row under it: made differently, so it is its button.
        let form = [at("Email", "Text", 100, 20, 3, 1), at("a@example.com", "Text", 125, 20, 3, 1), at("Change", "Button", 125, 20, 3, 2)];
        let change = Selector { next_to: Some(Box::new(Selector::any("Email"))), ..Selector::any("Change") };
        assert_eq!(find(&form, &change, (400, 800)).map(|e| e.text.as_str()), Some("Change"));
    }

    #[test]
    fn on_or_off_is_said_by_the_control_and_not_by_its_label() {
        let screen = (400, 800);
        let label = Element { class: "Text".into(), ..el("News", "", false) };
        let mut on = Element { class: "CheckBox".into(), desc: "News".into(), checked: Some(true), ..el("", "", true) };
        on.bounds = Rect { x1: 200, y1: 0, x2: 220, y2: 20 };
        let is = |els: &[Element], yaml: &str| find(els, &serde_yaml::from_str(yaml).unwrap(), screen).is_some();
        for ios in [false, true] {
            // (An iOS switch has "1" for its text.)
            let on = Element { text: if ios { "1".into() } else { String::new() }, ..on.clone() };
            let off = Element { checked: Some(false), ..on.clone() };
            for name in ["text: News", "any: News", "contains: New", "desc: News"] {
                assert!(is(&[label.clone(), on.clone()], &format!("{{ {name}, checked: true }}")), "{name}");
                assert!(!is(&[label.clone(), on.clone()], &format!("{{ {name}, checked: false }}")), "{name}");
                assert!(is(&[label.clone(), off.clone()], &format!("{{ {name}, checked: false }}")), "{name}");
                assert!(!is(&[label.clone(), off.clone()], &format!("{{ {name}, checked: true }}")), "{name}");
            }
        }
        // A text alone is neither, except to Maestro.
        assert!(!is(std::slice::from_ref(&label), "{ text: News, checked: false }"));
        let theirs = Selector { matches: Some("News".into()), checked: Some(false), by_distance: true, ..Default::default() };
        assert!(find(&[label], &theirs, screen).is_some());
    }
}
