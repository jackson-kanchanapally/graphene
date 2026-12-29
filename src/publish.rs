//! Results where the team works: JUnit XML for CI (written with every run), GitHub or Jira issues for
//! findings, a Slack summary.
//!
//! Issues carry a short id (`graphene-id: gf-…`, from the finding's category, flow and title) so a finding seen
//! again gets a comment on its open issue instead of a duplicate. Tokens and webhook URLs are read like flow
//! variables: environment, then the macOS Keychain (service `graphene`), never from a file in the repo.

use anyhow::{Context, Result, bail};
use std::fmt::Write as _;
use std::path::Path;

use crate::config::Config;
use crate::findings::{Finding, Owner, Severity, fingerprint};
use crate::session::{RunData, StepStatus};

fn xml(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// JUnit XML: one test case per flow (failed when a step failed), and one per finding, failed when it is
/// critical or high so CI goes red for serious issues only.
pub fn junit(data: &RunData) -> String {
    let mut flows: Vec<(String, Vec<&crate::session::StepRecord>)> = vec![];
    for s in &data.steps {
        let name = s.flow.clone().unwrap_or_else(|| data.meta.name.clone());
        match flows.iter_mut().find(|(n, _)| *n == name) {
            Some((_, v)) => v.push(s),
            None => flows.push((name, vec![s])),
        }
    }
    let secs = |ms: u64| format!("{:.3}", ms as f64 / 1000.0);
    let suite_name = xml(&format!("{} ({} {})", data.meta.name, data.meta.device, data.meta.os_version));
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"graphene\">\n");
    // A run that was stopped, or a test that could not be run: an error in the words of JUnit, and never a pass.
    let cut_off = |name: &String, steps: &[&crate::session::StepRecord]| {
        data.meta.unfinished.contains(name) && !steps.iter().any(|s| s.status == StepStatus::Failed)
    };
    let errors = data.meta.errors.len() + flows.iter().filter(|(n, v)| cut_off(n, v)).count();
    let idle = |v: &[&crate::session::StepRecord]| v.iter().all(|s| s.status == StepStatus::Skipped);
    let idle_flows = flows.iter().filter(|(_, v)| idle(v)).count();
    let failed_flows = flows.iter().filter(|(_, v)| v.iter().any(|s| s.status == StepStatus::Failed)).count();
    let _ = writeln!(
        out,
        "  <testsuite name=\"{suite_name}\" tests=\"{}\" failures=\"{failed_flows}\" errors=\"{errors}\" skipped=\"{idle_flows}\" time=\"{}\">",
        flows.len() + data.meta.errors.len(),
        secs(data.meta.duration_ms)
    );
    for (name, steps) in &flows {
        let ms: u64 = steps.iter().map(|s| s.duration_ms).sum();
        let _ = write!(out, "    <testcase classname=\"flows\" name=\"{}\" time=\"{}\"", xml(name), secs(ms));
        let log: String = steps
            .iter()
            .map(|s| format!("{}. [{:?}] {}\n", s.index, s.status, s.action))
            .collect::<String>()
            .to_lowercase()
            .replace("[passed]", "[ok]");
        match steps.iter().find(|s| s.status == StepStatus::Failed) {
            Some(f) => {
                let _ = write!(
                    out,
                    ">\n      <failure message=\"{}\">{}</failure>\n      <system-out>{}</system-out>\n    </testcase>\n",
                    xml(&format!("{}: {}", f.action, f.error.clone().unwrap_or_default())),
                    xml(&f.error.clone().unwrap_or_default()),
                    xml(&log)
                );
            }
            None if idle(steps) => {
                let _ = write!(out, ">\n      <skipped message=\"not run: what it needs did not pass\"/>\n    </testcase>\n");
            }
            None if cut_off(name, steps) => {
                let _ = write!(
                    out,
                    ">\n      <error message=\"not finished: the run was stopped\"/>\n      <system-out>{}</system-out>\n    </testcase>\n",
                    xml(&log)
                );
            }
            None => {
                let _ = write!(out, ">\n      <system-out>{}</system-out>\n    </testcase>\n", xml(&log));
            }
        }
    }
    for e in &data.meta.errors {
        let e = xml(e);
        let _ = writeln!(out, "    <testcase classname=\"run\" name=\"{e}\"><error message=\"{e}\"/></testcase>");
    }
    out.push_str("  </testsuite>\n");
    let serious = data.findings.iter().filter(|f| f.severity <= Severity::High).count();
    let _ = writeln!(out, "  <testsuite name=\"{suite_name} findings\" tests=\"{}\" failures=\"{serious}\">", data.findings.len());
    for f in &data.findings {
        let _ =
            write!(out, "    <testcase classname=\"findings.{}\" name=\"{}\"", f.category.as_str(), xml(&format!("{} {}", f.id, f.title)));
        let body = xml(&format!("{} · {} · owner: {}\n\n{}", f.severity.as_str(), f.category.as_str(), f.owner.as_str(), f.description));
        if f.severity <= Severity::High {
            let _ = writeln!(
                out,
                ">\n      <failure message=\"{}\" type=\"{}\">{body}</failure>\n    </testcase>",
                xml(&f.title),
                f.severity.as_str()
            );
        } else {
            let _ = writeln!(out, ">\n      <system-out>{body}</system-out>\n    </testcase>");
        }
    }
    out.push_str("  </testsuite>\n</testsuites>\n");
    out
}

/// A stable short id for a finding, shown on issues to find them again: FNV-1a of its fingerprint.
pub fn issue_id(f: &Finding) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in fingerprint(f).bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("gf-{:08x}", h as u32)
}

fn issue_title(f: &Finding) -> String {
    let t = crate::util::short(&f.title_on(), 110);
    format!("[graphene] {t}")
}

/// Issue body in Markdown (GitHub; Jira shows it as plain text).
pub fn issue_body(f: &Finding, data: &RunData, run_dir: &Path) -> String {
    let m = &data.meta;
    let mut s = format!(
        "**{}** · {} · {}{}\n\n{}\n\n",
        f.severity.as_str(),
        f.category.as_str(),
        match f.owner {
            Owner::Backend => "backend",
            Owner::Client => "app",
            Owner::Unknown => "owner unclear",
        },
        if f.regression { " · **regression** (this step passed in the previous run)" } else { "" },
        crate::network::redact::in_markdown(f.description.trim())
    );
    if !f.repro.is_empty() {
        s.push_str("**Steps to reproduce**\n\n");
        for (i, r) in f.repro.iter().enumerate() {
            let _ = writeln!(s, "{}. {r}", i + 1);
        }
        s.push('\n');
    }
    if let Some(e) = &f.element {
        let _ = write!(s, "**Element:** `{e}`\n\n");
    }
    if let Some(b) = &f.backend {
        let _ = write!(
            s,
            "**API call:** `{} {}` → {} in {} ms\n\n```\n{}\n```\n\n",
            b.method,
            b.url,
            b.status,
            b.duration_ms,
            crate::util::truncate(&b.response_excerpt, 1500)
        );
    }
    if let Some(st) = &f.stack_trace {
        let _ = write!(s, "<details><summary>Stack trace</summary>\n\n```\n{}\n```\n</details>\n\n", crate::util::truncate(st, 4000));
    }
    if let Some(p) = &f.fix_prompt {
        let _ = write!(
            s,
            "<details><summary>Fix prompt for an AI coding agent</summary>\n\n```\n{}\n```\n</details>\n\n",
            crate::util::truncate(p, 6000)
        );
    }
    let _ = write!(
        s,
        "**Found on** {} ({} {}) · app `{}`{} · run `{}`\nEvidence: `{}`\n\ngraphene-id: {}\n",
        m.device,
        m.platform,
        m.os_version,
        m.app_id,
        m.app_version.as_ref().map(|v| format!(" v{v}")).unwrap_or_default(),
        m.run_id,
        std::fs::canonicalize(run_dir).unwrap_or(run_dir.to_path_buf()).display(),
        issue_id(f)
    );
    without_own_paths(&s, run_dir)
}

/// Where the project lies on this computer, and whose it is, is nothing for an issue that others read: paths from the
/// project's folder on.
fn without_own_paths(text: &str, run_dir: &Path) -> String {
    let run = std::fs::canonicalize(run_dir).unwrap_or(run_dir.to_path_buf());
    let mut out = text.to_string();
    if let Some(root) = run.ancestors().find(|a| a.join(crate::config::WORKSPACE).is_dir()).filter(|r| r.parent().is_some()) {
        out = out.replace(&format!("{}/", root.display()), "");
    }
    match std::env::var("HOME").ok().filter(|h| h.len() > 1) {
        Some(h) => out.replace(&h, "~"),
        None => out,
    }
}

/// Findings at or above the configured severity.
fn selected<'a>(cfg: &Config, data: &'a RunData, min: Option<&str>) -> Vec<&'a Finding> {
    let min = Severity::parse(min.unwrap_or(&cfg.integrations.min_severity));
    let mut v: Vec<&Finding> = data.findings.iter().filter(|f| f.severity <= min).collect();
    v.sort_by_key(|f| (f.severity, f.id.clone()));
    v
}

pub struct Published {
    pub created: Vec<String>,
    pub updated: Vec<String>,
}

impl Published {
    pub fn summary(&self) -> String {
        let mut s = String::new();
        for c in &self.created {
            let _ = writeln!(s, "created: {c}");
        }
        for u in &self.updated {
            let _ = writeln!(s, "seen again (commented): {u}");
        }
        if s.is_empty() {
            s.push_str("nothing to publish (no findings at or above the minimum severity)\n");
        }
        s
    }
}

fn gh(args: &[&str], stdin: Option<&str>) -> Result<String> {
    use std::io::Write;
    let mut child = std::process::Command::new("gh")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("GitHub issues need the GitHub CLI: install `gh` and run `gh auth login`")?;
    if let Some(text) = stdin {
        child.stdin.take().context("gh stdin")?.write_all(text.as_bytes())?;
    }
    drop(child.stdin.take());
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("gh {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn github(cfg: &Config, data: &RunData, run_dir: &Path, min: Option<&str>, dry_run: bool) -> Result<Published> {
    let repo: Vec<String> = cfg.integrations.github_repo.iter().flat_map(|r| ["--repo".to_string(), r.clone()]).collect();
    let repo: Vec<&str> = repo.iter().map(String::as_str).collect();
    let mut p = Published { created: vec![], updated: vec![] };
    for f in selected(cfg, data, min) {
        let id = issue_id(f);
        let title = issue_title(f);
        let body = issue_body(f, data, run_dir);
        if dry_run {
            p.created.push(format!("(dry run) {title}  [{id}]\n{body}"));
            continue;
        }
        let mut search = vec!["issue", "list", "--state", "open", "--search"];
        let q = format!("\"graphene-id: {id}\" in:body");
        search.extend([q.as_str(), "--json", "number,url", "--jq", ".[0].url // \"\""]);
        search.extend(&repo);
        let existing = gh(&search, None)?;
        if !existing.is_empty() {
            let note = format!("Seen again in run `{}` on {} ({}).", data.meta.run_id, data.meta.device, data.meta.os_version);
            let mut args = vec!["issue", "comment", existing.as_str(), "--body-file", "-"];
            args.extend(&repo);
            gh(&args, Some(&note))?;
            p.updated.push(existing);
            continue;
        }
        let mut args = vec!["issue", "create", "--title", title.as_str(), "--body-file", "-"];
        args.extend(&repo);
        let labels: Vec<String> = cfg.integrations.github_labels.iter().flat_map(|l| ["--label".to_string(), l.clone()]).collect();
        let mut with_labels = args.clone();
        with_labels.extend(labels.iter().map(String::as_str));
        // A label the repo does not have makes `gh` fail: create the issue without labels then.
        let url = match gh(&with_labels, Some(&body)) {
            Ok(u) => u,
            Err(e) if e.to_string().contains("label") => gh(&args, Some(&body))?,
            Err(e) => return Err(e),
        };
        p.created.push(url);
    }
    Ok(p)
}

#[cfg(feature = "ai")]
fn http(method: &str, url: &str, auth: Option<&str>, body: Option<&serde_json::Value>) -> Result<(u16, String)> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(std::time::Duration::from_secs(30))).build().into();
    let (status, mut resp) = match method {
        "GET" => {
            let mut r = agent.get(url).header("accept", "application/json");
            if let Some(a) = auth {
                r = r.header("authorization", a);
            }
            let resp = r.call()?;
            (resp.status().as_u16(), resp)
        }
        _ => {
            let mut r = agent.post(url).header("content-type", "application/json");
            if let Some(a) = auth {
                r = r.header("authorization", a);
            }
            let resp = r.send_json(body.cloned().unwrap_or_default())?;
            (resp.status().as_u16(), resp)
        }
    };
    Ok((status, resp.body_mut().read_to_string().unwrap_or_default()))
}

#[cfg(not(feature = "ai"))]
fn http(_method: &str, _url: &str, _auth: Option<&str>, _body: Option<&serde_json::Value>) -> Result<(u16, String)> {
    bail!("graphene was built without HTTP support (the `ai` feature)")
}

fn var(name: &str, what: &str) -> Result<String> {
    crate::util::lookup_var(name, &Default::default()).filter(|v| !v.trim().is_empty()).with_context(|| {
        format!(
            "{what}: set {name} in the environment, or store it once in the macOS Keychain: \
             `security add-generic-password -U -s {} -a {name} -w`",
            crate::util::KEYCHAIN_SERVICE
        )
    })
}

pub fn jira(cfg: &Config, data: &RunData, run_dir: &Path, min: Option<&str>, dry_run: bool) -> Result<Published> {
    let i = &cfg.integrations;
    let url =
        i.jira_url.clone().or_else(|| crate::util::lookup_var("JIRA_URL", &Default::default())).context("set integrations.jira_url")?;
    let project = i.jira_project.clone().context("set integrations.jira_project (the project key, e.g. APP)")?;
    let mut p = Published { created: vec![], updated: vec![] };
    let todo = selected(cfg, data, min);
    if dry_run {
        for f in todo {
            p.created.push(format!("(dry run) {} {}  [{}]", project, issue_title(f), issue_id(f)));
        }
        return Ok(p);
    }
    let email = i
        .jira_email
        .clone()
        .or_else(|| crate::util::lookup_var("JIRA_EMAIL", &Default::default()))
        .context("set integrations.jira_email")?;
    let token = var("JIRA_TOKEN", "Jira needs an API token")?;
    use base64::Engine;
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{email}:{token}")));
    let base = url.trim_end_matches('/');
    for f in todo {
        let id = issue_id(f);
        let jql = format!("project = \"{project}\" AND text ~ \"{id}\" AND statusCategory != Done");
        let q: String =
            jql.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
        let (st, text) = http("GET", &format!("{base}/rest/api/2/search?maxResults=1&fields=key&jql={q}"), Some(&auth), None)?;
        if st == 401 || st == 403 {
            bail!("Jira refused the credentials ({st})");
        }
        let found = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["issues"][0]["key"].as_str().map(str::to_string));
        if let Some(key) = found {
            let note = serde_json::json!({"body": format!("Seen again in run {} on {} ({}).", data.meta.run_id, data.meta.device, data.meta.os_version)});
            http("POST", &format!("{base}/rest/api/2/issue/{key}/comment"), Some(&auth), Some(&note))?;
            p.updated.push(format!("{base}/browse/{key}"));
            continue;
        }
        let body = serde_json::json!({"fields": {
            "project": {"key": project},
            "summary": issue_title(f),
            "description": issue_body(f, data, run_dir),
            "issuetype": {"name": i.jira_issue_type},
            "labels": ["graphene"],
        }});
        let (st, text) = http("POST", &format!("{base}/rest/api/2/issue"), Some(&auth), Some(&body))?;
        if !(200..300).contains(&st) {
            bail!("Jira did not create the issue ({st}): {}", crate::util::short(&text, 400));
        }
        let key =
            serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["key"].as_str().map(str::to_string)).unwrap_or_default();
        p.created.push(format!("{base}/browse/{key}"));
    }
    Ok(p)
}

/// A short run summary for chat.
pub fn slack_text(data: &RunData, run_dir: &Path) -> String {
    let m = &data.meta;
    let icon = match m.status.as_str() {
        "passed" => ":white_check_mark:",
        "passed_with_issues" => ":large_yellow_circle:",
        "failed" => ":x:",
        _ => ":warning:",
    };
    let failed = data.steps.iter().filter(|s| s.status == StepStatus::Failed).count();
    let mut s = format!(
        "{icon} *{}* on {} ({} {}): *{}* · {} steps, {failed} failed · {} findings\n",
        m.name,
        m.device,
        m.platform,
        m.os_version,
        m.status.replace('_', " "),
        data.steps.len(),
        data.findings.len()
    );
    if let Some(c) = crate::compare::load(run_dir) {
        let _ = writeln!(s, "{}", c.headline());
    }
    let mut fs: Vec<&Finding> = data.findings.iter().collect();
    fs.sort_by_key(|f| (f.severity, f.id.clone()));
    for f in fs.iter().take(8) {
        let _ = writeln!(s, "• `{}` {} {}{}", f.id, f.severity.as_str(), f.title_on(), if f.regression { " _(regression)_" } else { "" });
    }
    if fs.len() > 8 {
        let _ = writeln!(s, "…and {} more", fs.len() - 8);
    }
    let _ = write!(s, "Run folder: `{}`", std::fs::canonicalize(run_dir).unwrap_or(run_dir.to_path_buf()).display());
    without_own_paths(&s, run_dir)
}

pub fn slack(cfg: &Config, data: &RunData, run_dir: &Path, dry_run: bool) -> Result<Published> {
    let text = slack_text(data, run_dir);
    if dry_run {
        return Ok(Published { created: vec![format!("(dry run) Slack message:\n{text}")], updated: vec![] });
    }
    let url = var(&cfg.integrations.slack_webhook_var, "Slack needs an incoming-webhook URL")?;
    let (st, body) = http("POST", &url, None, Some(&serde_json::json!({"text": text})))?;
    if !(200..300).contains(&st) {
        bail!("Slack refused the message ({st}): {}", crate::util::short(&body, 200));
    }
    Ok(Published { created: vec!["Slack message sent".into()], updated: vec![] })
}

/// Publish to each target (`github`, `jira`, `slack`).
pub fn publish(cfg: &Config, targets: &[String], run_dir: &Path, min: Option<&str>, dry_run: bool) -> Result<String> {
    let data = RunData::load(run_dir)?;
    let mut out = String::new();
    for t in targets {
        let p = match t.trim().to_ascii_lowercase().as_str() {
            "github" | "gh" => github(cfg, &data, run_dir, min, dry_run),
            "jira" => jira(cfg, &data, run_dir, min, dry_run),
            "slack" => slack(cfg, &data, run_dir, dry_run),
            o => bail!("unknown target `{o}` (github, jira, slack)"),
        }
        .with_context(|| format!("publishing to {t}"))?;
        let _ = writeln!(out, "{t}:\n{}", p.summary());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::Category;
    use crate::session::{RunMeta, StepRecord};

    fn data() -> RunData {
        let step = |i, action: &str, status| StepRecord {
            index: i,
            flow: Some("Login".into()),
            feature: None,
            action: action.into(),
            status,
            duration_ms: 500,
            screenshot: None,
            screen: None,
            error: (status == StepStatus::Failed).then(|| "\"Welcome\" not found within 8000 ms".to_string()),
            findings: vec![],
            started_ms: 0,
            controls: vec![],
            touched: vec![],
        };
        let mut f = Finding::new("Crash: <NullPointer> & more", Severity::Critical, Category::Crash, Owner::Client, "boom");
        f.id = "GF-001".into();
        f.flow = Some("Login".into());
        let mut g = Finding::new("Small touch target", Severity::Low, Category::Accessibility, Owner::Client, "tiny");
        g.id = "GF-002".into();
        RunData {
            meta: RunMeta { name: "login".into(), device: "Pixel".into(), run_id: "r1".into(), ..Default::default() },
            steps: vec![step(1, "Tap \"Sign in\"", StepStatus::Passed), step(2, "Verify \"Welcome\" is visible", StepStatus::Failed)],
            findings: vec![f, g],
        }
    }

    #[test]
    fn junit_marks_failed_flows_and_serious_findings() {
        let x = junit(&data());
        assert!(x.contains("tests=\"1\" failures=\"1\""), "{x}");
        assert!(x.contains("<failure message=\"Verify &quot;Welcome&quot; is visible"));
        assert!(x.contains("findings\" tests=\"2\" failures=\"1\""));
        assert!(x.contains("GF-001 Crash: &lt;NullPointer&gt; &amp; more"));
    }

    #[test]
    fn a_run_that_was_stopped_is_an_error_for_ci() {
        let step = |index: usize, flow: &str| -> crate::session::StepRecord {
            let s = serde_json::json!({"index": index, "flow": flow, "action": "Tap", "status": "passed", "duration_ms": 1, "findings": [], "started_ms": 1});
            serde_json::from_value(s).unwrap()
        };
        let meta = crate::session::RunMeta {
            status: "error".into(),
            errors: vec!["stopped <early>".into()],
            unfinished: vec!["Check out".into()],
            ..Default::default()
        };
        let x = junit(&RunData { meta, steps: vec![step(1, "Search"), step(2, "Check out")], findings: vec![] });
        assert!(x.contains("tests=\"3\" failures=\"0\" errors=\"2\""), "{x}");
        let of = |name: &str| x.split("<testcase").find(|t| t.contains(&format!("name=\"{name}\""))).unwrap().to_string();
        assert!(
            !of("Search").contains("<error") && of("Check out").contains("<error") && of("stopped &lt;early&gt;").contains("<error"),
            "{x}"
        );
    }

    #[test]
    fn issue_ids_are_stable_and_ignore_numbers() {
        let d = data();
        let a = issue_id(&d.findings[0]);
        let mut changed = d.findings[0].clone();
        changed.id = "GF-009".into();
        changed.description = "other".into();
        assert_eq!(a, issue_id(&changed));
        assert!(a.starts_with("gf-") && a.len() == 11);
        assert!(issue_body(&d.findings[0], &d, Path::new("/runs/r1")).contains(&format!("graphene-id: {a}")));
        let s = slack_text(&d, Path::new("/runs/r1"));
        assert!(s.contains("`GF-001` critical"), "{s}");
    }
}
