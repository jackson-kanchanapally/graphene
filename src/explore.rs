//! Autonomous exploration (testing without test cases).
//!
//! A bounded, deduplicating crawler: it fingerprints each screen, taps every
//! untried interactive element (focus keywords first, dangerous ones never),
//! fills empty inputs, backtracks with Back and relaunches when it leaves the
//! app. Every action goes through the session, so crashes, UI issues and API
//! failures are found and evidenced along the way.

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::device::{Element, Key, Platform};
use crate::flow::Action;
use crate::map::{self, MapEdge, MapScreen};
use crate::session::Session;
use crate::ui::{self, Selector};

#[derive(Debug, Clone, Serialize)]
pub struct ExploreResult {
    pub actions: usize,
    pub screens: usize,
    pub relaunches: usize,
    pub stopped_because: String,
    /// The screen map updated with what this exploration saw (`.graphene/map.md`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_file: Option<String>,
}

pub struct ExploreOptions {
    pub max_actions: usize,
    pub max_depth: usize,
    pub max_minutes: u64,
    pub focus: Vec<String>,
}

fn key_of(e: &Element) -> String {
    // (What is in a field changes when something is typed into it.)
    format!("{}|{}|{}|{}", e.short_class(), e.id, if e.editable { "" } else { e.text.trim() }, e.desc.trim())
}

/// The same without numbers: "Cart, 2 items" is what "Cart, 1 item" was.
fn kind_of(e: &Element) -> String {
    key_of(e).chars().filter(|c| !c.is_ascii_digit()).collect()
}

/// Explore the app. Exploration is not recorded as a flow: its taps are not a test case.
pub fn explore(s: &mut Session, o: ExploreOptions) -> ExploreResult {
    let was = std::mem::replace(&mut s.record, false);
    let r = explore_inner(s, o);
    s.record = was;
    r
}

fn explore_inner(s: &mut Session, o: ExploreOptions) -> ExploreResult {
    s.set_flow(Some("Exploration".into()), s.feature.clone());
    if !s.quiet {
        crate::term::gap();
        eprintln!(
            "▶ Exploring (max {} actions, depth {}, {} min){}",
            o.max_actions,
            o.max_depth,
            o.max_minutes,
            if o.focus.is_empty() { String::new() } else { format!(", focus: {}", o.focus.join(", ")) }
        );
    }
    let avoid: Vec<String> = s.cfg.explore.avoid.iter().map(|a| a.to_lowercase()).collect();
    let sample = s.cfg.explore.sample_text.clone();
    let focus: Vec<String> = o.focus.iter().map(|f| f.to_lowercase()).collect();
    let deadline = Instant::now() + Duration::from_secs(o.max_minutes * 60);

    let mut tried: HashMap<String, HashSet<String>> = HashMap::new();
    // What was touched on any screen: a menu that is on every page is gone through once, before it is done again.
    let mut touched: HashSet<String> = HashSet::new();
    let mut depth_of: HashMap<String, usize> = HashMap::new();
    let mut actions = 0;
    let mut relaunches = 0;
    let mut depth = 0usize;
    let mut stuck = 0;
    // Untried elements left per screen, and taps known to lead to other screens.
    let mut pending: HashMap<String, usize> = HashMap::new();
    let mut edges: HashMap<String, Vec<(Element, String)>> = HashMap::new();
    // For the screen map: each screen as first seen, the way there from launch, and what was typed on it.
    let mut seen: Vec<MapScreen> = vec![];
    let mut route: HashMap<String, Vec<String>> = HashMap::new();
    let mut typed: HashMap<String, Vec<String>> = HashMap::new();
    let platform = s.meta.platform.clone();
    let today = crate::util::now_rfc3339().chars().take(10).collect::<String>();

    s.perform(&Action::Launch { clear_state: false });
    let reason = loop {
        if crate::util::stopping() {
            break crate::util::STOPPED.to_string();
        }
        if actions >= o.max_actions {
            break "max actions reached".to_string();
        }
        if Instant::now() >= deadline {
            break "time budget reached".to_string();
        }
        let els = match s.hierarchy() {
            Ok(e) => e,
            Err(e) => break format!("cannot read screen: {e}"),
        };
        let screen = s.screen_size().unwrap_or((1080, 2400));
        let app = s.app.clone();
        // Left the app or app died: relaunch.
        let alive = s.device.is_running(&app).unwrap_or(true);
        let fg = s.device.in_foreground(&app).ok().flatten().unwrap_or(true);
        if !alive || !fg {
            relaunches += 1;
            if relaunches > 8 {
                break "app keeps leaving the foreground".into();
            }
            s.perform(&Action::Launch { clear_state: false });
            depth = 0;
            continue;
        }
        let sig = ui::signature(&els);
        if !seen.iter().any(|m| m.signature == sig) {
            seen.push(MapScreen {
                platform: platform.clone(),
                signature: sig.clone(),
                name: ui::screen_name(&els),
                route: route.get(&sig).cloned().unwrap_or_default(),
                // The first screen is the launch screen; later ones are known only when a tap led there.
                route_known: seen.is_empty() || route.contains_key(&sig),
                elements: map::elements(&ui::interesting(&els, screen)),
                leads_to: vec![],
                seen: today.clone(),
            });
        }
        depth = *depth_of.entry(sig.clone()).or_insert(depth);
        let done = tried.entry(sig.clone()).or_default();

        // (A web page says what is on it further down, too.)
        let web = s.device.platform() == Platform::Web;
        let below = els.iter().filter(|e| web && !ui::in_view(e, screen) && e.bounds.x2 > crate::device::web::COVERED);
        let mut candidates: Vec<&Element> = ui::interesting(&els, screen)
            .into_iter()
            .chain(below)
            .filter(|e| (e.clickable || e.editable) && e.enabled && e.short_class() != "PickerField")
            .filter(|e| !done.contains(&key_of(e)))
            .filter(|e| {
                let l = e.label().to_lowercase();
                !avoid.iter().any(|a| l.contains(a.as_str()))
            })
            .collect();
        // Focus keywords first, then inputs, then top-to-bottom.
        candidates.sort_by_key(|e| {
            let l = e.label().to_lowercase();
            let again = touched.contains(&kind_of(e));
            (!focus.iter().any(|f| l.contains(f.as_str())), again, !e.editable, e.bounds.y1, e.bounds.x1)
        });

        pending.insert(sig.clone(), candidates.len());
        let next = candidates.first().map(|e| (*e).clone());
        match next {
            Some(e) if depth < o.max_depth => {
                tried.get_mut(&sig).unwrap().insert(key_of(&e));
                touched.insert(kind_of(&e));
                let shown = if ui::in_view(&e, screen) { None } else { s.device.reveal(&e).ok().flatten() };
                let (cx, cy) = shown.map_or_else(|| e.touch_point(), |r| r.bounds.center());
                let point = Selector { point: Some(format!("{cx},{cy}")), ..Default::default() };
                let label = if e.password && !e.desc.trim().is_empty() { e.desc.trim().to_string() } else { e.label() };
                if e.editable {
                    if e.text.trim().is_empty() || e.password {
                        let text = if e.password {
                            "Graphene#123".to_string()
                        } else if label.to_lowercase().contains("mail") {
                            "qa+graphene@example.com".into()
                        } else {
                            sample.clone()
                        };
                        s.perform_labeled(
                            &Action::Input { target: Some(point), text: text.clone(), clear: false, enter: false, secret: false },
                            Some(format!(
                                "Type \"{}\" into \"{}\"",
                                if e.password { "••••" } else { &text },
                                crate::util::short(&label, 40)
                            )),
                        );
                        actions += 1;
                        typed.entry(sig.clone()).or_default().push(format!("type into \"{}\"", crate::util::short(&label, 40)));
                    }
                    continue;
                }
                let out = s.perform_labeled(&Action::Tap(point), Some(format!("Tap \"{}\"", crate::util::short(&label, 50))));
                actions += 1;
                if out.ok {
                    let after = s.hierarchy().map(|h| ui::signature(&h)).unwrap_or_default();
                    let app_alive = s.device.is_running(&s.app.clone()).unwrap_or(true);
                    if after != sig && app_alive {
                        if !route.contains_key(&after) {
                            let mut r = route.get(&sig).cloned().unwrap_or_default();
                            r.extend(typed.get(&sig).cloned().unwrap_or_default());
                            r.push(format!("tap \"{}\"", crate::util::short(&label, 40)));
                            route.insert(after.clone(), r);
                        }
                        depth_of.entry(after.clone()).or_insert(depth + 1);
                        edges.entry(sig.clone()).or_default().push((e.clone(), after));
                        stuck = 0;
                    }
                }
            }
            _ => {
                // Screen exhausted (or too deep). Prefer a known path to a screen with work left.
                pending.insert(sig.clone(), 0);
                let route = edges.get(&sig).and_then(|v| v.iter().find(|(_, dest)| pending.get(dest).copied().unwrap_or(1) > 0)).cloned();
                if let Some((e, _)) = route {
                    let (cx, cy) = e.touch_point();
                    s.perform_labeled(
                        &Action::Tap(Selector { point: Some(format!("{cx},{cy}")), ..Default::default() }),
                        Some(format!("Tap \"{}\" (navigate)", crate::util::short(&e.label(), 50))),
                    );
                    actions += 1;
                    continue;
                }
                if depth == 0 {
                    // Back from the root would just leave the app.
                    break "all reachable elements explored".into();
                }
                s.perform(&Action::Press(Key::Back));
                actions += 1;
                let after = s.hierarchy().map(|h| ui::signature(&h)).unwrap_or_default();
                if after == sig {
                    stuck += 1;
                    if stuck >= 3 {
                        // Back does nothing here: restart from the launch screen.
                        s.perform(&Action::Stop);
                        s.perform(&Action::Launch { clear_state: false });
                        relaunches += 1;
                        depth = 0;
                        if relaunches > 8 {
                            break "cannot navigate further".into();
                        }
                    }
                } else {
                    depth = depth.saturating_sub(1);
                }
            }
        }
    };
    if !s.quiet {
        eprintln!("■ Exploration finished: {reason}; {} actions, {} screens", actions, tried.len());
    }
    map::distinct_names(&mut seen);
    // Where each tap led, by screen name.
    let names: HashMap<String, String> = seen.iter().map(|m| (m.signature.clone(), m.name.clone())).collect();
    for m in &mut seen {
        for (e, to) in edges.get(&m.signature).into_iter().flatten() {
            let edge = MapEdge { tap: crate::util::short(&e.label(), 40), to: names.get(to).cloned().unwrap_or_else(|| "?".into()) };
            if !m.leads_to.contains(&edge) {
                m.leads_to.push(edge);
            }
        }
    }
    let map_file = if seen.is_empty() {
        None
    } else {
        match map::save(&map::dir(&s.cfg), &s.cfg.project_name(), seen) {
            Ok(p) => Some(p.display().to_string()),
            Err(e) => {
                s.meta.notes.push(format!("Could not save the screen map: {e}"));
                None
            }
        }
    };
    if let Some(p) = &map_file {
        if !s.quiet {
            eprintln!("  screen map: {p}");
        }
    }
    ExploreResult { actions, screens: tried.len(), relaunches, stopped_because: reason, map_file }
}
