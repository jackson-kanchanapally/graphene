//! The screen map: every screen exploration reached, its elements and the way there from launch. Saved as
//! `.graphene/map.json` (merged run after run) and `.graphene/map.md`, so flows can be written from it and from
//! the app's code without driving the app one step at a time.

use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::device::Element;
use crate::util;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScreenMap {
    pub screens: Vec<MapScreen>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MapScreen {
    pub platform: String,
    /// Structural fingerprint (see `ui::signature`).
    pub signature: String,
    pub name: String,
    /// Steps from launch to this screen, e.g. `tap "Sign in"`, `type into "Email"`.
    pub route: Vec<String>,
    /// False when the screen was first seen some other way (after a relaunch, going back): `route` is then empty.
    #[serde(default = "yes")]
    pub route_known: bool,
    pub elements: Vec<MapElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leads_to: Vec<MapEdge>,
    /// Date last seen.
    pub seen: String,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MapElement {
    /// button | input | text
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MapEdge {
    pub tap: String,
    pub to: String,
}

/// The elements of a screen worth writing steps against.
pub fn elements(els: &[&Element]) -> Vec<MapElement> {
    let mut out: Vec<MapElement> = vec![];
    for e in els {
        let kind = if e.editable {
            "input"
        } else if e.clickable {
            "button"
        } else {
            "text"
        };
        // What a password field holds is never written down.
        let label = if e.password || e.editable && !e.desc.trim().is_empty() { e.desc.trim().to_string() } else { e.label() };
        let el = MapElement { kind: kind.into(), label: util::short(&label, 60), id: e.short_id().to_string() };
        if !out.contains(&el) {
            out.push(el);
        }
        if out.len() >= 40 {
            break;
        }
    }
    out
}

/// Screens that share a name (the same title on a list and its detail screen) get their first text that sets them
/// apart: "Contacts (David Taylor)".
pub fn distinct_names(screens: &mut [MapScreen]) {
    let names: Vec<String> = screens.iter().map(|s| s.name.clone()).collect();
    for i in 0..screens.len() {
        if names.iter().filter(|n| **n == names[i]).count() < 2 {
            continue;
        }
        // Compared by their names before any was changed.
        let others: Vec<&MapScreen> =
            screens.iter().enumerate().filter(|(j, _)| *j != i && names[*j] == names[i]).map(|(_, s)| s).collect();
        let pick = screens[i]
            .elements
            .iter()
            .filter(|e| e.kind != "input" && e.label.trim().chars().count() > 1 && e.label != names[i])
            .find(|e| others.iter().all(|o| !o.elements.iter().any(|x| x.label == e.label)))
            .map(|e| util::short(&e.label, 30));
        if let Some(p) = pick {
            screens[i].name = format!("{} ({p})", names[i]);
        }
    }
}

/// Where the map lives: next to the flows folder (`.graphene/`).
pub fn dir(cfg: &crate::config::Config) -> PathBuf {
    let flows = cfg.resolve(&cfg.flows.dir);
    flows.parent().map(Path::to_path_buf).unwrap_or(flows)
}

pub fn load(dir: &Path) -> ScreenMap {
    std::fs::read_to_string(dir.join("map.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Merge newly seen screens into the saved map (a screen seen again keeps the shorter route) and write
/// `map.json` and `map.md`. Returns the path of `map.md`.
pub fn save(dir: &Path, project: &str, fresh: Vec<MapScreen>) -> std::io::Result<PathBuf> {
    let mut map = load(dir);
    for mut s in fresh {
        match map.screens.iter_mut().find(|o| o.platform == s.platform && o.signature == s.signature) {
            Some(old) => {
                // A known route beats an unknown one, then the shorter one wins.
                if old.route_known && (!s.route_known || old.route.len() < s.route.len()) {
                    s.route = old.route.clone();
                    s.route_known = true;
                }
                for e in &old.leads_to {
                    if !s.leads_to.contains(e) {
                        s.leads_to.push(e.clone());
                    }
                }
                *old = s;
            }
            None => map.screens.push(s),
        }
    }
    map.screens.sort_by(|a, b| (&a.platform, a.route.len(), &a.name).cmp(&(&b.platform, b.route.len(), &b.name)));
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("map.json"), serde_json::to_vec_pretty(&map).unwrap_or_default())?;
    let md = dir.join("map.md");
    std::fs::write(&md, render(&map, project))?;
    Ok(md)
}

pub fn render(map: &ScreenMap, project: &str) -> String {
    let mut s = format!(
        "# Screen map: {project}\n\nWritten by `graphene explore`. Each screen, the way to it from launch, and its elements. Write flow steps\nagainst an element's label (`tap: \"Cart\"`) or id (`tap: {{ id: cart_button }}`). Explore again to update it.\n"
    );
    let mut platform = "";
    for sc in &map.screens {
        if sc.platform != platform {
            platform = &sc.platform;
            let _ = write!(s, "\n## {platform}\n");
        }
        let _ = writeln!(s, "\n### {}\n", sc.name);
        let _ = writeln!(
            s,
            "Reach: {}",
            if !sc.route_known {
                "not recorded (see the screens that lead here)".to_string()
            } else if sc.route.is_empty() {
                "launch".to_string()
            } else {
                format!("launch → {}", sc.route.join(" → "))
            }
        );
        for e in &sc.elements {
            let _ = writeln!(s, "- {} \"{}\"{}", e.kind, e.label, if e.id.is_empty() { String::new() } else { format!(" (id: {})", e.id) });
        }
        if !sc.leads_to.is_empty() {
            let _ = writeln!(
                s,
                "\nLeads to: {}",
                sc.leads_to.iter().map(|e| format!("\"{}\" → {}", e.tap, e.to)).collect::<Vec<_>>().join(" · ")
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(sig: &str, name: &str, route: &[&str]) -> MapScreen {
        MapScreen {
            platform: "android".into(),
            signature: sig.into(),
            name: name.into(),
            route: route.iter().map(|r| r.to_string()).collect(),
            route_known: true,
            elements: vec![MapElement { kind: "button".into(), label: "Cart".into(), id: "cart_button".into() }],
            leads_to: vec![],
            seen: "2026-12-09".into(),
        }
    }

    #[test]
    fn merges_and_keeps_the_shorter_route() {
        let dir = std::env::temp_dir().join(format!("graphene-map-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save(&dir, "Shop", vec![screen("a", "Home", &[]), screen("b", "Cart", &["tap \"Cart\""])]).unwrap();
        let md = save(
            &dir,
            "Shop",
            vec![screen("b", "Cart", &["tap \"Menu\"", "tap \"Cart\""]), screen("c", "Checkout", &["tap \"Cart\"", "tap \"Pay\""])],
        )
        .unwrap();
        let map = load(&dir);
        let text = std::fs::read_to_string(md).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(map.screens.len(), 3);
        assert_eq!(map.screens.iter().find(|s| s.signature == "b").unwrap().route, ["tap \"Cart\""]);
        assert!(text.contains("### Checkout\n\nReach: launch → tap \"Cart\" → tap \"Pay\""), "{text}");
        assert!(text.contains("- button \"Cart\" (id: cart_button)"));
    }

    #[test]
    fn tells_screens_with_the_same_title_apart() {
        let el = |k: &str, l: &str| MapElement { kind: k.into(), label: l.into(), id: String::new() };
        let mut list = screen("a", "Contacts", &[]);
        list.elements = vec![el("button", "Back"), el("text", "Kate Bell"), el("text", "David Taylor")];
        let mut card = screen("b", "Contacts", &["tap \"David Taylor\""]);
        card.elements = vec![el("button", "Back"), el("text", "David Taylor"), el("button", "Call")];
        let mut other = screen("c", "Settings", &[]);
        other.elements = vec![el("text", "Kate Bell")];
        let mut all = vec![list, card, other];
        distinct_names(&mut all);
        assert_eq!(all[0].name, "Contacts (Kate Bell)");
        assert_eq!(all[1].name, "Contacts (Call)");
        assert_eq!(all[2].name, "Settings");
    }

    #[test]
    fn never_writes_down_password_values() {
        let pw = Element { text: "hunter2".into(), password: true, editable: true, desc: "Password".into(), ..Default::default() };
        let pw_unlabelled = Element { text: "hunter2".into(), password: true, editable: true, ..Default::default() };
        let got = elements(&[&pw, &pw_unlabelled]);
        assert!(got.iter().all(|e| !e.label.contains("hunter2")), "{got:?}");
        assert_eq!(got[0].label, "Password");
    }
}
