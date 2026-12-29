//! One result file per test case of a run (`<run>/flows/NN-<test case>.json`): its status and what went wrong, every
//! step, its issues with their evidence, the API calls it made and the steps to repair. Written at the end of every
//! run, so an AI can evaluate a run it did not drive, one test case at a time, from files alone. Built from the same
//! data as the results workbook, so both say the same.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::compare::ApiCall;
use crate::config::Config;
use crate::findings::Finding;
use crate::session::{RunData, StepRecord, StepStatus};
use crate::util;
use crate::workbook::CaseResult;

/// The folder of a run that holds the files.
pub const DIR: &str = "flows";

/// Longest text kept from a finding's description: the rest is one `graphene results GF-xxx` away.
const DESCRIPTION_CHARS: usize = 1200;

/// Write the result files of the run in `dir`, replacing any written before. Returns them in order.
pub fn write(cfg: &Config, dir: &Path) -> Result<Vec<PathBuf>> {
    // Paths in the files are absolute, so they open from anywhere.
    let dir = &std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let data = RunData::load(dir)?;
    let api = crate::compare::load_api(dir);
    let out = dir.join(DIR);
    if out.is_dir() {
        std::fs::remove_dir_all(&out)?;
    }
    let cases = crate::workbook::case_results(cfg, dir, &data);
    if cases.is_empty() {
        return Ok(vec![]);
    }
    std::fs::create_dir_all(&out)?;
    let several_devices = data.meta.mode == "devices";
    let mut files = vec![];
    for (i, c) in cases.iter().enumerate() {
        let p = out.join(file_name(i, c, several_devices));
        std::fs::write(&p, serde_json::to_vec_pretty(&case_json(dir, &data, &api, c))?)?;
        files.push(p);
    }
    Ok(files)
}

/// `03-check-balance.json`, with the device too when the run tested several.
fn file_name(i: usize, c: &CaseResult, several_devices: bool) -> String {
    let mut name = util::slug(&c.scenario);
    name.truncate(60);
    let name = name.trim_end_matches('-');
    if several_devices { format!("{:02}-{name}-{}.json", i + 1, util::slug(&c.device)) } else { format!("{:02}-{name}.json", i + 1) }
}

fn absolute(dir: &Path, p: &str) -> String {
    if Path::new(p).is_absolute() { p.to_string() } else { dir.join(p).display().to_string() }
}

fn case_json<'a>(dir: &Path, data: &'a RunData, api: &[ApiCall], c: &'a CaseResult) -> CaseFile<'a> {
    let m = &data.meta;
    let steps: Vec<&StepRecord> = c.steps.iter().filter_map(|i| data.steps.iter().find(|s| s.index == *i)).collect();
    // A step's number within the test case, as the workbook numbers it.
    let number = |run_step: usize| c.steps.iter().position(|i| *i == run_step).map(|p| p + 1);
    let issues: Vec<&Finding> = data.findings.iter().filter(|f| c.defects.contains(&f.id)).collect();

    let step_json: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(n, s)| {
            let mut v = json!({
                "n": n + 1,
                "action": s.action,
                "status": status_word(s.status),
                "ms": s.duration_ms,
            });
            if let Some(x) = &s.screen {
                v["screen"] = json!(x);
            }
            if let Some(e) = &s.error {
                v["error"] = json!(e);
            }
            if let Some(p) = &s.screenshot {
                v["screenshot"] = json!(absolute(dir, p));
            }
            if !s.findings.is_empty() {
                v["issues"] = json!(s.findings);
            }
            v
        })
        .collect();

    let failed_step = steps.iter().enumerate().find(|(_, s)| s.status == StepStatus::Failed).map(|(n, s)| {
        json!({
            "n": n + 1,
            "action": s.action,
            "error": s.error,
            "screen": s.screen,
            "screenshot": s.screenshot.as_deref().map(|p| absolute(dir, p)),
        })
    });

    let issue_json: Vec<Value> = issues
        .iter()
        .map(|f| {
            let mut v = json!({
                "id": f.id,
                "title": f.title,
                "severity": f.severity.as_str(),
                "category": f.category.as_str(),
                "owner": f.owner.as_str(),
                "step": f.step.and_then(number),
                "screen": f.screen,
                "description": util::truncate(&f.description, DESCRIPTION_CHARS),
                "evidence": f.evidence.iter().map(|p| absolute(dir, p)).collect::<Vec<_>>(),
                "details": format!("graphene results {} --run {}", f.id, dir.display()),
            });
            if let Some(e) = &f.element {
                v["element"] = json!(e);
            }
            if f.regression {
                v["regression"] = json!(true);
            }
            if let Some(b) = &f.backend {
                v["api"] = json!({
                    "method": b.method,
                    "url": b.url,
                    "status": b.status,
                    "ms": b.duration_ms,
                    "request": absolute(dir, &b.request_file),
                    "response": absolute(dir, &b.response_file),
                    "curl": absolute(dir, &b.curl_file),
                });
            }
            v
        })
        .collect();

    // The API calls made while its steps ran (failed ones are also issues, with their logs and why they failed).
    let ran: Vec<&&StepRecord> = steps.iter().filter(|s| s.status != StepStatus::Skipped).collect();
    let window = match (ran.first(), ran.last()) {
        (Some(a), Some(b)) => Some((a.started_ms, b.started_ms + b.duration_ms + 1000)),
        _ => None,
    };
    let calls: Vec<Value> = api
        .iter()
        .filter(|a| a.started_ms > 0 && window.is_some_and(|(from, to)| a.started_ms >= from && a.started_ms <= to))
        // Several devices at once: only the calls of the device it ran on.
        .filter(|a| a.device.is_empty() || a.device == c.device)
        .map(|a| json!({ "method": a.method, "endpoint": a.endpoint, "status": a.status, "ms": a.duration_ms }))
        .collect();

    let repair: Vec<Value> = m
        .stuck
        .iter()
        .filter(|x| c.steps.contains(&x.run_step))
        .map(|x| {
            json!({
                "flow_step": x.step,
                "file": x.file,
                "action": x.action,
                "screen": x.screen,
                "screenshot": x.screenshot.as_deref().map(|p| absolute(dir, p)),
                "elements_on_screen": x.elements,
            })
        })
        .collect();

    let case = &c.case;
    CaseFile {
        test_case: &c.scenario,
        id: c.id.as_deref(),
        module: &c.module,
        status: c.status,
        summary: &c.actual,
        description: case.scenario.as_deref(),
        precondition: case.precondition.as_deref(),
        expected: case.expected.as_deref(),
        expected_from: case.basis.as_ref(),
        priority: case.priority.as_deref(),
        issues_count: issues.len(),
        failed_step,
        evidence: c.evidence.as_ref().map(|(p, shows)| json!({ "file": absolute(dir, p), "shows": shows })),
        device: &c.device,
        platform: &m.platform,
        os: &m.os_version,
        app: &m.app_id,
        app_version: m.app_version.as_deref(),
        flow_file: (!c.file.is_empty()).then_some(c.file.as_str()),
        duration_ms: steps.iter().map(|s| s.duration_ms).sum(),
        steps: step_json,
        issues: issue_json,
        api_calls: calls,
        repair,
        run: json!({ "id": m.run_id, "dir": dir.display().to_string(), "started_at": m.started_at, "status": m.status }),
    }
}

/// A result file, in reading order: what happened first, the details after.
#[derive(serde::Serialize)]
struct CaseFile<'a> {
    test_case: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    module: &'a str,
    /// Pass, Fail, Flaky or Blocked, as in the workbook.
    status: &'a str,
    summary: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    precondition: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<&'a str>,
    /// The rules behind the expected result, and whether a requirement or a person confirms them.
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_from: Option<&'a crate::rules::Basis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    priority: Option<&'a str>,
    issues_count: usize,
    failed_step: Option<Value>,
    evidence: Option<Value>,
    device: &'a str,
    platform: &'a str,
    os: &'a str,
    app: &'a str,
    app_version: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    flow_file: Option<&'a str>,
    duration_ms: u64,
    steps: Vec<Value>,
    issues: Vec<Value>,
    api_calls: Vec<Value>,
    repair: Vec<Value>,
    run: Value,
}

fn status_word(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Passed => "passed",
        StepStatus::Failed => "failed",
        StepStatus::Skipped => "skipped",
    }
}

/// Write the result files of a run that has none yet (a run from before graphene wrote them).
pub fn ensure(cfg: &Config, dir: &Path) {
    if list(dir).is_empty() && dir.join("run.json").is_file() {
        let _ = write(cfg, dir);
    }
}

/// The result files of the run in `dir`, in order, each with its content.
pub fn list(dir: &Path) -> Vec<(PathBuf, Value)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join(DIR))
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
        .unwrap_or_default();
    files.sort();
    files.into_iter().filter_map(|p| Some((p.clone(), serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?))).collect()
}

/// One line per test case, for the run analysis: status, test case, file, and what went wrong.
pub fn index(dir: &Path) -> String {
    let mut s = String::new();
    for (p, v) in list(dir) {
        let first = v["summary"].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_string();
        s.push_str(&format!(
            "- {} {}: {} ({})\n",
            v["status"].as_str().unwrap_or("?").to_uppercase(),
            v["test_case"].as_str().unwrap_or("?"),
            util::short(&first, 120),
            p.display()
        ));
    }
    s
}

/// The result file of one test case: by its number in the run (`3`), its Test Case ID, or part of its name.
pub fn find(dir: &Path, which: &str) -> Result<(PathBuf, Value)> {
    let all = list(dir);
    if all.is_empty() {
        bail!("the run in {} has no result files per test case (runs from before graphene wrote them)", dir.display());
    }
    let w = which.trim().to_lowercase();
    let hit = |f: &dyn Fn(&(PathBuf, Value)) -> bool| all.iter().filter(|x| f(x)).cloned().collect::<Vec<_>>();
    let by_number = w.parse::<usize>().ok().and_then(|n| all.get(n.wrapping_sub(1)).cloned()).into_iter().collect::<Vec<_>>();
    let by_id = hit(&|(_, v)| v["id"].as_str().is_some_and(|id| id.to_lowercase() == w));
    let by_name = hit(&|(p, v)| {
        v["test_case"].as_str().is_some_and(|n| n.to_lowercase().contains(&w))
            || p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(&w))
    });
    for found in [by_number, by_id, by_name] {
        match found.len() {
            0 => continue,
            1 => return Ok(found.into_iter().next().unwrap()),
            _ => bail!(
                "\"{which}\" matches several test cases: {}",
                found.iter().map(|(p, _)| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect::<Vec<_>>().join(", ")
            ),
        }
    }
    bail!("no test case \"{which}\" in this run. Test cases:\n{}", index(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::{Category, Owner, Severity};
    use crate::session::{FlowRun, RunMeta};

    fn step(index: usize, flow: &str, status: StepStatus, started_ms: u64) -> StepRecord {
        StepRecord {
            index,
            flow: Some(flow.into()),
            feature: Some("Orders".into()),
            action: format!("Step {index}"),
            status,
            duration_ms: 500,
            screenshot: (status == StepStatus::Failed).then(|| format!("screenshots/{index:03}.jpg")),
            screen: Some("Orders".into()),
            error: (status == StepStatus::Failed).then(|| "\"Pay\" not found within 8000 ms. Visible: \"Cart\"".into()),
            findings: if status == StepStatus::Failed { vec!["GF-001".into()] } else { vec![] },
            started_ms,
            controls: vec![],
            touched: vec![],
        }
    }

    #[test]
    fn writes_one_file_per_test_case_with_its_steps_issues_and_calls() {
        let root = std::env::temp_dir().join(format!("graphene-flowreport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join(".graphene/runs/20260101-000000-orders");
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config { root: root.clone(), ..Default::default() };
        let fr = |name: &str, file: &str, passed, first, last| FlowRun {
            name: name.into(),
            file: file.into(),
            attempt: 1,
            passed,
            first_step: first,
            last_step: last,
            ..Default::default()
        };
        let finding = Finding {
            seen_at: vec![],
            devices: vec![],
            id: "GF-001".into(),
            title: "Step failed: Tap \"Pay\"".into(),
            severity: Severity::High,
            category: Category::Functional,
            owner: Owner::Client,
            description: "The step failed.".into(),
            feature: Some("Orders".into()),
            flow: Some("Pay for an order".into()),
            step: Some(4),
            screen: Some("Orders".into()),
            repro: vec![],
            evidence: vec!["screenshots/004.jpg".into()],
            element: None,
            stack_trace: None,
            fix_prompt: None,
            fix_prompt_file: None,
            backend: None,
            related: vec![],
            points: vec![],
            regression: false,
            verification: None,
            source: "graphene".into(),
            key: String::new(),
        };
        let data = RunData {
            meta: RunMeta {
                run_id: "r1".into(),
                device: "Pixel 9".into(),
                mode: "flows".into(),
                flow_runs: vec![
                    fr("Open orders", "/p/flows/open.yaml", true, 1, 2),
                    fr("Pay for an order", "/p/flows/pay.yaml", false, 3, 5),
                ],
                ..Default::default()
            },
            steps: vec![
                step(1, "Open orders", StepStatus::Passed, 1_000),
                step(2, "Open orders", StepStatus::Passed, 2_000),
                step(3, "Pay for an order", StepStatus::Passed, 10_000),
                step(4, "Pay for an order", StepStatus::Failed, 11_000),
                step(5, "Pay for an order", StepStatus::Skipped, 12_000),
            ],
            findings: vec![finding],
        };
        std::fs::write(dir.join("run.json"), serde_json::to_vec(&data).unwrap()).unwrap();
        let call = |endpoint: &str, status, started_ms| ApiCall {
            method: "GET".into(),
            endpoint: endpoint.into(),
            status,
            duration_ms: 80,
            shape: vec![],
            started_ms,
            device: String::new(),
        };
        // A call another device made at the same time (a run on several devices) is not this test case's.
        let elsewhere = ApiCall { device: "iPhone 17".into(), ..call("api.x/elsewhere", 200, 11_300) };
        let api = vec![call("api.x/orders", 200, 1_500), call("api.x/pay", 500, 11_200), call("api.x/old", 200, 0), elsewhere];
        std::fs::write(dir.join("api.json"), serde_json::to_vec(&api).unwrap()).unwrap();

        let files = write(&cfg, &dir).unwrap();
        let names: Vec<String> = files.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["01-open-orders.json", "02-pay-for-an-order.json"]);

        let (_, open) = find(&dir, "1").unwrap();
        assert_eq!(open["status"], "Pass");
        assert_eq!(open["api_calls"].as_array().unwrap().len(), 1, "only the calls made while its steps ran");
        assert!(open["failed_step"].is_null());

        let (_, pay) = find(&dir, "pay").unwrap();
        assert_eq!(pay["status"], "Fail");
        assert_eq!(pay["failed_step"]["n"], 2, "numbered within the test case");
        assert!(
            pay["failed_step"]["screenshot"].as_str().unwrap().starts_with(&std::fs::canonicalize(&dir).unwrap().display().to_string()),
            "absolute paths"
        );
        assert_eq!(pay["steps"].as_array().unwrap().len(), 3);
        assert_eq!(pay["steps"][2]["status"], "skipped");
        assert_eq!(pay["issues"][0]["id"], "GF-001");
        assert_eq!(pay["issues"][0]["step"], 2);
        assert_eq!(pay["api_calls"][0]["endpoint"], "api.x/pay");
        assert_eq!(pay["api_calls"].as_array().unwrap().len(), 1);
        assert!(pay["summary"].as_str().unwrap().starts_with("Step 2 failed"), "{}", pay["summary"]);
        assert!(index(&dir).contains("FAIL Pay for an order"));
        assert!(find(&dir, "nothing like it").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
