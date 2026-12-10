//! Element selectors, matching and screen fingerprints.

use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

use crate::device::Element;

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
    /// Internal: free-form shorthand.
    #[serde(skip)]
    pub any: Option<String>,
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

    pub fn describe(&self) -> String {
        if let Some(a) = &self.any {
            return format!("\"{a}\"");
        }
        let mut parts = vec![];
        if let Some(v) = &self.text {
            parts.push(format!("text=\"{v}\""))
        }
        if let Some(v) = &self.id {
            parts.push(format!("id={v}"))
        }
        if let Some(v) = &self.desc {
            parts.push(format!("desc=\"{v}\""))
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
        if let Some(v) = self.index {
            parts.push(format!("[{v}]"))
        }
        parts.join(" ")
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

fn visible(e: &Element, screen: (i32, i32)) -> bool {
    e.bounds.w() > 0 && e.bounds.h() > 0 && e.bounds.x2 > 0 && e.bounds.y2 > 0 && e.bounds.x1 < screen.0 && e.bounds.y1 < screen.1
}

/// Find matching elements, best first.
pub fn find_all<'a>(els: &'a [Element], sel: &Selector, screen: (i32, i32)) -> Vec<&'a Element> {
    let vis: Vec<&Element> = els.iter().filter(|e| visible(e, screen)).collect();
    let mut out: Vec<&Element> = if let Some(a) = &sel.any {
        // Exact first, then contains.
        let exact: Vec<&Element> = vis.iter().copied().filter(|e| eq_ci(&e.text, a) || eq_ci(&e.desc, a) || id_matches(&e.id, a)).collect();
        if !exact.is_empty() {
            exact
        } else {
            let by_text: Vec<&Element> = vis.iter().copied().filter(|e| contains_ci(&e.text, a) || contains_ci(&e.desc, a)).collect();
            if !by_text.is_empty() {
                by_text
            } else {
                // Last resort: id contains the words ("Email" → email_input).
                let n = norm(a);
                vis.iter().copied().filter(|e| !e.id.is_empty() && n.len() >= 3 && norm(e.short_id()).contains(&n)).collect()
            }
        }
    } else {
        vis.iter()
            .copied()
            .filter(|e| sel.text.as_ref().is_none_or(|t| eq_ci(&e.text, t)))
            .filter(|e| sel.id.as_ref().is_none_or(|t| id_matches(&e.id, t)))
            .filter(|e| sel.desc.as_ref().is_none_or(|t| eq_ci(&e.desc, t)))
            .filter(|e| sel.class.as_ref().is_none_or(|t| e.class.ends_with(t.as_str())))
            .filter(|e| sel.contains.as_ref().is_none_or(|t| contains_ci(&e.text, t) || contains_ci(&e.desc, t) || contains_ci(&e.id, t)))
            .collect()
    };
    // Prefer clickable, then smaller (more specific) elements; keep document order otherwise.
    out.sort_by_key(|e| (!e.clickable && !e.editable, e.bounds.area() / 1000));
    if let Some(i) = sel.index {
        return out.get(i).map(|e| vec![*e]).unwrap_or_default();
    }
    out
}

/// Whether `e` matches the selector as written, not only by containing its shorthand text.
pub fn exact(e: &Element, sel: &Selector) -> bool {
    sel.any.as_ref().is_none_or(|a| eq_ci(&e.text, a) || eq_ci(&e.desc, a) || id_matches(&e.id, a))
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

pub fn find<'a>(els: &'a [Element], sel: &Selector, screen: (i32, i32)) -> Option<&'a Element> {
    find_all(els, sel, screen).into_iter().next()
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
        let (cx, cy) = e.bounds.center();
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
        e.desc.hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// Short name for a screen (first prominent text), used in reports.
pub fn screen_name(els: &[Element]) -> String {
    els.iter()
        .filter(|e| !e.text.trim().is_empty() && e.text.len() < 40 && !e.editable && e.bounds.y1 >= 0)
        .min_by_key(|e| (e.bounds.y1 / 40, -(e.bounds.h())))
        .map(|e| e.text.trim().to_string())
        .unwrap_or_else(|| "Screen".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Rect;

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
    fn points() {
        let s = Selector { point: Some("50%,25%".into()), ..Default::default() };
        assert_eq!(s.resolve_point((1000, 2000)), Some((500, 500)));
    }
}
