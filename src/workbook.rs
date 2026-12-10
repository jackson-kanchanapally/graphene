//! The results workbook (`.graphene/results.xlsx`): every run in one place, laid out like a test-case sheet and
//! rebuilt from the runs' `run.json` after each run. Sheets: Test Cases (each flow once, with its latest result and
//! evidence), Defects, Runs, Run History (every execution) and Changes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::compare::{self, Changes};
use crate::config::Config;
use crate::findings::{Finding, Severity};
use crate::flow::TestCase;
use crate::session::{RunData, StepRecord, StepStatus};
use crate::xlsx::{Cell, Sheet, Style};

/// Runs kept in the workbook, newest first; older runs stay in their folders.
const MAX_RUNS: usize = 300;

/// Where the workbook goes, or None when `report.workbook` is empty.
pub fn path(cfg: &Config) -> Option<PathBuf> {
    let p = cfg.report.workbook.trim();
    (!p.is_empty()).then(|| cfg.resolve(p))
}

/// Rebuild the workbook from every run in the output folder. Returns its path.
pub fn update(cfg: &Config) -> anyhow::Result<Option<PathBuf>> {
    let Some(path) = path(cfg) else { return Ok(None) };
    cfg.ensure_workspace();
    let runs = load_runs(&cfg.output_root());
    let base = absolute(path.parent().unwrap_or(Path::new(".")));
    let ids_file = base.join("test-cases.json");
    let mut ids = Ids::load(&ids_file);
    let sheets = sheets(&runs, &base, &mut ids);
    crate::xlsx::write(&path, &sheets)?;
    std::fs::write(&ids_file, serde_json::to_vec_pretty(&ids)?)?;
    Ok(Some(path))
}

struct Run {
    dir: PathBuf,
    data: RunData,
    changes: Option<Changes>,
}

/// Finished runs, newest first. Device runs that were combined into one run (several devices, split runs) are
/// left out: the combined run has their steps and issues.
fn load_runs(root: &Path) -> Vec<Run> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.join("run.json").is_file()).collect())
        .unwrap_or_default();
    dirs.retain(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')));
    dirs.sort();
    dirs.reverse();
    let mut out = vec![];
    for dir in dirs {
        let Ok(data) = RunData::load(&dir) else { continue };
        if data.meta.part || data.meta.status == "running" {
            continue;
        }
        let changes = compare::load(&dir);
        out.push(Run { dir: absolute(&dir), data, changes });
        if out.len() >= MAX_RUNS {
            break;
        }
    }
    out
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// `to` relative to the folder `from` (both absolute), for links that keep working when the project moves.
fn relative(from: &Path, to: &Path) -> String {
    let a: Vec<Component> = from.components().collect();
    let b: Vec<Component> = to.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if common == 0 {
        return to.display().to_string();
    }
    let mut parts: Vec<String> = std::iter::repeat_n("..".to_string(), a.len() - common).collect();
    parts.extend(b[common..].iter().map(|c| c.as_os_str().to_string_lossy().to_string()));
    parts.join("/")
}

/// A file of a run (relative to its folder, or absolute) as a link from the workbook's folder.
fn link(base: &Path, run_dir: &Path, file: &str, text: &str) -> Cell {
    let p = Path::new(file);
    let abs = if p.is_absolute() { p.to_path_buf() } else { run_dir.join(p) };
    Cell::link(text, relative(base, &abs))
}

fn when(started_at: &str) -> String {
    started_at.get(..16).unwrap_or(started_at).replace('T', " ")
}

fn status_style(status: &str) -> Style {
    match status {
        "passed" => Style::Good,
        "passed_with_issues" => Style::Warn,
        "failed" | "error" => Style::Bad,
        _ => Style::Plain,
    }
}

fn severity_style(s: Severity) -> Style {
    match s {
        Severity::Critical | Severity::High => Style::Bad,
        Severity::Medium => Style::Warn,
        _ => Style::Plain,
    }
}

/// The issue's state for people tracking it: open, new in this build, fixed or not after a fix.
pub fn issue_status(f: &Finding) -> (&'static str, Style) {
    match f.verification.as_ref().map(|v| v.status.as_str()) {
        Some("verified") => ("Fixed (verified)", Style::Good),
        Some("still_present") => ("Still there after the fix", Style::Bad),
        Some(_) => ("Fix not checked (replay stopped early)", Style::Warn),
        None if f.regression => ("New since the last run", Style::Warn),
        None => ("Open", Style::Plain),
    }
}

/// One run of one test case: a flow (or scenario, or an AI-driven session) in a run.
struct Exec<'a> {
    /// What makes it the same test case across runs: its id, its file, or its module and name.
    key: String,
    case: TestCase,
    module: String,
    scenario: String,
    steps: Vec<&'a StepRecord>,
    status: &'static str,
    actual: String,
    defects: Vec<String>,
    /// File (relative to the run folder, or absolute) and what it shows.
    evidence: Option<(String, String)>,
    device: String,
    run: &'a Run,
}

fn exec_style(status: &str) -> Style {
    match status {
        "Pass" => Style::Good,
        "Fail" => Style::Bad,
        "Flaky" | "Blocked" => Style::Warn,
        _ => Style::Plain,
    }
}

/// What a check step expects, as a sentence for the Expected Result column.
fn expectation(action: &str) -> Option<String> {
    if let Some(x) = action.strip_prefix("Verify ") {
        return Some(x.replacen(" is visible", " is shown", 1).replacen(" is not visible", " is not shown", 1));
    }
    if let Some(x) = action.strip_prefix("Wait for ") {
        return Some(format!("{x} appears"));
    }
    action.starts_with("Expect API").then(|| action.replacen("Expect API ", "API ", 1))
}

/// A flow's steps in a run: (name, test-case fields, file, variant, steps, attempt).
type Group<'a> = (String, TestCase, String, String, Vec<&'a StepRecord>, u32);

/// The test cases a run executed, in order.
fn executions(run: &Run) -> Vec<Exec<'_>> {
    let m = &run.data.meta;
    let steps = &run.data.steps;
    let mut groups: Vec<Group> = vec![];
    if m.flow_runs.is_empty() {
        // A session an AI drove, or a scenario typed in: its steps grouped by flow.
        for s in steps {
            let name = s.flow.clone().unwrap_or_else(|| m.name.clone());
            match groups.last_mut() {
                Some(g) if g.0 == name => g.4.push(s),
                _ => groups.push((name, TestCase::default(), String::new(), String::new(), vec![s], 1)),
            }
        }
    } else {
        for fr in &m.flow_runs {
            let range: Vec<&StepRecord> = steps.iter().filter(|s| s.index >= fr.first_step && s.index <= fr.last_step).collect();
            // Leave out the steps of a setup flow it started from: those are its precondition.
            let own: Vec<&StepRecord> =
                range.iter().copied().filter(|s| s.flow.as_deref().is_some_and(|f| f.contains(fr.name.as_str()))).collect();
            let st = if own.is_empty() { range } else { own };
            let name = st.iter().find_map(|s| s.flow.clone()).unwrap_or_else(|| fr.name.clone());
            groups.push((name, fr.case.clone(), fr.file.clone(), fr.variant.clone(), st, fr.attempt));
        }
    }

    let mut out: Vec<Exec> = vec![];
    for (name, case, file, variant, st, attempt) in groups {
        // Several devices: steps are named "<device> · <flow>".
        let (device, scenario) = match name.split_once(" · ") {
            Some((d, f)) if m.mode == "devices" => (d.to_string(), f.to_string()),
            _ => (m.device.clone(), name.clone()),
        };
        let module = st.iter().find_map(|s| s.feature.clone()).or_else(|| m.feature.clone()).unwrap_or_else(|| "General".into());
        let key = match (&case.id, file.is_empty()) {
            (Some(id), _) => format!("id:{id}"),
            (None, false) => format!("file:{file}|{variant}"),
            (None, true) => format!("name:{module}|{scenario}"),
        };
        let key = if m.mode == "devices" { format!("{key}|{device}") } else { key };
        let idx: std::collections::BTreeSet<usize> = st.iter().map(|s| s.index).collect();
        let found: Vec<&Finding> = run.data.findings.iter().filter(|f| f.step.is_some_and(|i| idx.contains(&i))).collect();
        let failed = st.iter().find(|s| s.status == StepStatus::Failed);
        let mut status = match failed {
            Some(_) => "Fail",
            None if !st.is_empty() && st.iter().all(|s| s.status == StepStatus::Skipped) => "Blocked",
            None => "Pass",
        };
        let mut actual = match failed {
            Some(f) => {
                // The list of what was on screen is for repairing the flow, not for this sheet.
                let err = f.error.clone().unwrap_or_default();
                let err = err.split(". Visible:").next().unwrap_or_default().to_string();
                format!("Failed at step {} ({}): {}", f.index, f.action, crate::util::truncate(&err, 600))
            }
            None if status == "Blocked" => "Not run: an earlier step or its setup failed.".into(),
            None => "As expected.".into(),
        };
        // A retry that passed after a failure on another device (split runs).
        if attempt > 1 {
            if let Some(prev) = out.iter().position(|e| e.key == key) {
                let earlier = out.remove(prev);
                if status == "Pass" && earlier.status == "Fail" {
                    status = "Flaky";
                    actual = format!("Failed once, then passed when run again. First attempt: {}", earlier.actual);
                }
            }
        }
        if !found.is_empty() {
            actual.push_str("\nIssues found:");
            for f in &found {
                actual.push_str(&format!("\n- {} ({}): {}", f.id, f.severity.as_str(), f.title));
            }
        }
        let image = |p: &str| p.ends_with(".jpg") || p.ends_with(".png");
        let evidence = failed
            .and_then(|f| f.screenshot.clone().map(|p| (p, format!("Screenshot of step {}", f.index))))
            .or_else(|| {
                found.iter().find_map(|f| f.evidence.iter().find(|e| image(e)).map(|p| (p.clone(), format!("Screenshot ({})", f.id))))
            })
            .or_else(|| st.iter().rev().find_map(|s| s.screenshot.clone().map(|p| (p, format!("Screenshot of step {}", s.index)))))
            .or_else(|| found.iter().find_map(|f| f.backend.as_ref().map(|b| (b.request_file.clone(), format!("API log ({})", f.id)))));
        out.push(Exec {
            key,
            module,
            scenario,
            case,
            steps: st,
            status,
            actual,
            defects: found.iter().map(|f| f.id.clone()).collect(),
            evidence,
            device,
            run,
        });
    }
    out
}

/// Test case ids graphene gave, kept in `.graphene/test-cases.json` so a test case keeps its id across runs.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Ids {
    ids: BTreeMap<String, String>,
}

impl Ids {
    fn load(path: &Path) -> Ids {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// `OH` for "Order History", `AUT` for "Authentication", `TC` for nothing usable.
    fn prefix(module: &str) -> String {
        let words: Vec<&str> = module.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let p: String = match words.as_slice() {
            [] => "TC".into(),
            [one] => one.chars().take(3).collect(),
            many => many.iter().filter_map(|w| w.chars().next()).take(4).collect(),
        };
        p.to_ascii_uppercase()
    }

    /// The id of the test case `key`, given now if it has none. Ids flows set themselves (`taken`) are skipped.
    fn get(&mut self, key: &str, module: &str, taken: &HashSet<String>) -> String {
        if let Some(id) = self.ids.get(key) {
            return id.clone();
        }
        let prefix = Self::prefix(module);
        let mut n = self.ids.values().filter_map(|v| v.strip_prefix(&format!("{prefix}_"))?.parse::<u32>().ok()).max().unwrap_or(0);
        let id = loop {
            n += 1;
            let id = format!("{prefix}_{n:03}");
            if !taken.contains(&id) {
                break id;
            }
        };
        self.ids.insert(key.to_string(), id.clone());
        id
    }
}

fn sheets(runs: &[Run], base: &Path, ids: &mut Ids) -> Vec<Sheet> {
    let execs: Vec<Exec> = runs.iter().flat_map(executions).collect();
    // Ids in the order test cases first ran, so numbering follows the order they were written.
    let taken: HashSet<String> = execs.iter().filter_map(|e| e.case.id.clone()).collect();
    let mut id_of: HashMap<String, String> = HashMap::new();
    for e in execs.iter().rev() {
        let id = match &e.case.id {
            Some(id) => id.clone(),
            None => ids.get(&e.key, &e.module, &taken),
        };
        id_of.entry(e.key.clone()).or_insert(id);
    }

    let case_columns: &[(&str, f64)] = &[
        ("Test Case ID", 12.0),
        ("Module", 16.0),
        ("Scenario", 34.0),
        ("Pre-Condition", 30.0),
        ("Test Steps", 42.0),
        ("Expected Result", 38.0),
        ("Priority", 10.0),
        ("Status", 10.0),
        ("Actual Result", 42.0),
        ("Evidence", 22.0),
        ("Defects", 12.0),
        ("Executed On", 17.0),
        ("Device", 20.0),
        ("Earlier Results", 16.0),
    ];
    let mut cases = Sheet::new("Test Cases", case_columns);
    let mut history = Sheet::new(
        "Run History",
        &[
            ("Executed On", 17.0),
            ("Run", 26.0),
            ("Test Case ID", 12.0),
            ("Module", 16.0),
            ("Scenario", 34.0),
            ("Status", 10.0),
            ("Actual Result", 50.0),
            ("Evidence", 22.0),
            ("Device", 20.0),
        ],
    );

    let row_for = |e: &Exec, earlier: &str| -> Vec<Cell> {
        let steps: Vec<String> = e
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| match s.status {
                StepStatus::Failed => format!("{}. {}  ✘ failed", i + 1, s.action),
                StepStatus::Skipped => format!("{}. {}  (not run)", i + 1, s.action),
                StepStatus::Passed => format!("{}. {}", i + 1, s.action),
            })
            .collect();
        let expected = e.case.expected.clone().unwrap_or_else(|| {
            let checks: Vec<String> = e.steps.iter().filter_map(|s| expectation(&s.action)).collect();
            if checks.is_empty() { "The steps complete with no errors or crashes.".into() } else { checks.join("\n") }
        });
        vec![
            Cell::text(id_of.get(&e.key).cloned().unwrap_or_default()),
            Cell::text(&e.module),
            Cell::text(e.case.scenario.clone().unwrap_or_else(|| e.scenario.clone())),
            Cell::text(e.case.precondition.clone().unwrap_or_default()),
            Cell::text(steps.join("\n")),
            Cell::text(expected),
            Cell::text(e.case.priority.clone().unwrap_or_default()),
            Cell::text(e.status).styled(exec_style(e.status)),
            Cell::text(&e.actual),
            e.evidence.as_ref().map_or(Cell::empty(), |(p, what)| link(base, &e.run.dir, p, what)),
            Cell::text(e.defects.join(", ")),
            Cell::text(when(&e.run.data.meta.started_at)),
            Cell::text(&e.device),
            Cell::text(earlier),
        ]
    };

    // Test Cases: each test case once, with its latest result. Runs are newest first.
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut latest: Vec<(&Exec, Vec<&'static str>)> = vec![];
    for e in &execs {
        match seen.get(e.key.as_str()) {
            Some(&i) => latest[i].1.push(e.status),
            None => {
                seen.insert(&e.key, latest.len());
                latest.push((e, vec![]));
            }
        }
    }
    latest.sort_by(|a, b| id_of.get(&a.0.key).cmp(&id_of.get(&b.0.key)));
    for (e, earlier) in &latest {
        let earlier: Vec<&str> = earlier.iter().take(5).copied().collect();
        cases.rows.push(row_for(e, &earlier.join(", ")));
    }
    for e in &execs {
        history.rows.push(vec![
            Cell::text(when(&e.run.data.meta.started_at)),
            Cell::text(&e.run.data.meta.name),
            Cell::text(id_of.get(&e.key).cloned().unwrap_or_default()),
            Cell::text(&e.module),
            Cell::text(e.case.scenario.clone().unwrap_or_else(|| e.scenario.clone())),
            Cell::text(e.status).styled(exec_style(e.status)),
            Cell::text(&e.actual),
            e.evidence.as_ref().map_or(Cell::empty(), |(p, what)| link(base, &e.run.dir, p, what)),
            Cell::text(&e.device),
        ]);
    }

    let mut defects = Sheet::new(
        "Defects",
        &[
            ("Defect ID", 10.0),
            ("Test Case ID", 12.0),
            ("Module", 16.0),
            ("Summary", 40.0),
            ("Severity", 10.0),
            ("Status", 16.0),
            ("Owner", 10.0),
            ("Category", 13.0),
            ("Details", 50.0),
            ("Steps to Reproduce", 38.0),
            ("Fix Prompt", 45.0),
            ("API Call", 34.0),
            ("Evidence", 18.0),
            ("API Logs", 12.0),
            ("Found On", 17.0),
            ("Device", 20.0),
            ("Run", 24.0),
        ],
    );
    let mut summary = Sheet::new(
        "Runs",
        &[
            ("Executed On", 17.0),
            ("Run", 28.0),
            ("Module", 16.0),
            ("Platform", 9.0),
            ("Device", 22.0),
            ("OS", 10.0),
            ("App Version", 11.0),
            ("Status", 16.0),
            ("Test Cases", 9.0),
            ("Passed", 8.0),
            ("Failed", 8.0),
            ("Defects", 8.0),
            ("Critical + High", 9.0),
            ("New Defects", 9.0),
            ("Fixed Defects", 9.0),
            ("Minutes", 8.0),
            ("Since the Last Run", 50.0),
            ("Run Folder", 12.0),
        ],
    );
    let mut changes = Sheet::new(
        "Changes",
        &[("Executed On", 17.0), ("Run", 24.0), ("Compared With", 24.0), ("Change", 18.0), ("What", 60.0), ("Detail", 45.0)],
    );

    for run in runs {
        let m = &run.data.meta;
        let t = when(&m.started_at);
        let ex: Vec<&Exec> = execs.iter().filter(|e| std::ptr::eq(e.run, run)).collect();
        let passed = ex.iter().filter(|e| matches!(e.status, "Pass" | "Flaky")).count();
        let serious = run.data.findings.iter().filter(|f| f.severity <= Severity::High).count();
        summary.rows.push(vec![
            Cell::text(&t),
            Cell::text(&m.name),
            Cell::text(m.feature.clone().unwrap_or_default()),
            Cell::text(&m.platform),
            Cell::text(&m.device),
            Cell::text(&m.os_version),
            Cell::text(m.app_version.clone().unwrap_or_default()),
            Cell::text(m.status.replace('_', " ")).styled(status_style(&m.status)),
            Cell::num(ex.len() as f64),
            Cell::num(passed as f64),
            Cell::num((ex.len() - passed) as f64).styled(if ex.len() > passed { Style::Bad } else { Style::Plain }),
            Cell::num(run.data.findings.len() as f64),
            Cell::num(serious as f64).styled(if serious > 0 { Style::Bad } else { Style::Plain }),
            run.changes.as_ref().map_or(Cell::empty(), |c| Cell::num(c.new_findings.len() as f64)),
            run.changes.as_ref().map_or(Cell::empty(), |c| Cell::num(c.fixed_findings.len() as f64)),
            Cell::num((m.duration_ms as f64 / 6000.0).round() / 10.0),
            Cell::text(run.changes.as_ref().map(Changes::headline).unwrap_or_default()),
            Cell::link("Open", relative(base, &run.dir)),
        ]);

        let mut fs: Vec<&Finding> = run.data.findings.iter().collect();
        fs.sort_by_key(|f| (f.severity, f.id.clone()));
        for f in fs {
            let (state, state_style) = issue_status(f);
            let case = ex.iter().find(|e| e.defects.contains(&f.id));
            let shot = f.evidence.iter().find(|e| e.ends_with(".jpg") || e.ends_with(".png"));
            let mut details = f.description.clone();
            if let Some(st) = &f.stack_trace {
                details.push_str("\n\nStack trace:\n");
                details.push_str(&crate::util::truncate(st, 4000));
            }
            let repro: Vec<String> = f.repro.iter().enumerate().map(|(i, r)| format!("{}. {r}", i + 1)).collect();
            defects.rows.push(vec![
                Cell::text(&f.id),
                Cell::text(case.and_then(|e| id_of.get(&e.key).cloned()).unwrap_or_default()),
                Cell::text(case.map(|e| e.module.clone()).or_else(|| f.feature.clone()).unwrap_or_default()),
                Cell::text(&f.title),
                Cell::text(f.severity.as_str()).styled(severity_style(f.severity)),
                Cell::text(state).styled(state_style),
                Cell::text(f.owner.as_str()),
                Cell::text(f.category.as_str()),
                Cell::text(details),
                Cell::text(repro.join("\n")),
                Cell::text(f.fix_prompt.clone().unwrap_or_default()),
                Cell::text(
                    f.backend.as_ref().map(|b| format!("{} {} → {} ({} ms)", b.method, b.url, b.status, b.duration_ms)).unwrap_or_default(),
                ),
                shot.map_or(Cell::empty(), |s| link(base, &run.dir, s, "Screenshot")),
                f.backend.as_ref().map_or(Cell::empty(), |b| link(base, &run.dir, &b.request_file, "Request")),
                Cell::text(&t),
                Cell::text(case.map(|e| e.device.clone()).unwrap_or_else(|| m.device.clone())),
                Cell::text(&m.name),
            ]);
        }

        if let Some(c) = &run.changes {
            let mut add = |kind: &str, style: Style, what: String, detail: String| {
                changes.rows.push(vec![
                    Cell::text(&t),
                    Cell::text(&m.name),
                    Cell::text(&c.baseline_run),
                    Cell::text(kind).styled(style),
                    Cell::text(what),
                    Cell::text(detail),
                ]);
            };
            for f in &c.new_findings {
                add("New defect", Style::Bad, format!("{} {}", f.id, f.title), f.severity.clone());
            }
            for f in &c.fixed_findings {
                add("Fixed defect", Style::Good, format!("{} {}", f.id, f.title), f.severity.clone());
            }
            let flow_step = |flow: &Option<String>, action: &str| match flow {
                Some(fl) => format!("{fl}: {action}"),
                None => action.to_string(),
            };
            for s in &c.now_failing {
                add("Step now fails", Style::Bad, flow_step(&s.flow, &s.action), s.detail.clone().unwrap_or_default());
            }
            for s in &c.now_passing {
                add("Step now passes", Style::Good, flow_step(&s.flow, &s.action), s.detail.clone().unwrap_or_default());
            }
            for s in &c.slower {
                add(
                    "Slower",
                    Style::Warn,
                    s.what.clone(),
                    format!("{:.1} s → {:.1} s", s.before_ms as f64 / 1000.0, s.after_ms as f64 / 1000.0),
                );
            }
            for s in &c.screens {
                let mut d = vec![];
                if !s.added.is_empty() {
                    d.push(format!("added: {}", s.added.join(", ")));
                }
                if !s.removed.is_empty() {
                    d.push(format!("gone: {}", s.removed.join(", ")));
                }
                add("Screen changed", Style::Warn, format!("after {}", flow_step(&s.flow, &s.after_step)), d.join("\n"));
            }
            for a in &c.api {
                add(&format!("API {}", a.kind), Style::Warn, a.endpoint.clone(), a.detail.clone());
            }
            if let Some((a, b)) = c.memory_mb {
                add("Memory", Style::Warn, "App memory".into(), format!("{a:.0} MB → {b:.0} MB"));
            }
        }
    }
    vec![cases, defects, summary, history, changes]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::{Category, Owner};
    use crate::session::{FlowRun, RunMeta};

    #[test]
    fn links_are_relative_to_the_workbook() {
        let base = Path::new("/p/.graphene");
        assert_eq!(relative(base, Path::new("/p/.graphene/runs/r1/screenshots/1.jpg")), "runs/r1/screenshots/1.jpg");
        assert_eq!(relative(base, Path::new("/p/test-findings/r1")), "../test-findings/r1");
    }

    fn step(i: usize, flow: &str, action: &str, status: StepStatus) -> StepRecord {
        StepRecord {
            index: i,
            flow: Some(flow.into()),
            feature: Some("Check Out".into()),
            action: action.into(),
            status,
            duration_ms: 100,
            screenshot: (status == StepStatus::Failed).then(|| format!("screenshots/{i:03}.jpg")),
            screen: None,
            error: (status == StepStatus::Failed).then(|| "\"Pay\" not found".into()),
            findings: vec![],
            started_ms: 0,
            controls: vec![],
        }
    }

    #[test]
    fn each_flow_is_a_test_case_with_its_latest_result_and_a_stable_id() {
        let root = std::env::temp_dir().join(format!("graphene-workbook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cfg = Config { root: root.clone(), ..Config::default() };
        let save = |id: &str, part: bool, pay: StepStatus| {
            let dir = cfg.output_root().join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let steps = vec![
                step(1, "Add to cart", "Launch app", StepStatus::Passed),
                step(2, "Add to cart", "Verify \"Added\" is visible", StepStatus::Passed),
                step(3, "Pay", "Tap \"Pay\"", pay),
            ];
            let case = TestCase { id: Some("CO_100".into()), priority: Some("High".into()), ..TestCase::default() };
            let flow_runs = vec![
                FlowRun {
                    name: "Add to cart".into(),
                    file: "/p/flows/cart.yaml".into(),
                    first_step: 1,
                    last_step: 2,
                    attempt: 1,
                    ..FlowRun::default()
                },
                FlowRun {
                    name: "Pay".into(),
                    file: "/p/flows/pay.yaml".into(),
                    case,
                    first_step: 3,
                    last_step: 3,
                    attempt: 1,
                    ..FlowRun::default()
                },
            ];
            let mut f = Finding::new("Step failed: Tap \"Pay\"", Severity::High, Category::Functional, Owner::Client, "d");
            f.id = "GF-001".into();
            f.step = Some(3);
            let findings = if pay == StepStatus::Failed { vec![f] } else { vec![] };
            let meta =
                RunMeta { run_id: id.into(), name: "Checkout".into(), status: "failed".into(), part, flow_runs, ..RunMeta::default() };
            std::fs::write(dir.join("run.json"), serde_json::to_vec(&RunData { meta, steps, findings }).unwrap()).unwrap();
        };
        save("20261201-100000-checkout", false, StepStatus::Passed);
        save("20261202-100000-checkout", false, StepStatus::Failed);
        save("20261202-100001-checkout-pixel", true, StepStatus::Failed);

        let path = update(&cfg).unwrap().unwrap();
        assert_eq!(path, root.join(".graphene/results.xlsx"));
        assert!(root.join(".graphene/.gitignore").is_file(), "the workbook's folder is hidden from git");
        let runs = load_runs(&cfg.output_root());
        assert_eq!(runs.len(), 2, "the device part of a combined run is left out");

        let mut ids = Ids::load(&root.join(".graphene/test-cases.json"));
        let sh = sheets(&runs, &root.join(".graphene"), &mut ids);
        let text = |c: &Cell| match &c.value {
            crate::xlsx::Value::Text(t) | crate::xlsx::Value::Link(t, _) => t.clone(),
            _ => String::new(),
        };
        let cases = &sh[0];
        assert_eq!(cases.name, "Test Cases");
        assert_eq!(cases.rows.len(), 2, "each test case once");
        let row = |id: &str| cases.rows.iter().find(|r| text(&r[0]) == id).unwrap_or_else(|| panic!("no {id}"));
        let cart = row("CO_001");
        assert_eq!(text(&cart[2]), "Add to cart");
        assert_eq!(text(&cart[4]), "1. Launch app\n2. Verify \"Added\" is visible");
        assert_eq!(text(&cart[5]), "\"Added\" is shown");
        assert_eq!(text(&cart[7]), "Pass");
        let pay = row("CO_100");
        assert_eq!(text(&pay[6]), "High");
        assert_eq!(text(&pay[7]), "Fail");
        assert!(text(&pay[8]).starts_with("Failed at step 3 (Tap \"Pay\"): \"Pay\" not found") && text(&pay[8]).contains("GF-001"));
        assert_eq!(text(&pay[9]), "Screenshot of step 3");
        assert_eq!(text(&pay[10]), "GF-001");
        assert_eq!(text(&pay[13]), "Pass", "the earlier result");
        assert_eq!(text(&sh[1].rows[0][1]), "CO_100", "the defect names its test case");
        assert_eq!(sh[3].rows.len(), 4, "run history: every execution");
        // The id graphene gave stays with the test case.
        assert_eq!(
            Ids::load(&root.join(".graphene/test-cases.json")).ids.get("file:/p/flows/cart.yaml|").map(String::as_str),
            Some("CO_001")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn id_prefixes_come_from_the_module() {
        assert_eq!(Ids::prefix("Order History"), "OH");
        assert_eq!(Ids::prefix("Authentication"), "AUT");
        assert_eq!(Ids::prefix(""), "TC");
    }

    #[test]
    fn issue_states() {
        let mut f = Finding::new("t", Severity::High, Category::Functional, Owner::Client, "d");
        assert_eq!(issue_status(&f).0, "Open");
        f.regression = true;
        assert_eq!(issue_status(&f).0, "New since the last run");
        f.verification = Some(crate::findings::Verification { status: "verified".into(), run: "r".into(), at: "now".into() });
        assert_eq!(issue_status(&f).0, "Fixed (verified)");
    }
}
