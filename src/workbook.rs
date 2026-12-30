//! The results workbook (`graphene-results.xlsx`): every run in one place, laid out like a test-case sheet and
//! rebuilt from the runs' `run.json` after each run. Sheets: Test Cases (each flow once, with its latest result and
//! evidence), Defects, Runs, Run History (every execution) and Changes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::compare::{self, Changes};
use crate::config::Config;
use crate::findings::{Finding, Severity, issue_key};
use crate::flow::TestCase;
use crate::session::{RunData, StepRecord, StepStatus};
use crate::xlsx::{Cell, Picture, Sheet, Style};

/// Runs kept in the workbook, newest first; older runs stay in their folders.
const MAX_RUNS: usize = 300;
/// Run History rows (newest first) that show their screenshot; older rows link to it, which keeps the workbook small.
const HISTORY_PICTURES: usize = 100;
/// Longest edge, in pixels, of a screenshot copied into the workbook: about twice its shown size, so it stays sharp
/// on high-resolution screens. The full-size file is a click away.
const PICTURE_EDGE: u32 = 480;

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
    // The ids stay in `.graphene/` wherever the workbook is; earlier versions kept them next to it.
    let ws = cfg.root.join(crate::config::WORKSPACE);
    let ids_file = ws.join("test-cases.json");
    let mut ids = if ids_file.is_file() { Ids::load(&ids_file) } else { Ids::load(&base.join("test-cases.json")) };
    let sheets = sheets(&runs, &base, &mut ids);
    crate::xlsx::write(&path, &sheets)?;
    crate::config::ensure_workspace_dir(&ws);
    std::fs::write(&ids_file, serde_json::to_vec_pretty(&ids)?)?;
    keep_out_of_git(cfg, &path);
    // The copy where the workbook used to be is out of date from now on.
    let old = cfg.resolve(crate::config::OLD_WORKBOOK);
    if old != path && old.is_file() {
        let _ = std::fs::remove_file(old);
    }
    Ok(Some(path))
}

/// List the workbook, and the lock files Excel and LibreOffice put next to it while it is open, in this clone's
/// `.git/info/exclude`, so it can sit in plain view without showing in `git status`. Nothing is listed when git
/// already ignores the workbook (it is in `.graphene/`, say) or tracks it (the team commits it).
fn keep_out_of_git(cfg: &Config, path: &Path) {
    let root = absolute(&cfg.root);
    let Ok(rel) = absolute(path).strip_prefix(&root).map(Path::to_path_buf) else { return };
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .arg(&rel)
            // (Not graphene's own input: the MCP server is waiting on it, and on Windows git would then never start.)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if git(&["check-ignore", "-q", "--"]) || git(&["ls-files", "--error-unmatch", "--"]) {
        return;
    }
    let name = rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let dir = rel.parent().map(|d| d.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    let at = |f: String| if dir.is_empty() { f } else { format!("{dir}/{f}") };
    let files = [at(name.clone()), at(format!("~${name}")), at(format!(".~lock.{name}#"))];
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let _ = crate::util::git_exclude(&root, &files, "graphene");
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

/// A file of a run (relative to its folder, or absolute) as an absolute path.
fn run_file(run_dir: &Path, file: &str) -> PathBuf {
    let p = Path::new(file);
    if p.is_absolute() { p.to_path_buf() } else { run_dir.join(p) }
}

/// A file of a run as a link from the workbook's folder.
fn link(base: &Path, run_dir: &Path, file: &str, text: &str) -> Cell {
    Cell::link(text, relative(base, &run_file(run_dir, file)))
}

fn is_image(file: &str) -> bool {
    let f = file.to_ascii_lowercase();
    f.ends_with(".jpg") || f.ends_with(".jpeg") || f.ends_with(".png")
}

/// Small JPEG copies of screenshots, for showing them in the workbook's cells.
struct Thumbs(HashMap<PathBuf, (Arc<Vec<u8>>, u32, u32)>);

impl Thumbs {
    /// Copies of the image files among `files`, made several at a time. Files that cannot be read are left out.
    fn make(files: Vec<PathBuf>) -> Thumbs {
        let files: Vec<PathBuf> = files.into_iter().collect::<HashSet<_>>().into_iter().collect();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
        let chunk = files.len().div_ceil(threads).max(1);
        let made = std::thread::scope(|s| {
            let jobs: Vec<_> = files
                .chunks(chunk)
                .map(|part| {
                    s.spawn(move || {
                        part.iter()
                            .filter_map(|f| {
                                let (jpeg, w, h) = crate::evidence::to_jpeg(f, PICTURE_EDGE, 75).ok()?;
                                Some((f.clone(), (Arc::new(jpeg), w, h)))
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
        });
        Thumbs(made)
    }

    /// The screenshot `file` of a run shown in the cell, opening the full-size file when clicked; a link to it when
    /// there is no copy (not an image, or not readable).
    fn cell(&self, base: &Path, run_dir: &Path, file: &str, what: &str) -> Cell {
        let abs = run_file(run_dir, file);
        match self.0.get(&abs) {
            Some((jpeg, w, h)) => Cell::picture(Picture {
                jpeg: jpeg.clone(),
                width: *w,
                height: *h,
                link: Some(relative(base, &abs)),
                alt: what.to_string(),
            }),
            None => link(base, run_dir, file, what),
        }
    }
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
    /// The flow file (absolute), when it ran from one.
    file: String,
    run: &'a Run,
}

/// One test case of a run as the workbook reports it: what the per-test-case result files (flowreport.rs) are
/// built from, so they say the same as the Test Cases sheet.
pub struct CaseResult {
    /// Its Test Case ID, when it has one (set in the flow, or given by graphene in `.graphene/test-cases.json`).
    pub id: Option<String>,
    pub module: String,
    pub scenario: String,
    pub case: TestCase,
    /// Pass, Fail, Flaky or Blocked.
    pub status: &'static str,
    /// The Actual Result: what went wrong, in a sentence, or "As expected."
    pub actual: String,
    pub defects: Vec<String>,
    /// File (relative to the run folder, or absolute) and what it shows.
    pub evidence: Option<(String, String)>,
    pub device: String,
    pub file: String,
    /// Its steps' run step numbers, in order (setup steps left out).
    pub steps: Vec<usize>,
}

/// The test cases of the run in `dir`, as the workbook reports them.
pub fn case_results(cfg: &Config, dir: &Path, data: &RunData) -> Vec<CaseResult> {
    let ids = Ids::load(&cfg.root.join(crate::config::WORKSPACE).join("test-cases.json"));
    let run = Run { dir: dir.to_path_buf(), data: data.clone(), changes: None };
    executions(&run)
        .into_iter()
        .map(|e| CaseResult {
            id: e.case.id.clone().or_else(|| ids.ids.get(&e.key).cloned()),
            module: e.module,
            scenario: e.scenario,
            case: e.case,
            status: e.status,
            actual: e.actual,
            defects: e.defects,
            evidence: e.evidence,
            device: e.device,
            file: e.file,
            steps: e.steps.iter().map(|s| s.index).collect(),
        })
        .collect()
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

/// A step as people read it: `Tap contains="Pay"` → `Tap "Pay"`, `Tap class=Switch [1]` → `Tap Switch #2`.
fn plain_action(action: &str) -> String {
    use std::sync::LazyLock;
    static QUOTED: LazyLock<regex_lite::Regex> = LazyLock::new(|| regex_lite::Regex::new(r#"\b(?:text|desc|contains)="([^"]*)""#).unwrap());
    static ID: LazyLock<regex_lite::Regex> = LazyLock::new(|| regex_lite::Regex::new(r#"\bid=([^\s"]+)"#).unwrap());
    static CLASS: LazyLock<regex_lite::Regex> = LazyLock::new(|| regex_lite::Regex::new(r"\bclass=(\S+)").unwrap());
    static NTH: LazyLock<regex_lite::Regex> = LazyLock::new(|| regex_lite::Regex::new(r" \[(\d+)\]").unwrap());
    static POINT: LazyLock<regex_lite::Regex> = LazyLock::new(|| regex_lite::Regex::new(r"\bpoint\(([^)]*)\)").unwrap());
    let a = QUOTED.replace_all(action, "\"$1\"");
    let a = ID.replace_all(&a, "\"$1\"");
    let a = CLASS.replace_all(&a, "$1");
    let a = NTH.replace_all(&a, |c: &regex_lite::Captures| format!(" #{}", c[1].parse::<usize>().unwrap_or(0) + 1));
    POINT.replace_all(&a, "the point at $1").into_owned()
}

/// What went wrong in a failed step, in a sentence: `"Payment Failed" was shown.`
fn plain_failure(action: &str, error: &str) -> String {
    let (error, visible) = error.split_once(" Visible:").unwrap_or((error, ""));
    let error = error.trim().trim_end_matches('.');
    let secs = |ms: &str| ms.trim().parse::<u64>().map(|ms| format!("{} s", ms.div_ceil(1000))).unwrap_or_else(|_| format!("{ms} ms"));
    if let Some((what, _)) = error.split_once(" is still visible") {
        let what = plain_action(what);
        // The text it matched and the two lines after it: the message and its reason.
        let lines: Vec<&str> = visible.split("\", \"").map(|t| t.trim().trim_matches('"')).filter(|t| !t.is_empty()).collect();
        let needle = what.trim_matches('"').to_lowercase();
        return match lines.iter().position(|t| t.to_lowercase().contains(&needle)) {
            Some(i) => {
                let said: Vec<String> = lines[i..].iter().take(3).map(|t| format!("\"{t}\"")).collect();
                format!("{what} was shown. The screen said: {}.", said.join(" · "))
            }
            None => format!("{what} was shown."),
        };
    }
    if let Some((what, rest)) = error.split_once(crate::session::NOT_FOUND_WITHIN) {
        let near = [crate::session::DID_YOU_MEAN, crate::session::OTHER_VALUE]
            .iter()
            .find_map(|w| rest.split_once(&format!(". {w}")).map(|(r, n)| (r, format!(" {w}{n}"))));
        let (rest, near) = near.unwrap_or((rest, String::new()));
        let wait = secs(rest.trim_end_matches('.').trim_end_matches(" ms"));
        let what = plain_action(what);
        return if action.starts_with("Verify") || action.starts_with("Wait") {
            format!("{what} did not appear (waited {wait}).{near}")
        } else {
            format!("{what} was not on the screen (waited {wait}), so this step could not be done.{near}")
        };
    }
    if error.starts_with("text recognition failed") {
        return "The text on the screen could not be read (text recognition failed), so the keys could not be found.".into();
    }
    let first = error.lines().next().unwrap_or_default();
    format!("{}: {}", plain_action(action), crate::util::truncate(first, 300))
}

/// The server's own words in an API finding's title (`… : "Account does not exist"`), and the call.
fn server_said(f: &Finding) -> Option<String> {
    let b = f.backend.as_ref()?;
    let msg = f.title.rsplit_once(": \"").map(|(_, m)| m.trim_end_matches('"').to_string());
    let path = crate::compare::endpoint(&b.url);
    let call = path.split('/').skip(1).collect::<Vec<_>>().join("/");
    Some(match msg {
        Some(m) => format!("The server replied \"{m}\" ({} /{call}, HTTP {}).", b.method, b.status),
        None => format!("{}: {} /{call} (HTTP {}).", f.title.split(':').next().unwrap_or(&f.title), b.method, b.status),
    })
}

/// A flow's steps in a run: (name, test-case fields, file, variant, steps, attempt, device when known).
type Group<'a> = (String, TestCase, String, String, Vec<&'a StepRecord>, u32, String);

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
                _ => groups.push((name, TestCase::default(), String::new(), String::new(), vec![s], 1, String::new())),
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
            groups.push((name, fr.case.clone(), fr.file.clone(), fr.variant.clone(), st, fr.attempt, fr.device.clone()));
        }
    }

    let mut out: Vec<Exec> = vec![];
    for (name, case, file, variant, st, attempt, ran_on) in groups {
        // Several devices: steps are named "<device> · <flow>"; a split run knows which device ran each flow.
        let (device, scenario) = match name.split_once(" · ") {
            Some((d, f)) if m.mode == "devices" => (d.to_string(), f.to_string()),
            _ if !ran_on.is_empty() => (ran_on, name.clone()),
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
        let found: Vec<&Finding> = run.data.findings.iter().filter(|f| f.steps().any(|i| idx.contains(&i))).collect();
        let failed = st.iter().position(|s| s.status == StepStatus::Failed).map(|i| (i + 1, st[i]));
        // (A session's name also stands for the steps without a flow.)
        let cut_off = file.is_empty() && m.unfinished.contains(&name);
        // (The run failed for these: so did the test case they were found in.)
        let serious = found.iter().any(|f| f.severity <= Severity::High);
        let mut status = match failed {
            Some(_) => "Fail",
            None if !st.is_empty() && st.iter().all(|s| s.status == StepStatus::Skipped) => "Blocked",
            None if cut_off => "Blocked",
            None if serious => "Fail",
            None => "Pass",
        };
        let mut actual = match failed {
            Some((n, f)) => format!("Step {n} failed: {}", plain_failure(&f.action, f.error.as_deref().unwrap_or_default())),
            None if cut_off => "Not finished: the run was stopped before its end.".into(),
            None if status == "Blocked" => "Not run: an earlier step or its setup failed.".into(),
            None if serious => "Every step passed, but a serious issue was found.".into(),
            None => "As expected.".into(),
        };
        // What the server said explains most failures; the rest of the issues are in the Defects sheet.
        for line in found.iter().filter_map(|f| server_said(f)).take(2) {
            actual.push('\n');
            actual.push_str(&line);
        }
        // A retry that passed after a failure on another device (split runs).
        if attempt > 1 {
            if let Some(prev) = out.iter().position(|e| e.key == key) {
                let earlier = out.remove(prev);
                if status == "Pass" && earlier.status == "Fail" {
                    status = "Flaky";
                    let first = earlier.actual.lines().next().unwrap_or_default();
                    actual = format!("Failed once, then passed when run again. First attempt: {first}");
                }
            }
        }
        let others: Vec<&&Finding> = found.iter().filter(|f| f.backend.is_none() && !f.title.starts_with("Step failed")).collect();
        for f in others.iter().filter(|f| f.severity <= Severity::High) {
            actual.push_str(&format!("\nAlso found: {} ({}).", f.title, f.severity.as_str()));
        }
        let minor: Vec<String> = [Severity::Medium, Severity::Low, Severity::Info]
            .iter()
            .filter_map(|sev| {
                let n = others.iter().filter(|f| f.severity == *sev).count();
                (n > 0).then(|| format!("{n} {}", sev.as_str()))
            })
            .collect();
        if !minor.is_empty() {
            actual.push_str(&format!("\nOther issues on these screens: {} (see the Defects sheet).", minor.join(", ")));
        }
        // The picture that shows the result: the failed step's screen, or else the last screen the test case saved
        // (its end screen, or a `screenshot` step the flow asked for). Issue pictures, often of an early screen,
        // only when the steps saved none. Steps are numbered within the test case.
        let shot = |(n, s): (usize, &&StepRecord)| s.screenshot.clone().map(|p| (p, format!("Screenshot of step {}", n + 1)));
        let evidence = failed
            .and_then(|(n, f)| shot((n - 1, &f)))
            .or_else(|| st.iter().enumerate().rev().find_map(shot))
            .or_else(|| {
                found.iter().find_map(|f| f.evidence.iter().find(|e| is_image(e)).map(|p| (p.clone(), format!("Screenshot: {}", f.title))))
            })
            .or_else(|| found.iter().find_map(|f| f.backend.as_ref().map(|b| (b.request_file.clone(), "API log".into()))));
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
            file,
            run,
        });
    }
    out.extend(not_started(run));
    out
}

/// The test cases of a run that could not be run at all.
fn not_started(run: &Run) -> Vec<Exec<'_>> {
    let m = &run.data.meta;
    m.not_started
        .iter()
        .map(|t| Exec {
            key: format!("file:{}|", t.file),
            module: m.feature.clone().unwrap_or_else(|| "General".into()),
            scenario: t.name.clone(),
            case: TestCase::default(),
            steps: vec![],
            status: "Blocked",
            actual: format!("Could not be run: {}", t.error),
            defects: vec![],
            evidence: None,
            device: m.device.clone(),
            file: t.file.clone(),
            run,
        })
        .collect()
}

/// Test case ids graphene gave, kept in `.graphene/test-cases.json` so a test case keeps its id across runs.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Ids {
    ids: BTreeMap<String, String>,
    /// `BUG-001` by what makes an issue the same one. A run numbers its findings from GF-001 again.
    #[serde(default)]
    defects: BTreeMap<String, String>,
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

    /// The id of an issue, the same in every run that finds it.
    fn defect(&mut self, key: &str) -> String {
        if let Some(id) = self.defects.get(key) {
            return id.clone();
        }
        let n = self.defects.values().filter_map(|v| v.strip_prefix("BUG-")?.parse::<u32>().ok()).max().unwrap_or(0) + 1;
        let id = format!("BUG-{n:03}");
        self.defects.insert(key.to_string(), id.clone());
        id
    }
}

fn sheets(runs: &[Run], base: &Path, ids: &mut Ids) -> Vec<Sheet> {
    let execs: Vec<Exec> = runs.iter().flat_map(executions).collect();

    // The screenshots shown in cells: each test case's latest one, the newest Run History rows' and those of the
    // issues on the Defects sheet (each issue as its newest run found it).
    let mut shown: Vec<PathBuf> = vec![];
    let mut first = HashSet::new();
    for (i, e) in execs.iter().enumerate() {
        if first.insert(e.key.as_str()) || i < HISTORY_PICTURES {
            shown.extend(e.evidence.iter().filter(|(p, _)| is_image(p)).map(|(p, _)| run_file(&e.run.dir, p)));
        }
    }
    let mut keys = HashSet::new();
    for run in runs {
        let new: HashSet<String> = run.data.findings.iter().map(issue_key).filter(|k| !keys.contains(k)).collect();
        for f in run.data.findings.iter().filter(|f| new.contains(&issue_key(f))) {
            shown.extend(f.evidence.iter().find(|e| is_image(e)).map(|p| run_file(&run.dir, p)));
        }
        keys.extend(new);
    }
    let thumbs = Thumbs::make(shown);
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

    // (Numbered as they were found: the oldest run first.)
    for run in runs.iter().rev() {
        for f in &run.data.findings {
            ids.defect(&issue_key(f));
        }
    }
    let bug = |f: &Finding| ids.defects.get(&issue_key(f)).cloned().unwrap_or_default();
    let bugs = |e: &Exec| -> String {
        let mut all: Vec<String> = vec![];
        for id in &e.defects {
            let b = e.run.data.findings.iter().find(|f| f.id == *id).map(bug).unwrap_or_default();
            if !b.is_empty() && !all.contains(&b) {
                all.push(b);
            }
        }
        all.join(", ")
    };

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
        ("Expected Result Confirmed", 34.0),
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
                StepStatus::Failed => format!("{}. {}  ✘ failed", i + 1, plain_action(&s.action)),
                StepStatus::Skipped => format!("{}. {}  (not run)", i + 1, plain_action(&s.action)),
                StepStatus::Passed => format!("{}. {}", i + 1, plain_action(&s.action)),
            })
            .collect();
        let expected = e.case.expected.clone().unwrap_or_else(|| {
            let checks: Vec<String> = e.steps.iter().filter_map(|s| expectation(&plain_action(&s.action))).collect();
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
            e.evidence.as_ref().map_or(Cell::empty(), |(p, what)| thumbs.cell(base, &e.run.dir, p, what)),
            Cell::text(bugs(e)),
            Cell::text(when(&e.run.data.meta.started_at)),
            Cell::text(&e.device),
            Cell::text(earlier),
            e.case
                .basis
                .as_ref()
                .filter(|b| b.ruled())
                .map_or(Cell::empty(), |b| Cell::text(b.text()).styled(if b.confirmed { Style::Good } else { Style::Warn })),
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
    for (i, e) in execs.iter().enumerate() {
        let evidence = |(p, what): &(String, String)| {
            if i < HISTORY_PICTURES { thumbs.cell(base, &e.run.dir, p, what) } else { link(base, &e.run.dir, p, what) }
        };
        history.rows.push(vec![
            Cell::text(when(&e.run.data.meta.started_at)),
            Cell::text(&e.run.data.meta.name),
            Cell::text(id_of.get(&e.key).cloned().unwrap_or_default()),
            Cell::text(&e.module),
            Cell::text(e.case.scenario.clone().unwrap_or_else(|| e.scenario.clone())),
            Cell::text(e.status).styled(exec_style(e.status)),
            Cell::text(&e.actual),
            e.evidence.as_ref().map_or(Cell::empty(), evidence),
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
            ("Times Seen", 8.0),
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
            ("Number in the Run", 10.0),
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

    // Defects: each issue once, as its newest run found it, with the number of runs that found it.
    let mut times_seen: HashMap<String, usize> = HashMap::new();
    for run in runs {
        let keys: HashSet<String> = run.data.findings.iter().map(issue_key).collect();
        for k in keys {
            *times_seen.entry(k).or_default() += 1;
        }
    }
    let newest_run: HashMap<&str, &Run> = latest.iter().map(|(e, _)| (e.key.as_str(), e.run)).collect();
    let mut listed = HashSet::new();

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
            let key = issue_key(f);
            if !listed.insert(key.clone()) {
                continue;
            }
            let case = ex.iter().find(|e| e.defects.contains(&f.id));
            // Its test case ran again later and did not find it.
            let gone = case.and_then(|e| newest_run.get(e.key.as_str())).is_some_and(|r| !std::ptr::eq(*r, run));
            let (state, state_style) = if gone { ("Not seen in the latest run", Style::Good) } else { issue_status(f) };
            let shot = f.evidence.iter().find(|e| is_image(e));
            let mut details = f.description.clone();
            if let Some(st) = &f.stack_trace {
                details.push_str("\n\nStack trace:\n");
                details.push_str(&crate::util::truncate(st, 4000));
            }
            let repro: Vec<String> = f.repro.iter().enumerate().map(|(i, r)| format!("{}. {r}", i + 1)).collect();
            defects.rows.push(vec![
                Cell::text(bug(f)),
                Cell::text(case.and_then(|e| id_of.get(&e.key).cloned()).unwrap_or_default()),
                Cell::text(case.map(|e| e.module.clone()).or_else(|| f.feature.clone()).unwrap_or_default()),
                Cell::text(&f.title),
                Cell::text(f.severity.as_str()).styled(severity_style(f.severity)),
                Cell::text(state).styled(state_style),
                Cell::num(times_seen.get(&key).copied().unwrap_or(1) as f64),
                Cell::text(f.owner.as_str()),
                Cell::text(f.category.as_str()),
                Cell::text(details),
                Cell::text(repro.join("\n")),
                Cell::text(f.fix_prompt.clone().unwrap_or_default()),
                Cell::text(
                    f.backend.as_ref().map(|b| format!("{} {} → {} ({} ms)", b.method, b.url, b.status, b.duration_ms)).unwrap_or_default(),
                ),
                shot.map_or(Cell::empty(), |s| thumbs.cell(base, &run.dir, s, &format!("Screenshot: {}", f.title))),
                f.backend.as_ref().map_or(Cell::empty(), |b| link(base, &run.dir, &b.request_file, "Request")),
                Cell::text(&t),
                Cell::text(case.map(|e| e.device.clone()).unwrap_or_else(|| m.device.clone())),
                Cell::text(&m.name),
                Cell::text(&f.id),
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
            // (By its lasting id: the run it is from may be gone by now.)
            let called = |of: Option<&Run>, r: &crate::compare::FindingRef| {
                let f = of.and_then(|r2| r2.data.findings.iter().find(|f| f.id == r.id));
                format!("{} {}", f.map(bug).unwrap_or_default(), r.title).trim().to_string()
            };
            let before = runs.iter().find(|r| r.data.meta.run_id == c.baseline_run);
            for f in &c.new_findings {
                add("New defect", Style::Bad, called(Some(run), f), f.severity.clone());
            }
            for f in &c.fixed_findings {
                add("Fixed defect", Style::Good, called(before, f), f.severity.clone());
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
            error: (status == StepStatus::Failed).then(|| "\"Pay\" not found within 8000 ms. Visible: \"Home\"".into()),
            findings: vec![],
            started_ms: 0,
            controls: vec![],
            touched: vec![],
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
            if pay == StepStatus::Failed {
                std::fs::create_dir_all(dir.join("screenshots")).unwrap();
                image::RgbImage::new(40, 80).save(dir.join("screenshots/003.jpg")).unwrap();
            }
            let meta =
                RunMeta { run_id: id.into(), name: "Checkout".into(), status: "failed".into(), part, flow_runs, ..RunMeta::default() };
            std::fs::write(dir.join("run.json"), serde_json::to_vec(&RunData { meta, steps, findings }).unwrap()).unwrap();
        };
        save("20261201-100000-checkout", false, StepStatus::Passed);
        save("20261202-100000-checkout", false, StepStatus::Failed);
        save("20261202-100001-checkout-pixel", true, StepStatus::Failed);

        let path = update(&cfg).unwrap().unwrap();
        assert_eq!(path, root.join("graphene-results.xlsx"));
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
        assert_eq!(text(&pay[8]), "Step 1 failed: \"Pay\" was not on the screen (waited 8 s), so this step could not be done.");
        // The screenshot is in the workbook, and a click opens the full-size file.
        let crate::xlsx::Value::Picture(shot) = &pay[9].value else { panic!("no picture: {:?}", pay[9]) };
        assert_eq!((shot.alt.as_str(), shot.width, shot.height), ("Screenshot of step 1", 40, 80));
        assert_eq!(shot.link.as_deref(), Some("runs/20261202-100000-checkout/screenshots/003.jpg"));
        assert_eq!(text(&pay[10]), "BUG-001");
        assert_eq!((text(&sh[1].rows[0][0]), text(&sh[1].rows[0][18])), ("BUG-001".into(), "GF-001".into()));
        assert_eq!(text(&pay[13]), "Pass", "the earlier result");
        assert_eq!(text(&sh[1].rows[0][1]), "CO_100", "the defect names its test case");
        assert_eq!(sh[3].rows.len(), 4, "run history: every execution");
        // The id graphene gave stays with the test case.
        assert_eq!(
            Ids::load(&root.join(".graphene/test-cases.json")).ids.get("file:/p/flows/cart.yaml|").map(String::as_str),
            Some("CO_001")
        );

        // Found again by a later run: still one defect, seen in two runs.
        save("20261203-100000-checkout", false, StepStatus::Failed);
        let sh = sheets(&load_runs(&cfg.output_root()), &root.join(".graphene"), &mut ids);
        assert_eq!(sh[1].rows.len(), 1, "each defect once");
        assert!(matches!(sh[1].rows[0][6].value, crate::xlsx::Value::Number(n) if n == 2.0), "times seen");
        assert_eq!(text(&sh[1].rows[0][5]), "Open");
        // Its test case then passes: the defect is no longer seen.
        save("20261204-100000-checkout", false, StepStatus::Passed);
        let sh = sheets(&load_runs(&cfg.output_root()), &root.join(".graphene"), &mut ids);
        assert_eq!(text(&sh[1].rows[0][5]), "Not seen in the latest run");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_workbook_is_in_plain_view_and_out_of_git() {
        let root = std::env::temp_dir().join(format!("graphene-workbook-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".graphene")).unwrap();
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&root).args(args).output();
        if !git(&["init", "-q"]).is_ok_and(|o| o.status.success()) {
            return; // no git here
        }
        // A project from before: the workbook and its ids in `.graphene/`.
        std::fs::write(root.join(".graphene/results.xlsx"), b"old").unwrap();
        std::fs::write(root.join(".graphene/test-cases.json"), br#"{"ids":{"k":"CO_007"}}"#).unwrap();
        let cfg = Config { root: root.clone(), ..Config::default() };

        let path = update(&cfg).unwrap().unwrap();
        assert_eq!(path, root.join("graphene-results.xlsx"));
        assert!(path.is_file());
        assert!(!root.join(".graphene/results.xlsx").exists(), "the out-of-date copy is gone");
        assert_eq!(Ids::load(&root.join(".graphene/test-cases.json")).ids.get("k").map(String::as_str), Some("CO_007"));
        assert!(!root.join("test-cases.json").exists(), "the ids stay in .graphene/");
        for f in ["graphene-results.xlsx", "~$graphene-results.xlsx"] {
            assert!(git(&["check-ignore", "-q", f]).unwrap().status.success(), "{f} is ignored");
        }
        let status = git(&["status", "--porcelain", "--untracked-files=all"]).unwrap();
        assert!(status.stdout.is_empty(), "git status stays clean: {}", String::from_utf8_lossy(&status.stdout));
        // Rebuilding does not list it twice.
        update(&cfg).unwrap();
        let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
        assert_eq!(exclude.lines().filter(|l| *l == "/graphene-results.xlsx").count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_passed_test_case_shows_the_screen_it_ended_on() {
        // The flow's own screenshots: an early one, and the result it asked for at the end.
        let mut steps = vec![
            step(1, "Balance", "Launch app", StepStatus::Passed),
            step(2, "Balance", "Tap \"Check\"", StepStatus::Passed),
            step(3, "Balance", "Screenshot \"balance\"", StepStatus::Passed),
        ];
        steps[0].screenshot = Some("screenshots/001-evidence.jpg".into());
        steps[2].screenshot = Some("screenshots/003-balance.jpg".into());
        // An issue seen on the first screen.
        let mut f = Finding::new("Small touch target", Severity::Low, Category::Accessibility, Owner::Client, "d");
        f.id = "GF-001".into();
        f.step = Some(1);
        f.evidence = vec!["screenshots/001-evidence.jpg".into()];
        let flow_runs = vec![FlowRun {
            name: "Balance".into(),
            file: "/p/flows/balance.yaml".into(),
            first_step: 1,
            last_step: 3,
            attempt: 1,
            ..FlowRun::default()
        }];
        let meta = RunMeta { run_id: "r".into(), name: "Balance".into(), status: "passed".into(), flow_runs, ..RunMeta::default() };
        let run = Run { dir: PathBuf::from("/p/runs/r"), data: RunData { meta, steps, findings: vec![f] }, changes: None };
        let ex = executions(&run);
        assert_eq!(ex[0].status, "Pass");
        assert_eq!(
            ex[0].evidence,
            Some(("screenshots/003-balance.jpg".into(), "Screenshot of step 3".into())),
            "the end screen, not the issue's"
        );
    }

    #[test]
    fn a_test_that_was_cut_off_has_not_passed() {
        let step = |index: usize, flow: &str| -> StepRecord {
            let s = serde_json::json!({"index": index, "flow": flow, "action": "Tap \"Cart\"", "status": "passed", "duration_ms": 1, "findings": [], "started_ms": 1});
            serde_json::from_value(s).unwrap()
        };
        let steps = vec![step(1, "Search"), step(2, "Check out")];
        let meta = RunMeta { status: "error".into(), unfinished: vec!["Check out".into()], ..RunMeta::default() };
        let run = Run { dir: PathBuf::from("/p/runs/r"), data: RunData { meta, steps, findings: vec![] }, changes: None };
        let ex = executions(&run);
        assert_eq!((ex[0].status, ex[1].status), ("Pass", "Blocked"));
        assert!(ex[1].actual.contains("Not finished"), "{}", ex[1].actual);
    }

    #[test]
    fn results_read_as_sentences() {
        assert_eq!(plain_action("Tap contains=\"Pay ₹\""), "Tap \"Pay ₹\"");
        assert_eq!(plain_action("Tap class=Switch [1]"), "Tap Switch #2");
        assert_eq!(plain_action("Verify text=\"Done\" is visible"), "Verify \"Done\" is visible");
        assert_eq!(plain_action("Tap point(88%,61%)"), "Tap the point at 88%,61%");
        assert_eq!(
            plain_failure("Verify contains=\"Order failed\" is not visible", "contains=\"Order failed\" is still visible (at [1,2][3,4])"),
            "\"Order failed\" was shown."
        );
        assert_eq!(
            plain_failure(
                "Verify contains=\"Order failed\" is not visible",
                "contains=\"Order failed\" is still visible (at [1,2][3,4]). Visible: \"Details\", \"Order failed!\", \"Card expired\", \"₹10.00\", \"Retry\""
            ),
            "\"Order failed\" was shown. The screen said: \"Order failed!\" · \"Card expired\" · \"₹10.00\"."
        );
        assert_eq!(
            plain_failure("Verify text=\"Welcome\" is visible", "text=\"Welcome\" not found within 45000 ms. Visible: \"Home\""),
            "\"Welcome\" did not appear (waited 45 s)."
        );
        assert_eq!(
            plain_failure(
                "Tap \"Add to bag\"",
                "\"Add to bag\" not found within 8000 ms. Did you mean \"Add to cart\"? Visible: \"Add to cart\", \"Search\""
            ),
            "\"Add to bag\" was not on the screen (waited 8 s), so this step could not be done. Did you mean \"Add to cart\"?"
        );
        let mut f = Finding::new(
            "API reported a failure (200): POST /v1/orders/{id}: \"Card declined\"",
            Severity::Medium,
            Category::Api,
            Owner::Backend,
            "d",
        );
        f.backend = Some(crate::findings::BackendEvidence {
            method: "POST".into(),
            url: "https://api.example.com/v1/orders/Qx7rT2kLm9pZa4WbN8cVd3Ye".into(),
            status: 200,
            duration_ms: 90,
            request_file: String::new(),
            response_file: String::new(),
            curl_file: String::new(),
            request_excerpt: String::new(),
            response_excerpt: String::new(),
        });
        assert_eq!(server_said(&f).unwrap(), "The server replied \"Card declined\" (POST /v1/orders/{id}, HTTP 200).");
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
