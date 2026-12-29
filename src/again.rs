//! How each test went when it last ran, and so what `graphene run --failed` runs again: the tests that have not passed
//! since they failed, whichever runs that was in.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::config::Config;
use crate::flow::{self, Saved};
use crate::session::{FlowRun, RunData};

/// How far back is looked. (A test that did not run in so many runs has no result worth going by.)
const MAX_RUNS: usize = 300;

#[derive(Debug, Clone, PartialEq)]
pub enum How {
    Passed,
    Failed,
    /// Its setup, or a test it needs, had failed.
    NotRun,
    /// It could not be read or started.
    Broken,
}

/// The newest result of a test.
#[derive(Debug, Clone)]
pub struct Last {
    pub how: How,
    /// The device settings (`--variants`) it failed with; empty for the device as it was.
    pub variants: BTreeSet<String>,
    /// The devices it failed on, in a run on several.
    pub devices: BTreeSet<String>,
    /// When, as in `run.json`.
    pub at: String,
}

fn real(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// What one run says of each test in it.
fn of_run(cfg: &Config, saved: &[Saved], data: &RunData) -> BTreeMap<PathBuf, Last> {
    let new = |how| Last { how, variants: BTreeSet::new(), devices: BTreeSet::new(), at: data.meta.started_at.clone() };
    // (A project that was moved or copied has the paths of its old folder in its runs: there it is the test of that name.)
    let here = |file: &str, name: &str| {
        let f = real(Path::new(file));
        let of_name = |t: &&Saved| t.name == name && t.path.file_name() == f.file_name();
        if f.starts_with(&cfg.root) { f } else { saved.iter().find(of_name).map_or(f, |t| real(&t.path)) }
    };
    let mut out: BTreeMap<PathBuf, Last> = BTreeMap::new();
    let runs = &data.meta.flow_runs;
    for r in runs {
        // (A failed flow that was run again counts as it went then.)
        let same = |x: &&FlowRun| x.file == r.file && x.variant == r.variant;
        if r.attempt < runs.iter().filter(same).map(|x| x.attempt).max().unwrap_or(1) {
            continue;
        }
        let last = out.entry(here(&r.file, &r.name)).or_insert_with(|| new(How::Passed));
        if !r.passed {
            last.how = How::Failed;
            last.variants.insert(r.variant.clone());
            if !r.device.is_empty() {
                last.devices.insert(r.device.clone());
            }
        }
    }
    for name in data.not_run() {
        // ("Pay [dark]" for a test run with a device setting.)
        let is = |n: &str| name == n || !n.is_empty() && name.strip_prefix(n).is_some_and(|x| x.starts_with(" [") && x.ends_with(']'));
        let file = data.meta.sources.iter().find(|(n, _)| is(n)).map(|(n, f)| here(f, n));
        if let Some(f) = file.or_else(|| saved.iter().find(|t| is(&t.name)).map(|t| t.path.clone())) {
            out.entry(real(&f)).or_insert_with(|| new(How::NotRun));
        }
    }
    // (`flows/cart.yaml: what is wrong with it`, after the device's name in a run on several.)
    for e in &data.meta.errors {
        let file = e.split(": ").take(2).map(|p| cfg.root.join(p)).find(|p| p.is_file());
        if let Some(f) = file {
            out.entry(real(&f)).or_insert_with(|| new(How::Broken));
        }
    }
    out
}

/// The newest result of every test that has one, by its file.
pub fn results(cfg: &Config) -> BTreeMap<PathBuf, Last> {
    let saved = flow::saved(&cfg.resolve(&cfg.flows.dir));
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(cfg.output_root())
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.join("run.json").is_file()).collect())
        .unwrap_or_default();
    dirs.retain(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')));
    dirs.sort();
    let mut out = BTreeMap::new();
    for dir in dirs.iter().rev().take(MAX_RUNS) {
        let Ok(data) = RunData::load(dir) else { continue };
        // (A device's part of a run is in the combined one, and one that is still going has no results yet.)
        if data.meta.part || data.meta.status == "running" {
            continue;
        }
        for (file, last) in of_run(cfg, &saved, &data) {
            out.entry(file).or_insert(last);
        }
    }
    out.retain(|f, _| f.is_file());
    out
}

/// What `--failed` runs.
#[derive(Debug, Default)]
pub struct Again {
    pub files: Vec<PathBuf>,
    /// The device settings they failed with, when that was not only the device as it was.
    pub variants: Vec<String>,
    /// The tests, and why each is among them.
    pub list: Vec<(String, String)>,
}

/// The tests that did not pass when they last ran (of `among`, when there is such a choice), with the ones they need.
pub fn failed(cfg: &Config, among: Option<&[PathBuf]>) -> Result<Again> {
    let results = results(cfg);
    if results.is_empty() {
        bail!("no test has a result yet, so none is known to have failed. Run them first: graphene run all");
    }
    let among: Option<BTreeSet<PathBuf>> = among.map(|l| l.iter().map(|p| real(p)).collect());
    let mut again = Again::default();
    let mut variants = BTreeSet::new();
    let mut tests: Vec<Saved> = vec![];
    for (file, last) in results.iter().filter(|(f, l)| l.how != How::Passed && among.as_ref().is_none_or(|a| a.contains(*f))) {
        let test = flow::read_saved(file.clone());
        let mut why = match last.how {
            How::NotRun => "not run, as what it needs had failed".to_string(),
            How::Broken => "could not be run".into(),
            _ => "failed".into(),
        };
        let with: Vec<&str> = last.variants.iter().filter(|v| !v.is_empty()).map(String::as_str).collect();
        if !with.is_empty() {
            why += &format!(" with {}", with.join(", "));
        }
        if !last.devices.is_empty() {
            why += &format!(" on {}", last.devices.iter().cloned().collect::<Vec<_>>().join(", "));
        }
        variants.extend(last.variants.iter().cloned());
        again.list.push((test.stem.clone(), why));
        tests.push(test);
    }
    // What a test needs has to be done again for it, though it had passed: else it fails for that alone.
    let all = flow::saved(&cfg.resolve(&cfg.flows.dir));
    let mut i = 0;
    while i < tests.len() {
        let (needs, by) = (tests[i].needs.clone(), tests[i].stem.clone());
        for n in needs {
            if let Some(t) = all.iter().find(|t| t.is(&n)).filter(|_| !tests.iter().any(|t| t.is(&n))) {
                again.list.push((t.stem.clone(), format!("needed by {by}")));
                tests.push(t.clone());
            }
        }
        i += 1;
    }
    if variants.iter().any(|v| !v.is_empty()) {
        again.variants = variants.into_iter().map(|v| if v.is_empty() { "normal".into() } else { v }).collect();
    }
    again.files = tests.into_iter().map(|t| t.path).collect();
    Ok(again)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{RunMeta, StepRecord, StepStatus};

    fn project(name: &str, tests: &[(&str, &str)]) -> Config {
        let root = std::env::temp_dir().join(format!("graphene-again-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".graphene/flows")).unwrap();
        for (stem, more) in tests {
            let text = format!("name: \"The {stem}\"\nfeature: Shop\n{more}steps:\n  - launch\n");
            std::fs::write(root.join(format!(".graphene/flows/{stem}.yaml")), text).unwrap();
        }
        Config { root: root.canonicalize().unwrap(), ..Default::default() }
    }

    fn ran(cfg: &Config, stem: &str, passed: bool) -> FlowRun {
        let file = cfg.root.join(format!(".graphene/flows/{stem}.yaml")).display().to_string();
        FlowRun { name: format!("The {stem}"), file, passed, attempt: 1, ..Default::default() }
    }

    fn save(cfg: &Config, id: &str, meta: RunMeta, steps: Vec<StepRecord>) {
        let dir = cfg.output_root().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let meta =
            RunMeta { run_id: id.into(), status: if meta.status.is_empty() { "failed".into() } else { meta.status.clone() }, ..meta };
        std::fs::write(dir.join("run.json"), serde_json::to_vec(&RunData { meta, steps, findings: vec![] }).unwrap()).unwrap();
    }

    fn stems(a: &Again) -> Vec<&str> {
        a.list.iter().map(|(s, _)| s.as_str()).collect()
    }

    #[test]
    fn a_failed_test_is_run_again_until_it_passes() {
        let cfg = project("until", &[("cart", ""), ("pay", ""), ("search", ""), ("new", "")]);
        assert!(failed(&cfg, None).unwrap_err().to_string().contains("no test has a result yet"));
        let all = vec![ran(&cfg, "cart", false), ran(&cfg, "pay", false), ran(&cfg, "search", true)];
        save(&cfg, "20260101-100000-all", RunMeta { flow_runs: all, ..Default::default() }, vec![]);
        assert_eq!(stems(&failed(&cfg, None).unwrap()), ["cart", "pay"]);
        // One of them passes alone: the other is not forgotten.
        save(&cfg, "20260101-110000-cart", RunMeta { flow_runs: vec![ran(&cfg, "cart", true)], ..Default::default() }, vec![]);
        assert_eq!(stems(&failed(&cfg, None).unwrap()), ["pay"]);
        // Neither one device's part of a run nor a run that is still going says how a test went.
        let mine = || vec![ran(&cfg, "search", false)];
        save(&cfg, "20260101-120000-a", RunMeta { flow_runs: mine(), part: true, ..Default::default() }, vec![]);
        save(&cfg, "20260101-120001-b", RunMeta { flow_runs: mine(), status: "running".into(), ..Default::default() }, vec![]);
        assert_eq!(stems(&failed(&cfg, None).unwrap()), ["pay"]);
        // Among the ones asked for only.
        let other = [cfg.root.join(".graphene/flows/search.yaml")];
        assert!(failed(&cfg, Some(&other)).unwrap().files.is_empty());
        // In a copy of the project they are its own tests, not those of the folder the runs were made in.
        let copy = project("until-copy", &[("cart", ""), ("pay", "")]);
        let theirs = cfg.output_root().join("20260101-100000-all/run.json");
        std::fs::create_dir_all(copy.output_root().join("20260101-100000-all")).unwrap();
        std::fs::copy(theirs, copy.output_root().join("20260101-100000-all/run.json")).unwrap();
        let a = failed(&copy, None).unwrap();
        assert!(stems(&a) == ["cart", "pay"] && a.files.iter().all(|f| f.starts_with(&copy.root)), "{a:?}");
        let _ = std::fs::remove_dir_all(&copy.root);
        // A test that was deleted has no result.
        std::fs::remove_file(cfg.root.join(".graphene/flows/pay.yaml")).unwrap();
        assert!(failed(&cfg, None).unwrap().files.is_empty());
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn the_last_attempt_counts_and_settings_and_devices_are_kept() {
        let cfg = project("tries", &[("cart", ""), ("pay", ""), ("home", "")]);
        let again = |passed| FlowRun { attempt: 2, ..ran(&cfg, "cart", passed) };
        let dark = FlowRun { variant: "dark".into(), device: "Pixel".into(), ..ran(&cfg, "pay", false) };
        let runs = vec![ran(&cfg, "cart", false), again(true), ran(&cfg, "pay", true), dark, ran(&cfg, "home", false)];
        save(&cfg, "20260101-100000-all", RunMeta { flow_runs: runs, ..Default::default() }, vec![]);
        let a = failed(&cfg, None).unwrap();
        assert_eq!(a.list, [("home".into(), "failed".into()), ("pay".into(), "failed with dark on Pixel".into())]);
        assert_eq!(a.variants, ["normal", "dark"]);
        let only = failed(&cfg, Some(&[cfg.root.join(".graphene/flows/home.yaml")])).unwrap();
        assert!(only.variants.is_empty() && stems(&only) == ["home"]);
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn what_could_not_run_is_run_again_with_what_it_needs() {
        let cfg = project("needs", &[("open", ""), ("use", "needs: open\n"), ("close", "needs: [use]\n"), ("odd", "")]);
        let skipped = StepRecord { index: 1, flow: Some("The close".into()), status: StepStatus::Skipped, ..blank() };
        let errors = vec![".graphene/flows/odd.yaml: unknown step `tapp`".to_string(), "the device is gone".into()];
        let runs = vec![ran(&cfg, "open", true), ran(&cfg, "use", false)];
        save(&cfg, "20260101-100000-all", RunMeta { flow_runs: runs, errors, ..Default::default() }, vec![skipped]);
        let a = failed(&cfg, None).unwrap();
        let said: Vec<String> = a.list.iter().map(|(s, w)| format!("{s}: {w}")).collect();
        let want = ["close: not run, as what it needs had failed", "odd: could not be run", "use: failed", "open: needed by use"]
            .map(String::from);
        assert_eq!(said, want);
        assert_eq!(a.files.len(), 4);
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    fn blank() -> StepRecord {
        serde_json::from_value(serde_json::json!({
            "index": 1, "flow": null, "feature": null, "action": "Launch app", "status": "passed", "duration_ms": 0, "screenshot": null,
            "screen": null, "error": null, "findings": [], "started_ms": 0
        }))
        .unwrap()
    }
}
