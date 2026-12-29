//! `analysis.md`: everything needed to review a finished run in one read, written for the AI that analyses it
//! after the run (the run itself needs no AI). Findings are grouped by their likely root cause, new issues are
//! told apart from ones the previous run already had, and flows whose steps could not find their element come
//! with the elements that were on screen, so they can be repaired without going back to the device.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::compare::{self, Changes};
use crate::findings::{Category, Finding, Owner};
use crate::session::{RunData, StepStatus};
use crate::ui::plain_step;
use crate::util;

pub const FILE: &str = "analysis.md";

/// Write `analysis.md` into the run folder. Returns its path.
pub fn write(dir: &Path, data: &RunData) -> std::io::Result<PathBuf> {
    let path = dir.join(FILE);
    std::fs::write(
        &path,
        render(data, compare::load(dir).as_ref())
            + &crate::rules::section(data)
            + &crate::coverage::section(dir)
            + &timings(data, &compare::load_api(dir)),
    )?;
    Ok(path)
}

/// The analysis of the run in `dir`, as `graphene_finish` and `graphene results` give it.
pub fn run_text(dir: &Path) -> anyhow::Result<String> {
    let data = RunData::load(dir)?;
    Ok(render(&data, compare::load(dir).as_ref())
        + &crate::rules::section(&data)
        + &crate::coverage::section(dir)
        + &timings(&data, &compare::load_api(dir))
        + &files_section(dir))
}

/// How long things took: each test case, the app's launches and memory, and the API endpoints by latency
/// (p50/p95/max), slowest first. Empty when the run has none of it.
pub fn timings(data: &RunData, api: &[compare::ApiCall]) -> String {
    let mut s = String::new();
    let runs = &data.meta.flow_runs;
    if !runs.is_empty() {
        let split = runs.iter().any(|r| !r.device.is_empty());
        s.push_str(if split {
            "| Test case | Device | Result | Steps | Time |\n|---|---|---|---|---|\n"
        } else {
            "| Test case | Result | Steps | Time |\n|---|---|---|---|\n"
        });
        for r in runs {
            let result = if r.passed { "pass" } else { "FAIL" };
            let steps = (r.last_step + 1).saturating_sub(r.first_step);
            let name = if r.attempt > 1 { format!("{} (retry)", r.name) } else { r.name.clone() };
            let secs = format!("{:.1} s", r.duration_ms as f64 / 1000.0);
            let _ = if split {
                writeln!(s, "| {name} | {} | {result} | {steps} | {secs} |", r.device)
            } else {
                writeln!(s, "| {name} | {result} | {steps} | {secs} |")
            };
        }
        s.push('\n');
    }
    let m = &data.meta.metrics;
    if let (Some(lo), Some(hi)) = (m.launch_ms.iter().min(), m.launch_ms.iter().max()) {
        let _ = writeln!(
            s,
            "App launch: {} launch(es), {:.1} s to {:.1} s to the first screen.",
            m.launch_ms.len(),
            *lo as f64 / 1000.0,
            *hi as f64 / 1000.0
        );
    }
    if let (Some(first), Some(last)) = (m.memory_mb.first(), m.memory_mb.last()) {
        let peak = m.memory_mb.iter().cloned().fold(f64::MIN, f64::max);
        let _ = writeln!(s, "Memory: {first:.0} MB at start, {peak:.0} MB at most, {last:.0} MB at the end.");
    }
    let mut by: HashMap<String, Vec<&compare::ApiCall>> = HashMap::new();
    for c in api {
        // Grouped again: runs from before an id rule was added kept those ids in their endpoints.
        by.entry(format!("{} {}", c.method, compare::endpoint(&c.endpoint))).or_default().push(c);
    }
    if !by.is_empty() {
        let pct = |v: &[u64], p: f64| v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
        let mut rows: Vec<(String, usize, u64, u64, u64, usize)> = by
            .into_iter()
            .map(|(k, calls)| {
                let mut ms: Vec<u64> = calls.iter().map(|c| c.duration_ms).collect();
                ms.sort_unstable();
                let failed = calls.iter().filter(|c| c.status == 0 || c.status >= 400).count();
                (k, ms.len(), pct(&ms, 0.5), pct(&ms, 0.95), ms[ms.len() - 1], failed)
            })
            .collect();
        rows.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)));
        let _ = writeln!(
            s,
            "{}| API endpoint | Calls | p50 | p95 | Max | Failed |\n|---|---|---|---|---|---|",
            if s.is_empty() { "" } else { "\n" }
        );
        for (k, n, p50, p95, max, failed) in rows.iter().take(15) {
            let _ = writeln!(s, "| {} | {n} | {p50} ms | {p95} ms | {max} ms | {failed} |", util::short(k, 70));
        }
        if rows.len() > 15 {
            let _ = writeln!(s, "\n{} more endpoints in api.json.", rows.len() - 15);
        }
    }
    if s.is_empty() { s } else { format!("\n## Timings\n\n{s}") }
}

/// The result file of each test case (flowreport.rs): what to read to evaluate the run one test case at a time.
pub fn files_section(dir: &Path) -> String {
    let index = crate::flowreport::index(dir);
    if index.is_empty() {
        return String::new();
    }
    format!(
        "\n## Result per test case\n\nEach file has the test case's status and what went wrong, every step (errors, screens, screenshots), its issues with evidence and API logs, the API calls it made and the steps to repair. Read one with `graphene results --flow <number, id or name>` (`graphene_results` with `flow` for an AI agent).\n\n{index}"
    )
}

/// Everything about one finding of the run in `dir`: what happened, how to reproduce it, its evidence (absolute
/// paths), the API call and, for client issues, the fix prompt.
pub fn finding_text(dir: &Path, id: &str) -> anyhow::Result<String> {
    let data = RunData::load(dir)?;
    let f = data.findings.iter().find(|f| f.id.eq_ignore_ascii_case(id.trim())).ok_or_else(|| {
        anyhow::anyhow!(
            "no finding {id} in {} (ids: {})",
            dir.display(),
            data.findings.iter().map(|f| f.id.as_str()).collect::<Vec<_>>().join(", ")
        )
    })?;
    let abs = |p: &str| {
        let p = Path::new(p);
        if p.is_absolute() { p.display().to_string() } else { dir.join(p).display().to_string() }
    };
    let mut s = String::new();
    let _ = writeln!(
        s,
        "# {} {}
",
        f.id,
        plain_step(&f.title)
    );
    let (state, _) = crate::workbook::issue_status(f);
    let _ =
        writeln!(s, "Severity: {} · Category: {} · Owner: {} · Status: {state}", f.severity.as_str(), f.category.as_str(), f.owner.who());
    for (k, v) in [("Feature", &f.feature), ("Flow", &f.flow), ("Screen", &f.screen), ("Element", &f.element)] {
        if let Some(v) = v {
            let _ = writeln!(s, "{k}: {v}");
        }
    }
    if let Some(st) = f.step {
        let _ = writeln!(s, "Step: {st}");
    }
    if !f.related.is_empty() {
        let _ = writeln!(s, "Probably caused by: {}", f.related.join(", "));
    }
    let _ = writeln!(
        s,
        "Run: {} ({} {}, {})
",
        dir.display(),
        data.meta.platform,
        data.meta.os_version,
        data.meta.device
    );
    let _ = writeln!(
        s,
        "{}
",
        plain_step(f.description.trim())
    );
    if !f.repro.is_empty() {
        s.push_str("Steps to reproduce:\n");
        for (i, r) in f.repro.iter().enumerate() {
            let _ = writeln!(s, "{}. {}", i + 1, plain_step(r));
        }
        s.push('\n');
    }
    if !f.evidence.is_empty() {
        s.push_str("Evidence:\n");
        for e in &f.evidence {
            let _ = writeln!(s, "- {}", abs(e));
        }
        s.push('\n');
    }
    if let Some(b) = &f.backend {
        let _ = writeln!(s, "API call: {} {} → {} ({} ms)", b.method, b.url, b.status, b.duration_ms);
        let _ = writeln!(s, "Logs: {} · {} · {}", abs(&b.request_file), abs(&b.response_file), abs(&b.curl_file));
        let why_file = Path::new(&abs(&b.request_file)).with_file_name("why.txt");
        if let Ok(w) = std::fs::read_to_string(&why_file) {
            let _ = writeln!(s, "Why it failed:\n{}", w.trim());
        }
        s.push('\n');
    }
    if let Some(st) = &f.stack_trace {
        let _ = writeln!(s, "Stack trace:\n{}\n", util::truncate(st, 4000));
    }
    if let Some(fp) = &f.fix_prompt {
        let _ = writeln!(s, "Fix prompt:\n\n{}", fp.trim());
    }
    Ok(s)
}

/// A group of findings with one likely cause.
struct Cause {
    label: String,
    findings: Vec<usize>,
}

/// Findings grouped by what probably causes them: the same failing API endpoint, a finding they are linked to, the
/// same crash. Anything else is its own group. Worst groups first.
fn root_causes(fs: &[Finding], skip: &BTreeSet<usize>) -> Vec<Cause> {
    let by_id: HashMap<&str, usize> = fs.iter().enumerate().map(|(i, f)| (f.id.as_str(), i)).collect();
    let key = |i: usize| -> (String, String) {
        let mut f = &fs[i];
        // Follow "probably caused by" links to the finding at the root.
        for _ in 0..4 {
            match f.related.iter().find_map(|r| by_id.get(r.as_str())) {
                Some(&j) if j != i => f = &fs[j],
                _ => break,
            }
        }
        if let Some(b) = f.backend.as_ref().filter(|_| f.owner == Owner::Backend || f.category == Category::Api) {
            let ep = compare::endpoint(&b.url);
            return (
                format!("api {} {ep}", b.method),
                format!("API {} {ep} ({})", b.method, if b.status == 0 { "no response".into() } else { b.status.to_string() }),
            );
        }
        match f.category {
            Category::Crash | Category::Anr => (format!("crash {}", f.title), f.title.clone()),
            // The same kind of check failing on several elements ("Small touch target: …") is one thing to fix.
            Category::Ui | Category::Accessibility | Category::Performance | Category::Security => {
                let kind = f.title.split([':', '(']).next().unwrap_or(&f.title).trim().to_string();
                (format!("kind {} {kind}", f.category.as_str()), kind)
            }
            _ => (format!("id {}", f.id), f.title.clone()),
        }
    };
    let mut order: Vec<String> = vec![];
    let mut groups: HashMap<String, Cause> = HashMap::new();
    for i in (0..fs.len()).filter(|i| !skip.contains(i)) {
        let (k, label) = key(i);
        if !groups.contains_key(&k) {
            order.push(k.clone());
        }
        groups.entry(k).or_insert_with(|| Cause { label, findings: vec![] }).findings.push(i);
    }
    let mut out: Vec<Cause> = order.into_iter().filter_map(|k| groups.remove(&k)).collect();
    out.sort_by_key(|c| (c.findings.iter().map(|&i| fs[i].severity).min(), std::cmp::Reverse(c.findings.len())));
    out
}

pub fn render(data: &RunData, changes: Option<&Changes>) -> String {
    let m = &data.meta;
    let mut s = String::new();
    let failed_steps: Vec<_> = data.steps.iter().filter(|x| x.status == StepStatus::Failed).collect();
    let _ = writeln!(s, "# Analysis: {}\n", m.name);
    let _ = writeln!(
        s,
        "{} · {} steps ({} failed) · {} findings · {:.1}s · {} {} ({}) · `{}`\n",
        m.status.to_uppercase(),
        data.steps.len(),
        failed_steps.len(),
        data.findings.len(),
        m.duration_ms as f64 / 1000.0,
        m.platform,
        m.device,
        m.os_version,
        m.dir
    );
    if let Some(w) = data.why() {
        let _ = writeln!(s, "{w}\n");
    }
    if !m.not_started.is_empty() {
        s.push_str("Could not be run (correct the test, not the app):\n");
        for t in &m.not_started {
            let _ = writeln!(s, "- {} (`{}`): {}", t.name, t.file, one_line(&t.error));
        }
        s.push('\n');
    }
    let new: BTreeSet<&str> = changes.map(|c| c.new_findings.iter().map(|f| f.id.as_str()).collect()).unwrap_or_default();
    match changes {
        Some(c) => {
            let _ = writeln!(s, "Compared with {}: {}\n", c.baseline_run, c.headline());
            if !c.fixed_findings.is_empty() {
                let _ =
                    writeln!(s, "Fixed since then: {}\n", c.fixed_findings.iter().map(|f| f.title.as_str()).collect::<Vec<_>>().join("; "));
            }
        }
        None => s.push_str("No earlier run of this test to compare with: every finding is new.\n\n"),
    }

    if data.findings.is_empty() && m.stuck.is_empty() && failed_steps.is_empty() {
        s.push_str(if m.not_started.is_empty() {
            "Nothing to fix: no findings, no failed steps.\n\n"
        } else {
            "No findings and no failed steps in the tests that ran.\n\n"
        });
        flaky_section(&mut s, data);
        return s;
    }

    s.push_str("## What to do\n\n");
    let last = if m.stuck.is_empty() { 3 } else { 4 };
    s.push_str("1. Work through the root causes below, worst first. One fix often clears every finding in a group.\n");
    s.push_str("2. `client`: read the fix prompt, find the code in this repository and fix it (or write the prompt for whoever does, with file and line). `backend`: hand the request/response logs to the API team; never hide a server error in the app.\n");
    if !m.stuck.is_empty() {
        s.push_str("3. Repair the flows under *Flows to repair* by editing the step in the file to target one of the listed elements. If the control is really missing, it is a bug: leave the flow and report it.\n");
    }
    let _ = writeln!(s, "{last}. Re-run only what failed (command at the end), then `graphene verify GF-xxx` for each fix.\n");

    // A step that could not find its element is listed under the flows to repair, not as an app bug.
    let stuck_steps: BTreeSet<usize> = m.stuck.iter().map(|x| x.run_step).collect();
    let repairs: BTreeSet<usize> = data
        .findings
        .iter()
        .enumerate()
        .filter(|(_, f)| f.category == Category::Functional && f.step.is_some_and(|st| stuck_steps.contains(&st)))
        .map(|(i, _)| i)
        .collect();
    let causes = root_causes(&data.findings, &repairs);
    if !causes.is_empty() {
        s.push_str("## Root causes\n\n");
    }
    for (n, c) in causes.iter().enumerate() {
        let fs: Vec<&Finding> = c.findings.iter().map(|&i| &data.findings[i]).collect();
        let why = |f: &Finding| one_line(f.description.split("\n\n").next().unwrap_or(""));
        // What the findings of a group have in common is said once.
        let shared = Some(why(fs[0])).filter(|w| fs.len() > 1 && !w.is_empty() && fs.iter().all(|f| why(f) == *w));
        let mut last_shot: Option<&String> = None;
        let worst = fs.iter().map(|f| f.severity).min().map(|x| x.as_str()).unwrap_or("-");
        let owners: BTreeSet<&str> = fs.iter().map(|f| f.owner.who()).collect();
        let fresh = fs.iter().any(|f| new.contains(f.id.as_str()) || f.regression);
        let _ = writeln!(
            s,
            "### {}. {} ({} finding{}, {worst}, {}){}\n",
            n + 1,
            util::short(&one_line(&c.label), 90),
            fs.len(),
            if fs.len() == 1 { "" } else { "s" },
            owners.into_iter().collect::<Vec<_>>().join("+"),
            if fs.iter().any(|f| f.regression) {
                " REGRESSION"
            } else if fresh && changes.is_some() {
                " NEW"
            } else if changes.is_some() {
                " (also in the last run)"
            } else {
                ""
            }
        );
        if let Some(w) = &shared {
            let _ = writeln!(s, "{}\n", util::short(w, 400));
        }
        for f in fs {
            let step = f.step.and_then(|i| data.steps.get(i.wrapping_sub(1)));
            let _ = writeln!(
                s,
                "- **{}** [{}|{}|{}] {}",
                f.id,
                f.severity.as_str(),
                f.owner.who(),
                f.category.as_str(),
                one_line(&plain_step(&f.title))
            );
            if let Some(st) = step {
                let _ = writeln!(
                    s,
                    "  - at step {} `{}`{} on screen \"{}\"",
                    st.index,
                    st.action,
                    st.flow.as_ref().map(|x| format!(" of {x}")).unwrap_or_default(),
                    st.screen.clone().unwrap_or_default()
                );
            }
            let w = why(f);
            if shared.is_none() && !w.is_empty() {
                let _ = writeln!(s, "  - {}", util::short(&w, 400));
            }
            if let Some(b) = &f.backend {
                let _ = writeln!(s, "  - logs: `{}` · `{}` · `{}`", b.request_file, b.response_file, b.curl_file);
            }
            if let Some(p) = &f.fix_prompt_file {
                let _ = writeln!(s, "  - fix prompt: `{p}`");
            } else if f.fix_prompt.is_some() {
                let _ = writeln!(s, "  - fix prompt: `graphene_results {{finding: \"{}\"}}` (CLI: `graphene results {}`)", f.id, f.id);
            }
            if let Some(t) = &f.stack_trace {
                let top: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).take(4).collect();
                let _ = writeln!(s, "  - stack: `{}`", top.join(" ⏎ ").replace('`', "'"));
            }
            if let Some(e) = f.evidence.iter().find(|e| e.ends_with(".jpg") || e.ends_with(".png")) {
                if last_shot != Some(e) {
                    let _ = writeln!(s, "  - screenshot: `{e}`");
                }
                last_shot = Some(e);
            }
        }
        s.push('\n');
    }

    flaky_section(&mut s, data);

    if !m.stuck.is_empty() {
        s.push_str(
            "## Flows to repair\n\nThese steps could not find their element, even by a close match. The run went on without them.\n\n",
        );
        for st in &m.stuck {
            let _ = writeln!(
                s,
                "### {} · step {} `{}`\n\nFile: `{}` · run step {}{} · screen \"{}\"{}\n\nOn screen:\n\n```\n{}```\n",
                st.flow,
                st.step,
                st.action,
                st.file,
                st.run_step,
                data.findings
                    .iter()
                    .find(|f| f.step == Some(st.run_step) && f.category == Category::Functional)
                    .map(|f| format!(" · {} (drop it if the flow was only out of date)", f.id))
                    .unwrap_or_default(),
                st.screen,
                st.screenshot.as_ref().map(|p| format!(" · screenshot `{p}`")).unwrap_or_default(),
                st.elements
            );
        }
    }

    let other_failures: Vec<_> = failed_steps.iter().filter(|x| !stuck_steps.contains(&x.index)).collect();
    if !other_failures.is_empty() {
        s.push_str("## Failed steps\n\n");
        for st in other_failures {
            let _ = writeln!(
                s,
                "- {}step {} `{}`: {}{}",
                st.flow.as_ref().map(|x| format!("{x} · ")).unwrap_or_default(),
                st.index,
                st.action,
                util::short(st.error.as_deref().unwrap_or("failed"), 300),
                st.screenshot.as_ref().map(|p| format!(" (screenshot `{p}`)")).unwrap_or_default()
            );
        }
        s.push('\n');
    }

    // Screens shot during the run (with `--screenshots every-step`), one per screen, to look over for visual
    // problems the automatic checks do not catch.
    let mut seen = BTreeSet::new();
    let shots: Vec<_> = data
        .steps
        .iter()
        .filter(|x| x.status == StepStatus::Passed)
        .filter_map(|x| Some((x.screen.clone()?, x.screenshot.clone()?)))
        .filter(|(name, _)| seen.insert(name.clone()))
        .take(40)
        .collect();
    if shots.len() > 1 {
        s.push_str("## Screens to look over\n\nOne screenshot per screen, for visual problems the checks do not catch:\n\n");
        for (name, p) in shots {
            let _ = writeln!(s, "- {name}: `{p}`");
        }
        s.push('\n');
    }

    let rerun = rerun_files(data);
    if !rerun.is_empty() {
        let _ = writeln!(s, "## Re-run what failed\n\n```sh\ngraphene run {}\n```", rerun.join(" "));
    }
    s
}

/// Flows that failed once and passed when run again: not counted as failures, but worth a look when one keeps
/// showing up (a race, a slow screen, an animation).
fn flaky_section(s: &mut String, data: &RunData) {
    if data.meta.flaky.is_empty() {
        return;
    }
    s.push_str("## Flaky: failed once, passed when run again\n\nNot counted as failures. Each passed on another device, so either it is timing (a race, a slow screen) or it depends on the device (its data, screen size or OS version): check which.\n\n");
    for f in &data.meta.flaky {
        let _ = writeln!(
            s,
            "- {} (`{}`): failed on {}, passed on {}. First failure: {}",
            f.flow,
            f.file,
            f.failed_on,
            f.passed_on,
            util::short(&one_line(&f.error), 200)
        );
    }
    s.push('\n');
}

/// Text on one line (element labels can span several).
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The flow files of flows with a failed step.
fn rerun_files(data: &RunData) -> Vec<String> {
    let failed: BTreeSet<&str> = data.steps.iter().filter(|x| x.status == StepStatus::Failed).filter_map(|x| x.flow.as_deref()).collect();
    let mut out: Vec<String> = vec![];
    for (name, file) in &data.meta.sources {
        let hit = failed.iter().any(|f| f == name || f.ends_with(&format!(" · {name}")) || f.starts_with(&format!("{name} [")));
        if hit && !out.contains(file) {
            out.push(file.clone());
        }
    }
    for st in &data.meta.stuck {
        if !out.contains(&st.file) {
            out.push(st.file.clone());
        }
    }
    out.iter().map(|f| if f.contains(' ') { format!("\"{f}\"") } else { f.clone() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::{BackendEvidence, Severity};
    use crate::session::{RunMeta, StepRecord, StuckStep};

    #[test]
    fn timings_list_test_cases_launches_and_slowest_endpoints_first() {
        let call = |ep: &str, ms: u64, status: u16| compare::ApiCall {
            method: "GET".into(),
            endpoint: ep.into(),
            status,
            duration_ms: ms,
            shape: vec![],
            started_ms: 0,
            device: String::new(),
        };
        let meta = RunMeta {
            metrics: crate::session::Metrics { launch_ms: vec![900, 3700], memory_mb: vec![70.0, 415.0, 300.0] },
            flow_runs: vec![crate::session::FlowRun {
                name: "Check balance".into(),
                passed: true,
                duration_ms: 14200,
                first_step: 1,
                last_step: 13,
                ..Default::default()
            }],
            ..Default::default()
        };
        let data = RunData { meta, steps: vec![], findings: vec![] };
        let mut api: Vec<_> = (1..=20).map(|i| call("h/v1/list", i * 10, 200)).collect();
        api.push(call("h/v1/pay/Qx7rT2kLm9PzW4vB8nYc3HdJ5sFa", 3000, 500));
        api.push(call("h/v1/pay/{id}", 1000, 200));
        let t = timings(&data, &api);
        assert!(t.contains("| Check balance | pass | 13 | 14.2 s |"), "{t}");
        assert!(t.contains("2 launch(es), 0.9 s to 3.7 s") && t.contains("70 MB at start, 415 MB at most, 300 MB at the end"), "{t}");
        // The pay endpoint (its ids grouped) is slower at p95, so it comes first.
        let pay = t.find("| GET h/v1/pay/{id} | 2 | 1000 ms | 3000 ms | 3000 ms | 1 |").expect(&t);
        let list = t.find("| GET h/v1/list | 20 | 100 ms | 190 ms | 200 ms | 0 |").expect(&t);
        assert!(pay < list);
        assert!(timings(&RunData { meta: RunMeta::default(), steps: vec![], findings: vec![] }, &[]).is_empty());
    }

    fn finding(id: &str, title: &str, sev: Severity, cat: Category, owner: Owner) -> Finding {
        let mut f = Finding::new(title, sev, cat, owner, format!("{title} because of a reason.\n\nMore detail."));
        f.id = id.into();
        f
    }

    fn step(i: usize, flow: &str, status: StepStatus) -> StepRecord {
        StepRecord {
            index: i,
            flow: Some(flow.into()),
            feature: None,
            action: format!("Tap \"B{i}\""),
            status,
            duration_ms: 10,
            screenshot: None,
            screen: Some("Home".into()),
            error: (status == StepStatus::Failed).then(|| "\"Pay\" not found within 5000 ms".into()),
            findings: vec![],
            started_ms: 0,
            controls: vec![],
            touched: vec![],
        }
    }

    #[test]
    fn groups_by_cause_and_lists_repairs() {
        let backend = |url: &str| BackendEvidence {
            method: "GET".into(),
            url: url.into(),
            status: 500,
            duration_ms: 20,
            request_file: "api/GF-001/request.http".into(),
            response_file: "api/GF-001/response.http".into(),
            curl_file: "api/GF-001/curl.sh".into(),
            request_excerpt: String::new(),
            response_excerpt: String::new(),
        };
        let mut api = finding("GF-001", "Server error 500: GET /v1/feed", Severity::High, Category::Api, Owner::Backend);
        api.backend = Some(backend("https://api.example.com/v1/feed?page=1"));
        let mut api2 = finding("GF-003", "Server error 500: GET /v1/feed/42", Severity::Medium, Category::Api, Owner::Backend);
        api2.backend = Some(backend("https://api.example.com/v1/feed?page=2"));
        let mut shown = finding("GF-002", "Error message shown: \"Feed failed\"", Severity::Medium, Category::Ui, Owner::Backend);
        shown.related = vec!["GF-001".into()];
        let mut ui = finding("GF-004", "Placeholder text: \"null\"", Severity::Low, Category::Ui, Owner::Client);
        ui.fix_prompt_file = Some("fix-prompts/GF-004.md".into());
        let small = |id: &str, what: &str| {
            let mut f =
                finding(id, &format!("Small touch target: \"{what}\" (30x30pt)"), Severity::Low, Category::Accessibility, Owner::Client);
            f.description = "Minimum recommended size is 44pt.".into();
            f
        };
        let mut lost = finding("GF-007", "Step failed: Tap \"Pay\"", Severity::High, Category::Functional, Owner::Client);
        lost.step = Some(2);
        let mut meta = RunMeta { name: "Feed".into(), status: "failed".into(), ..Default::default() };
        meta.sources.insert("Feed".into(), "/app/graphene/flows/feed.yaml".into());
        meta.stuck.push(StuckStep {
            flow: "Feed".into(),
            file: "/app/graphene/flows/feed.yaml".into(),
            step: 3,
            action: "Tap \"Pay\"".into(),
            run_step: 2,
            screen: "Home".into(),
            screenshot: None,
            elements: "[0] Button \"Pay now\" [tap]\n".into(),
        });
        let data = RunData {
            meta,
            steps: vec![step(1, "Feed", StepStatus::Passed), step(2, "Feed", StepStatus::Failed)],
            findings: vec![api, shown, api2, ui, small("GF-005", "Add"), small("GF-006", "Edit"), lost],
        };
        let md = render(&data, None);
        // The 500, the error it put on screen, and the same endpoint with another id are one cause.
        assert!(md.contains("### 1. API GET api.example.com/v1/feed"), "{md}");
        assert!(md.contains("(3 findings, high, server)"), "{md}");
        // Same worst severity: the bigger group first.
        assert!(
            md.contains("### 2. Small touch target (2 findings, low, app)\n\nMinimum recommended size is 44pt.\n\n- **GF-005**"),
            "{md}"
        );
        assert_eq!(md.matches("Minimum recommended size").count(), 1, "{md}");
        assert!(md.contains("### 3. Placeholder text"), "{md}");
        // The step that lost its element is a flow to repair, not root cause #1.
        assert!(!md.contains("**GF-007**") && md.contains("GF-007 (drop it if the flow was only out of date)"), "{md}");
        assert!(md.contains("fix prompt: `fix-prompts/GF-004.md`"));
        assert!(md.contains("## Flows to repair") && md.contains("[0] Button \"Pay now\""));
        // The stuck step is listed once, under repairs, not again as a failed step.
        assert!(!md.contains("## Failed steps"), "{md}");
        assert!(md.contains("graphene run /app/graphene/flows/feed.yaml"));
    }

    #[test]
    fn lists_flaky_flows() {
        let mut meta = RunMeta { name: "Shop".into(), status: "passed".into(), ..Default::default() };
        meta.flaky.push(crate::session::Flaky {
            flow: "Checkout".into(),
            file: "/app/graphene/flows/checkout.yaml".into(),
            failed_on: "Pixel 8".into(),
            passed_on: "Pixel 8 #2".into(),
            error: "Tap \"Pay\": not found within 8000 ms".into(),
        });
        let md = render(&RunData { meta, steps: vec![], findings: vec![] }, None);
        assert!(
            md.contains("Nothing to fix")
                && md.contains("- Checkout (`/app/graphene/flows/checkout.yaml`): failed on Pixel 8, passed on Pixel 8 #2"),
            "{md}"
        );
    }

    #[test]
    fn clean_run_says_so() {
        let data = RunData {
            meta: RunMeta { name: "Login".into(), status: "passed".into(), ..Default::default() },
            steps: vec![],
            findings: vec![],
        };
        assert!(render(&data, None).contains("Nothing to fix"));
    }
}
