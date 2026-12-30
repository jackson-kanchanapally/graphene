//! Is a right step ever called wrong, or a wrong one right? `tests/truth/steps.txt` has many of both, for one page, and
//! each is run as a test of its own in a real browser, wide and as a phone. Skipped when no browser is installed.
//! `GRAPHENE_TEST_LINES=89,140 cargo test --test truth` runs these lines of the list alone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A line of the list: its number, whether it must pass, and its steps.
struct Line {
    number: usize,
    right: bool,
    steps: String,
}

fn lines() -> Vec<Line> {
    let list = include_str!("truth/steps.txt").lines().enumerate();
    let only = std::env::var("GRAPHENE_TEST_LINES").unwrap_or_default();
    let chosen = |i: usize| only.is_empty() || only.split(',').any(|n| n.trim() == (i + 1).to_string());
    let steps = list.filter(|(i, l)| !l.trim().is_empty() && !l.starts_with('#') && chosen(*i));
    steps
        .map(|(i, l)| {
            let (word, steps) = l.split_once(' ').unwrap();
            assert!(["yes", "no"].contains(&word), "line {}: {l}", i + 1);
            Line { number: i + 1, right: word == "yes", steps: steps.into() }
        })
        .collect()
}

/// The page with a test for each of these lines, in cargo's own folder.
fn project(name: &str, lines: &[&Line]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("truth-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::write(dir.join("index.html"), include_str!("truth/index.html")).unwrap();
    let settings = "project: Truth\napp:\n  web:\n    url: index.html\nflows:\n  dir: flows\ntimeouts:\n  element_ms: 1200\n";
    std::fs::write(dir.join("graphene.yaml"), settings).unwrap();
    for l in lines {
        let (file, text) = match l.steps.strip_prefix("say ") {
            Some(words) => (format!("{:03}.md", l.number), format!("# Line {:03}\n\n1. Open the app\n2. {words}\n", l.number)),
            None => {
                let steps: String = l.steps.split(" ; ").map(|s| format!("  - {s}\n")).collect();
                (format!("{:03}.yaml", l.number), format!("name: Line {:03}\nsteps:\n  - launch\n{steps}", l.number))
            }
        };
        std::fs::write(dir.join("flows").join(file), text).unwrap();
    }
    dir
}

/// How each test of the project went on this browser: its failed step with the error, or nothing when it passed.
fn run(dir: &Path, device: &str) -> BTreeMap<String, Option<String>> {
    let mut graphene = Command::new(env!("CARGO_BIN_EXE_graphene"));
    let out = graphene.args(["run", "flows", "-d", device]).current_dir(dir).output().expect("graphene runs");
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let runs = std::fs::read_dir(dir.join(".graphene/runs")).unwrap_or_else(|_| panic!("no run was saved: {text}"));
    let newest = runs.flatten().map(|e| e.path().join("run.json")).filter(|p| p.is_file()).max().expect("a run is saved");
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(newest).unwrap()).unwrap();
    assert!(saved["meta"]["errors"].as_array().is_none_or(Vec::is_empty), "{}", saved["meta"]["errors"]);
    // (A test whose step failed is never made to pass by changing it.)
    for f in std::fs::read_dir(dir.join("flows")).unwrap().flatten() {
        let now = std::fs::read_to_string(f.path()).unwrap_or_default();
        assert!(!now.contains("healed"), "{} was changed: {now}", f.path().display());
    }
    let mut went = BTreeMap::new();
    for s in saved["steps"].as_array().unwrap() {
        let failed = (s["status"] == "failed").then(|| format!("{}: {}", s["action"], s["error"]));
        let of = went.entry(s["flow"].as_str().unwrap_or_default().to_string()).or_insert(None);
        *of = of.take().or(failed);
    }
    went
}

#[test]
fn no_wrong_step_passes_and_no_right_one_fails() {
    let devices =
        String::from_utf8_lossy(&Command::new(env!("CARGO_BIN_EXE_graphene")).arg("devices").output().unwrap().stdout).to_string();
    if !devices.contains(" web ") {
        assert!(std::env::var_os("GRAPHENE_TEST_BROWSER").is_none(), "no browser found");
        eprintln!("skipped: no browser is installed");
        return;
    }
    let lines = lines();
    // Each browser takes every third line of the list, so that they end at about the same time. (Plain English means the same
    // on both, and waits longer for what is not there: each of its lines is run on one.)
    let parts: Vec<(&str, usize)> = ["chrome", "chrome-phone"].iter().flat_map(|d| (0..3).map(|part| (*d, part))).collect();
    let takes = |device: &str, part: usize, i: usize, l: &Line| match l.steps.starts_with("say ") {
        true => i % 6 == part + if device == "chrome" { 0 } else { 3 },
        false => i % 3 == part,
    };
    let mut mistakes = vec![];
    std::thread::scope(|threads| {
        let runs: Vec<_> = parts
            .iter()
            .map(|(device, part)| {
                let mine: Vec<&Line> = lines.iter().enumerate().filter(|(i, l)| takes(device, *part, *i, l)).map(|(_, l)| l).collect();
                threads.spawn(move || {
                    if mine.is_empty() {
                        return vec![];
                    }
                    let went = run(&project(&format!("{device}-{part}"), &mine), device);
                    let wrong = mine.into_iter().filter_map(|l| {
                        let what = match (went.get(&format!("Line {:03}", l.number)), l.right) {
                            (Some(None), true) | (Some(Some(_)), false) => return None,
                            (Some(None), false) => "PASSED, and is wrong".to_string(),
                            (Some(Some(why)), true) => format!("failed, and is right: {why}"),
                            (None, _) => "was not run".to_string(),
                        };
                        Some(format!("{device}, line {}: {}\n      {what}", l.number, l.steps))
                    });
                    wrong.collect::<Vec<_>>()
                })
            })
            .collect();
        runs.into_iter().for_each(|r| mistakes.extend(r.join().unwrap()));
    });
    assert!(mistakes.is_empty(), "{} mistakes in {} steps:\n  {}", mistakes.len(), lines.len(), mistakes.join("\n  "));
}
