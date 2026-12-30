//! "What changed since the last run": every run keeps its steps, findings, API calls and timings, so the next
//! run of the same test can say what is new, what got fixed, which steps broke, which screens and API responses
//! look different and what got slower.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::findings::{Finding, issue_parts};
use crate::network::Exchange;
use crate::session::{RunData, RunMeta, StepStatus};
use crate::ui::plain_step;

/// One API call, without bodies: enough to notice a changed status, timing or response shape.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiCall {
    pub method: String,
    /// Host and path with ids (numbers, UUIDs, long tokens) replaced by `{id}`.
    pub endpoint: String,
    pub status: u16,
    pub duration_ms: u64,
    /// Key paths of a JSON response (`data.items[].id`), values left out.
    #[serde(default)]
    pub shape: Vec<String>,
    /// When the call started (ms since the epoch): which test case made it. 0 in runs from before it was kept.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub started_ms: u64,
    /// The device that made it, in a run on several devices (empty otherwise).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

pub fn api_calls(exs: &[Exchange]) -> Vec<ApiCall> {
    exs.iter()
        .filter(|e| !e.injected)
        .map(|e| ApiCall {
            method: e.method.clone(),
            endpoint: endpoint(&e.url),
            status: e.status,
            duration_ms: e.duration_ms,
            shape: serde_json::from_str::<serde_json::Value>(&e.resp_body).map(|v| shape(&v)).unwrap_or_default(),
            started_ms: e.started_ms,
            device: String::new(),
        })
        .collect()
}

/// Does this word look like a record's id (`42`, a UUID, `Qx7rT2kLm9pZa4WbN8c…`) rather than a name?
pub fn id_like(seg: &str) -> bool {
    let digits = seg.chars().filter(char::is_ascii_digit).count();
    !seg.is_empty()
        && (seg.chars().all(|c| c.is_ascii_digit())
            || (seg.len() >= 16 && seg.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
            || (seg.len() >= 12 && digits >= 4)
            // A random token (base62/base64url): long, mixed case, with a digit somewhere.
            || (seg.len() >= 24
                && digits >= 1
                && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && seg.chars().any(|c| c.is_ascii_uppercase())
                && seg.chars().any(|c| c.is_ascii_lowercase())))
}

/// `https://api.x.com/v1/users/42/orders?page=2` → `api.x.com/v1/users/{id}/orders`
pub fn endpoint(url: &str) -> String {
    let url = crate::network::redact::without_numbers(url);
    let rest = url.split("://").nth(1).unwrap_or(&url);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    rest.split('/')
        .enumerate()
        .map(|(i, seg)| if i > 0 && id_like(seg) { "{id}".to_string() } else { seg.to_string() })
        .collect::<Vec<_>>()
        .join("/")
}

fn shape(v: &serde_json::Value) -> Vec<String> {
    fn walk(v: &serde_json::Value, prefix: &str, depth: usize, out: &mut BTreeSet<String>) {
        if depth > 4 || out.len() > 300 {
            return;
        }
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    let p = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    out.insert(p.clone());
                    walk(x, &p, depth + 1, out);
                }
            }
            serde_json::Value::Array(a) => {
                if let Some(first) = a.first() {
                    walk(first, &format!("{prefix}[]"), depth + 1, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(v, "", 0, &mut out);
    out.into_iter().collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindingRef {
    pub id: String,
    pub severity: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepChange {
    pub flow: Option<String>,
    pub action: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Timing {
    pub what: String,
    pub before_ms: u64,
    pub after_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenChange {
    pub flow: Option<String>,
    pub after_step: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiChange {
    pub endpoint: String,
    /// status | slower | response | new | gone
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Changes {
    pub baseline_run: String,
    pub baseline_dir: String,
    pub new_findings: Vec<FindingRef>,
    pub fixed_findings: Vec<FindingRef>,
    pub unchanged_findings: usize,
    pub now_failing: Vec<StepChange>,
    pub now_passing: Vec<StepChange>,
    pub slower: Vec<Timing>,
    pub screens: Vec<ScreenChange>,
    pub api: Vec<ApiChange>,
    pub memory_mb: Option<(f64, f64)>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.new_findings.is_empty()
            && self.fixed_findings.is_empty()
            && self.now_failing.is_empty()
            && self.now_passing.is_empty()
            && self.slower.is_empty()
            && self.screens.is_empty()
            && self.api.is_empty()
            && self.memory_mb.is_none()
    }

    /// One line for summaries: "since 20261208-…: 2 new issues, 1 fixed, 1 step now fails, 2 APIs changed".
    pub fn headline(&self) -> String {
        let mut parts = vec![];
        let n = |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
        if !self.now_failing.is_empty() {
            parts.push(n(self.now_failing.len(), "step now fails", "steps now fail"));
        }
        if !self.new_findings.is_empty() {
            parts.push(n(self.new_findings.len(), "new issue", "new issues"));
        }
        if !self.fixed_findings.is_empty() {
            parts.push(format!("{} fixed", self.fixed_findings.len()));
        }
        if !self.now_passing.is_empty() {
            parts.push(n(self.now_passing.len(), "step passes again", "steps pass again"));
        }
        if !self.screens.is_empty() {
            parts.push(n(self.screens.len(), "screen looks different", "screens look different"));
        }
        if !self.api.is_empty() {
            parts.push(n(self.api.len(), "API change", "API changes"));
        }
        if !self.slower.is_empty() {
            parts.push(n(self.slower.len(), "thing slower", "things slower"));
        }
        if let Some((a, b)) = self.memory_mb {
            parts.push(format!("memory {a:.0} → {b:.0} MB"));
        }
        if self.is_empty() {
            format!("Same as the last run ({}): nothing changed.", self.baseline_run)
        } else {
            format!("Since the last run ({}): {}.", self.baseline_run, parts.join(", "))
        }
    }

    pub fn markdown(&self) -> String {
        let mut s = format!("# Changes since the last run\n\nCompared with `{}`.\n\n{}\n", self.baseline_run, self.headline());
        let section = |s: &mut String, title: &str, lines: Vec<String>| {
            if !lines.is_empty() {
                let _ = write!(s, "\n## {title}\n\n");
                for l in lines {
                    let _ = writeln!(s, "- {l}");
                }
            }
        };
        let step = |c: &StepChange| {
            let flow = c.flow.as_deref().map(|f| format!("[{f}] ")).unwrap_or_default();
            format!("{flow}{}", plain_step(&format!("{}{}", c.action, c.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default())))
        };
        section(&mut s, "Broken since the last run", self.now_failing.iter().map(step).collect());
        section(
            &mut s,
            "New issues",
            self.new_findings.iter().map(|f| format!("{} [{}] {}", f.id, f.severity, plain_step(&f.title))).collect(),
        );
        section(&mut s, "Fixed", self.fixed_findings.iter().map(|f| format!("[{}] {}", f.severity, plain_step(&f.title))).collect());
        section(&mut s, "Passing again", self.now_passing.iter().map(step).collect());
        section(
            &mut s,
            "Screens that look different",
            self.screens
                .iter()
                .map(|c| {
                    let mut l = format!("after {}", plain_step(&c.after_step));
                    if !c.added.is_empty() {
                        l.push_str(&format!(" · new: {}", c.added.join(", ")));
                    }
                    if !c.removed.is_empty() {
                        l.push_str(&format!(" · gone: {}", c.removed.join(", ")));
                    }
                    l
                })
                .collect(),
        );
        section(&mut s, "API changes", self.api.iter().map(|a| format!("`{}` {}: {}", a.endpoint, a.kind, a.detail)).collect());
        let mut slow: Vec<String> = self
            .slower
            .iter()
            .map(|t| format!("{}: {:.1}s → {:.1}s", plain_step(&t.what), t.before_ms as f64 / 1e3, t.after_ms as f64 / 1e3))
            .collect();
        if let Some((a, b)) = self.memory_mb {
            slow.push(format!("memory at the end of the run: {a:.0} MB → {b:.0} MB"));
        }
        section(&mut s, "Slower or heavier", slow);
        if self.unchanged_findings > 0 {
            let _ = write!(s, "\n{} issue(s) were already there in the last run.\n", self.unchanged_findings);
        }
        s
    }
}

/// Is it a run of the same test, or set of tests? Sets were once named after their first file: such a run is the same
/// set when it ran the same files, and not the same test as that first file on its own.
fn same_test(before: &RunMeta, now: &RunMeta) -> bool {
    let files = |m: &RunMeta| m.flow_runs.iter().map(|f| f.file.clone()).collect::<std::collections::BTreeSet<_>>();
    let (a, b) = (files(before), files(now));
    if a.is_empty() || b.is_empty() {
        return before.name == now.name;
    }
    let after_first =
        before.flow_runs.first().and_then(|f| Path::new(&f.file).file_stem()).is_some_and(|s| s.to_string_lossy() == before.name);
    (before.name == now.name && (a.len() > 1) == (b.len() > 1)) || (after_first && a == b)
}

/// The newest earlier run of the same test (name, platform and app), on the same device when there is one.
pub fn previous_run(output_root: &Path, current: &RunData) -> Option<(PathBuf, RunData)> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(output_root).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs.reverse();
    let m = &current.meta;
    let mut any_device = None;
    for d in dirs {
        if d.file_name().is_some_and(|n| *n.to_string_lossy() >= *m.run_id) {
            continue;
        }
        let Ok(r) = RunData::load(&d) else { continue };
        let b = &r.meta;
        if !same_test(b, m)
            || b.platform != m.platform
            || b.app_id != m.app_id
            || matches!(b.status.as_str(), "error" | "running")
            || b.mode == "verify" && m.mode != "verify"
        {
            continue;
        }
        if r.steps.is_empty() {
            continue;
        }
        if b.device_id == m.device_id {
            return Some((d, r));
        }
        if any_device.is_none() {
            any_device = Some((d, r));
        }
    }
    any_device
}

fn fref(f: &Finding) -> FindingRef {
    FindingRef { id: f.id.clone(), severity: f.severity.as_str().into(), title: f.title.clone() }
}

/// Flow, action, and which repeat of that action it is.
type StepKey = (Option<String>, String, usize);

/// Steps keyed by flow and action, numbered when the same action repeats, so runs line up step by step.
fn keyed(data: &RunData) -> Vec<(StepKey, &crate::session::StepRecord)> {
    let mut seen: HashMap<(Option<String>, String), usize> = HashMap::new();
    data.steps
        .iter()
        .map(|s| {
            let k = (s.flow.clone(), s.action.clone());
            let n = seen.entry(k.clone()).or_default();
            *n += 1;
            ((k.0, k.1, *n), s)
        })
        .collect()
}

/// Is it the same step? One that types a variable shows what it typed once its field was there, and the variable's name
/// when it never was.
pub fn same_step(a: &str, b: &str) -> bool {
    let typed = |s: &str| s.strip_prefix("Type \"")?.rsplit_once("\" into ").map(|(t, field)| (t.contains("${"), field.to_string()));
    a == b || typed(a).zip(typed(b)).is_some_and(|((x, one), (y, other))| x != y && one == other)
}

pub fn compare(base: &RunData, base_dir: &Path, cur: &RunData, base_api: &[ApiCall], cur_api: &[ApiCall]) -> Changes {
    let mut c = Changes { baseline_run: base.meta.run_id.clone(), baseline_dir: base_dir.display().to_string(), ..Default::default() };

    let all = |d: &RunData| d.findings.iter().flat_map(issue_parts).map(|(k, _)| k).collect::<BTreeSet<String>>();
    let (base_fp, cur_fp) = (all(base), all(cur));
    // What of a finding the other run does not have: all of it, or some of the elements it is about.
    let only = |f: &Finding, other: &BTreeSet<String>| -> Option<FindingRef> {
        let parts = issue_parts(f);
        let (all, mut left) = (parts.len(), parts);
        left.retain(|(k, _)| !other.contains(k));
        let title = match left.as_slice() {
            [] => return None,
            l if l.len() == all => f.title.clone(),
            [(_, one)] => one.clone(),
            many => {
                let names: Vec<&str> = many.iter().map(|(_, t)| t.trim_start_matches("Small touch target: ")).collect();
                format!("Small touch targets: {}", names.join(", "))
            }
        };
        Some(FindingRef { title, ..fref(f) })
    };
    for f in &cur.findings {
        match only(f, &base_fp) {
            Some(new) => c.new_findings.push(new),
            None => c.unchanged_findings += 1,
        }
    }
    // A finding counts as fixed only if this run got as far as the step it was on.
    let ran: BTreeSet<(Option<String>, String)> =
        cur.steps.iter().filter(|s| s.status != StepStatus::Skipped).map(|s| (s.flow.clone(), s.action.clone())).collect();
    for f in &base.findings {
        let Some(gone) = only(f, &cur_fp) else { continue };
        let reached =
            f.step.and_then(|i| base.steps.get(i - 1)).is_none_or(|s| ran.iter().any(|(f, a)| *f == s.flow && same_step(a, &s.action)));
        if reached {
            c.fixed_findings.push(gone);
        }
    }

    let base_steps: HashMap<_, _> = keyed(base).into_iter().collect();
    for (k, s) in keyed(cur) {
        let alike = || base_steps.iter().find(|((f, a, n), _)| *f == k.0 && *n == k.2 && same_step(a, &k.1)).map(|(_, b)| b);
        let Some(b) = base_steps.get(&k).or_else(alike) else { continue };
        let change = || StepChange { flow: s.flow.clone(), action: s.action.clone(), detail: None };
        match (b.status, s.status) {
            (StepStatus::Passed, StepStatus::Failed) => c.now_failing.push(StepChange { detail: s.error.clone(), ..change() }),
            (StepStatus::Failed, StepStatus::Passed) => c.now_passing.push(change()),
            (StepStatus::Passed, StepStatus::Passed) => {
                let timed = !s.action.starts_with("Wait ") && !s.action.starts_with("Screenshot") && !s.action.starts_with("Stop");
                if timed && s.duration_ms > b.duration_ms * 3 / 2 && s.duration_ms >= b.duration_ms + 1000 {
                    c.slower.push(Timing { what: s.action.clone(), before_ms: b.duration_ms, after_ms: s.duration_ms });
                }
                if !b.controls.is_empty() && !s.controls.is_empty() && b.controls != s.controls {
                    let (bs, ss): (BTreeSet<&String>, BTreeSet<&String>) = (b.controls.iter().collect(), s.controls.iter().collect());
                    let added: Vec<String> = ss.difference(&bs).take(6).map(|x| x.to_string()).collect();
                    let removed: Vec<String> = bs.difference(&ss).take(6).map(|x| x.to_string()).collect();
                    if !added.is_empty() || !removed.is_empty() {
                        c.screens.push(ScreenChange { flow: s.flow.clone(), after_step: s.action.clone(), added, removed });
                    }
                }
            }
            _ => {}
        }
    }

    let median = |v: &[u64]| {
        let mut v = v.to_vec();
        v.sort();
        v.get(v.len() / 2).copied()
    };
    if let (Some(a), Some(b)) = (median(&base.meta.metrics.launch_ms), median(&cur.meta.metrics.launch_ms)) {
        if b > a * 13 / 10 && b >= a + 500 {
            c.slower.insert(0, Timing { what: "App launch".into(), before_ms: a, after_ms: b });
        }
    }
    if let (Some(a), Some(b)) = (base.meta.metrics.memory_mb.last(), cur.meta.metrics.memory_mb.last()) {
        if *b > a * 1.25 && *b >= a + 50.0 {
            c.memory_mb = Some((*a, *b));
        }
    }

    c.api = compare_api(base_api, cur_api);
    c
}

fn compare_api(base: &[ApiCall], cur: &[ApiCall]) -> Vec<ApiChange> {
    if base.is_empty() || cur.is_empty() {
        return vec![];
    }
    let group = |calls: &[ApiCall]| {
        let mut m: BTreeMap<String, Vec<ApiCall>> = BTreeMap::new();
        for a in calls {
            m.entry(format!("{} {}", a.method, a.endpoint)).or_default().push(a.clone());
        }
        m
    };
    let (b, c) = (group(base), group(cur));
    let mut out = vec![];
    for (k, now) in &c {
        let Some(before) = b.get(k) else {
            out.push(ApiChange { endpoint: k.clone(), kind: "new".into(), detail: "called now, not in the last run".into() });
            continue;
        };
        let statuses = |v: &[ApiCall]| v.iter().map(|a| a.status).collect::<BTreeSet<u16>>();
        let (sb, sc) = (statuses(before), statuses(now));
        let ok = |s: &BTreeSet<u16>| s.iter().all(|x| (200..400).contains(x));
        if ok(&sb) != ok(&sc) || (sb != sc && !ok(&sc)) {
            let list = |s: &BTreeSet<u16>| {
                s.iter().map(|x| if *x == 0 { "no response".into() } else { x.to_string() }).collect::<Vec<_>>().join("/")
            };
            out.push(ApiChange { endpoint: k.clone(), kind: "status".into(), detail: format!("{} → {}", list(&sb), list(&sc)) });
        }
        let med = |v: &[ApiCall]| {
            let mut d: Vec<u64> = v.iter().filter(|a| a.status != 0).map(|a| a.duration_ms).collect();
            d.sort();
            d.get(d.len() / 2).copied().unwrap_or(0)
        };
        let (tb, tc) = (med(before), med(now));
        if tb > 0 && tc > tb * 2 && tc >= tb + 300 {
            out.push(ApiChange { endpoint: k.clone(), kind: "slower".into(), detail: format!("{tb} ms → {tc} ms") });
        }
        let ok_shape =
            |v: &[ApiCall]| v.iter().rev().find(|a| (200..300).contains(&a.status) && !a.shape.is_empty()).map(|a| a.shape.clone());
        if let (Some(x), Some(y)) = (ok_shape(before), ok_shape(now)) {
            let (x, y): (BTreeSet<String>, BTreeSet<String>) = (x.into_iter().collect(), y.into_iter().collect());
            let gone: Vec<&String> = x.difference(&y).take(6).collect();
            let added: Vec<&String> = y.difference(&x).take(6).collect();
            if !gone.is_empty() || !added.is_empty() {
                let mut d = vec![];
                if !gone.is_empty() {
                    d.push(format!("fields gone: {}", gone.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
                }
                if !added.is_empty() {
                    d.push(format!("new fields: {}", added.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
                }
                out.push(ApiChange { endpoint: k.clone(), kind: "response".into(), detail: d.join("; ") });
            }
        }
    }
    for k in b.keys() {
        if !c.contains_key(k) {
            out.push(ApiChange { endpoint: k.clone(), kind: "gone".into(), detail: "called in the last run, not now".into() });
        }
    }
    out
}

/// Mark the new findings on steps that passed in the baseline run as regressions.
pub fn mark_regressions(findings: &mut [Finding], steps: &[crate::session::StepRecord], changes: &Changes) {
    let broke: BTreeSet<(Option<String>, String)> = changes.now_failing.iter().map(|c| (c.flow.clone(), c.action.clone())).collect();
    let new: BTreeSet<&str> = changes.new_findings.iter().map(|f| f.id.as_str()).collect();
    for f in findings.iter_mut() {
        let step = f.step.and_then(|i| steps.get(i.wrapping_sub(1)));
        if new.contains(f.id.as_str()) && step.is_some_and(|s| broke.contains(&(s.flow.clone(), s.action.clone()))) {
            f.regression = true;
            f.description.push_str(&format!("\n\nRegression: this step passed in the previous run ({}).", changes.baseline_run));
        }
    }
}

pub fn load_api(dir: &Path) -> Vec<ApiCall> {
    std::fs::read_to_string(dir.join("api.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn load(dir: &Path) -> Option<Changes> {
    std::fs::read_to_string(dir.join("changes.json")).ok().and_then(|t| serde_json::from_str(&t).ok())
}

/// `changes.json` (read by the workbook, reports and Slack), and `changes.md` with `report.markdown`.
pub fn write(dir: &Path, c: &Changes, markdown: bool) -> Result<()> {
    std::fs::write(dir.join("changes.json"), serde_json::to_vec_pretty(c)?)?;
    if markdown {
        std::fs::write(dir.join("changes.md"), c.markdown())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::{Category, Owner, Severity};
    use crate::session::{RunMeta, StepRecord};

    fn step(i: usize, action: &str, status: StepStatus, ms: u64, controls: &[&str]) -> StepRecord {
        StepRecord {
            index: i,
            flow: Some("Login".into()),
            feature: None,
            action: action.into(),
            status,
            duration_ms: ms,
            screenshot: None,
            screen: None,
            error: if status == StepStatus::Failed { Some("not found".into()) } else { None },
            findings: vec![],
            started_ms: 0,
            controls: controls.iter().map(|s| s.to_string()).collect(),
            touched: vec![],
        }
    }

    fn finding(id: &str, title: &str, step: usize) -> Finding {
        let mut f = Finding::new(title, Severity::Low, Category::Ui, Owner::Client, "");
        f.id = id.into();
        f.flow = Some("Login".into());
        f.step = Some(step);
        f
    }

    fn run(id: &str, steps: Vec<StepRecord>, findings: Vec<Finding>) -> RunData {
        RunData { meta: RunMeta { run_id: id.into(), name: "login".into(), ..Default::default() }, steps, findings }
    }

    #[test]
    fn a_screen_issue_seen_from_another_flow_is_the_same_issue() {
        let steps = || vec![step(1, "Tap \"Edit\"", StepStatus::Passed, 500, &[])];
        let mut ui = finding("GF-001", "Small touch target: \"Edit\"", 1);
        let mut crash = finding("GF-002", "Checkout failed", 1);
        crash.category = Category::Functional;
        let base = run("1", steps(), vec![ui.clone(), crash.clone()]);
        // The next run reached the same screen from another flow first.
        ui.flow = Some("Profile".into());
        crash.flow = Some("Profile".into());
        let c = compare(&base, Path::new("x"), &run("2", steps(), vec![ui, crash]), &[], &[]);
        assert_eq!(c.unchanged_findings, 1);
        assert_eq!(c.new_findings.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["Checkout failed"]);
    }

    #[test]
    fn a_set_is_compared_with_the_set_and_not_with_its_first_test() {
        let meta = |name: &str, files: &[&str]| RunMeta {
            name: name.into(),
            flow_runs: files.iter().map(|f| crate::session::FlowRun { file: format!("/t/{f}.yaml"), ..Default::default() }).collect(),
            ..Default::default()
        };
        let set = meta("all-tests", &["add", "pay"]);
        assert!(same_test(&meta("add", &["add", "pay"]), &set), "as such a run was named before");
        assert!(!same_test(&meta("add", &["add", "pay"]), &meta("add", &["add"])));
        assert!(same_test(&meta("all-tests", &["add"; 2]), &meta("all-tests", &["add"])));
        assert!(same_test(&meta("all-tests", &["add", "pay", "new"]), &set), "a test was removed since");
        assert!(!same_test(&meta("nightly", &["add", "pay"]), &set), "a name that was given");
    }

    #[test]
    fn finds_regressions_fixes_and_differences() {
        let base = run(
            "1",
            vec![
                step(1, "Tap \"Sign in\"", StepStatus::Passed, 800, &["Email", "Password", "Sign in"]),
                step(2, "Tap \"Continue\"", StepStatus::Passed, 900, &["Home"]),
                step(3, "Verify \"Welcome\" is visible", StepStatus::Failed, 8000, &[]),
            ],
            vec![finding("GF-001", "Small touch target: \"Help\" (30x20pt)", 1), finding("GF-002", "Overlapping text", 2)],
        );
        let cur = run(
            "2",
            vec![
                step(1, "Tap \"Sign in\"", StepStatus::Passed, 3500, &["Email", "Password", "Log in"]),
                step(2, "Tap \"Continue\"", StepStatus::Failed, 8000, &[]),
                step(3, "Verify \"Welcome\" is visible", StepStatus::Passed, 100, &[]),
            ],
            // Same touch-target issue with other numbers; a new one.
            vec![finding("GF-001", "Small touch target: \"Help\" (31x22pt)", 1), finding("GF-002", "Text cut off", 2)],
        );
        let c = compare(&base, Path::new("/runs/1"), &cur, &[], &[]);
        assert_eq!(c.unchanged_findings, 1);
        assert_eq!(c.new_findings.len(), 1);
        assert_eq!(c.fixed_findings[0].title, "Overlapping text");
        assert_eq!(c.now_failing[0].action, "Tap \"Continue\"");
        assert_eq!(c.now_passing.len(), 1);
        assert_eq!(c.slower[0].what, "Tap \"Sign in\"");
        assert_eq!(c.screens[0].added, ["Log in"]);
        assert_eq!(c.screens[0].removed, ["Sign in"]);
        assert!(c.headline().contains("1 step now fails"), "{}", c.headline());
    }

    #[test]
    fn api_status_timing_and_shape_changes() {
        let call = |ep: &str, status: u16, ms: u64, shape: &[&str]| ApiCall {
            method: "GET".into(),
            endpoint: ep.into(),
            status,
            duration_ms: ms,
            shape: shape.iter().map(|s| s.to_string()).collect(),
            started_ms: 0,
            device: String::new(),
        };
        let base = vec![
            call("api.x/v1/me", 200, 100, &["name", "email"]),
            call("api.x/v1/feed", 200, 200, &[]),
            call("api.x/v1/old", 200, 50, &[]),
        ];
        let cur = vec![call("api.x/v1/me", 200, 900, &["name"]), call("api.x/v1/feed", 500, 200, &[]), call("api.x/v1/new", 200, 50, &[])];
        let kinds: Vec<(String, String)> = compare_api(&base, &cur).into_iter().map(|a| (a.endpoint, a.kind)).collect();
        assert!(kinds.contains(&("GET api.x/v1/feed".into(), "status".into())));
        assert!(kinds.contains(&("GET api.x/v1/me".into(), "slower".into())));
        assert!(kinds.contains(&("GET api.x/v1/me".into(), "response".into())));
        assert!(kinds.contains(&("GET api.x/v1/new".into(), "new".into())));
        assert!(kinds.contains(&("GET api.x/v1/old".into(), "gone".into())));
    }

    #[test]
    fn one_more_small_button_is_not_all_of_them_gone_and_come_back() {
        let small = |list: &str, title: &str| {
            let mut f = finding("GF-001", title, 1);
            f.category = crate::findings::Category::Accessibility;
            f.description = format!("{list}\n\nMinimum recommended size is 44pt.");
            f
        };
        let before = small("\"Back\" (16x32pt), \"Add\" (52x20pt)", "Small touch targets: \"Back\" (16x32pt), \"Add\" (52x20pt)");
        let now = small(
            "\"Back\" (16x31pt), \"Add\" (52x20pt), \"Help\" (20x20pt), \"None\" (PopUpButton, 90x20pt) ×2",
            "Small touch targets: \"Back\" (16x31pt), \"Add\" (52x20pt), \"Help\" (20x20pt) and 1 more",
        );
        let run = |f: &Finding| RunData { meta: RunMeta::default(), steps: vec![], findings: vec![f.clone()] };
        let c = compare(&run(&before), Path::new("/b"), &run(&now), &[], &[]);
        assert_eq!(c.new_findings.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["Small touch targets: \"Help\", \"None\""]);
        assert!(c.fixed_findings.is_empty(), "{:?}", c.fixed_findings.iter().map(|f| &f.title).collect::<Vec<_>>());
        let back = compare(&run(&now), Path::new("/b"), &run(&before), &[], &[]);
        assert!(back.new_findings.is_empty() && back.unchanged_findings == 1 && back.fixed_findings.len() == 1);
    }

    #[test]
    fn endpoints_group_ids() {
        assert_eq!(endpoint("https://api.x.com/v1/users/42/orders?page=2"), "api.x.com/v1/users/{id}/orders");
        assert_eq!(endpoint("https://api.x.com/o/3f2a9c1e-77aa-4d1b-9a0e-1234567890ab"), "api.x.com/o/{id}");
        assert_eq!(endpoint("http://h/v2/login"), "h/v2/login");
        assert_eq!(endpoint("https://h/v1/pay/Qx7rT2kLm9PzW4vB8nYc3HdJ5sFa"), "h/v1/pay/{id}");
        assert_eq!(endpoint("https://h/v1/getTransactionHistoryV2"), "h/v1/getTransactionHistoryV2");
        let s = shape(&serde_json::json!({"data": {"items": [{"id": 1, "name": "a"}]}, "ok": true}));
        assert_eq!(s, ["data", "data.items", "data.items[].id", "data.items[].name", "ok"]);
    }
}
