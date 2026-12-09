//! High-level test modes on top of [`Session`]: flows, scenarios, smoke.

use anyhow::{Result, bail};
use serde::Serialize;
use std::path::Path;

use crate::flow::{self, Action, Flow};
use crate::scenario;
use crate::session::Session;

#[derive(Debug, Clone, Serialize)]
pub struct FlowResult {
    pub name: String,
    pub passed: bool,
    pub steps: usize,
    pub failed_step: Option<String>,
    pub mode: String,
}

pub fn run_flow(s: &mut Session, f: &Flow) -> FlowResult {
    run_flow_from(s, f, 0)
}

/// Run a flow from step `start` (0-based), e.g. to continue after a step was redone by hand.
pub fn run_flow_from(s: &mut Session, f: &Flow, start: usize) -> FlowResult {
    s.set_flow(Some(f.name.clone()), f.feature.clone());
    if !s.quiet {
        eprintln!("▶ {}{}", f.name, f.feature.as_ref().map(|x| format!("  [{x}]")).unwrap_or_default());
    }
    let mut failed: Option<String> = None;
    let mut ran = 0;
    for (i, a) in f.steps.iter().enumerate().skip(start) {
        if failed.is_some() && !f.continue_on_failure {
            for rest in &f.steps[i..] {
                s.skip(rest);
            }
            break;
        }
        s.replaying = Some((f.source.clone(), i));
        let out = s.perform(a);
        ran += 1;
        if !out.ok && failed.is_none() {
            failed = Some(out.action);
            // An element that is gone and could not be healed: the driving AI can redo the step by hand.
            let lost = out.error.as_deref().is_some_and(|e| e.contains("not found within"));
            if let (true, Some(path), Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. }) = (lost, &f.source, a)
            {
                s.pending_heal = Some((path.clone(), i, a.describe(), out.index));
            }
        }
    }
    s.replaying = None;
    FlowResult { name: f.name.clone(), passed: failed.is_none(), steps: ran, failed_step: failed, mode: "flow".into() }
}

/// Run a plain-English scenario: deterministic when every clause compiles,
/// otherwise via the built-in AI agent.
pub fn run_scenario(s: &mut Session, name: &str, feature: Option<String>, text: &str, force_ai: bool) -> Result<FlowResult> {
    let compiled = scenario::compile(text);
    if compiled.clauses.is_empty() {
        bail!("scenario is empty");
    }
    if compiled.complete() && !force_ai {
        let mut steps = compiled.actions();
        if !matches!(steps.first(), Some(Action::Launch { .. })) {
            steps.insert(0, Action::Launch { clear_state: false });
        }
        let f = Flow { name: name.into(), feature, steps, ..Default::default() };
        return Ok(run_flow(s, &f));
    }
    if !crate::agent::configured(&s.cfg.ai) {
        bail!(
            "these scenario lines need AI interpretation:\n  - {}\n\nOptions:\n  • run graphene from your AI harness (Claude Code, Codex, OpenCode…) via MCP — the harness drives the steps, no API key needed\n  • enable the built-in agent: `ant auth login` (or set ANTHROPIC_API_KEY), or configure `ai.provider`/`ai.base_url` in graphene.yaml\n  • rephrase using explicit steps, e.g. tap \"Sign in\", enter \"x\" into Email, verify \"Welcome\" is shown\n\nParsed plan:\n{}",
            compiled.unresolved().join("\n  - "),
            compiled.plan()
        );
    }
    s.set_flow(Some(name.into()), feature);
    if !s.quiet {
        eprintln!("▶ {name}  (AI agent: {})", s.cfg.ai.model);
    }
    // Start from the app's launch screen unless the scenario handles it.
    if !matches!(compiled.clauses.first().and_then(|c| c.action.clone()), Some(Action::Launch { .. })) {
        s.perform(&Action::Launch { clear_state: false });
    }
    let r = crate::agent::run(s, text, Some(&compiled.plan()))?;
    Ok(FlowResult {
        name: name.into(),
        passed: r.verdict == "pass",
        steps: r.steps,
        failed_step: (r.verdict != "pass").then(|| format!("{}: {}", r.verdict, r.summary)),
        mode: "ai-agent".into(),
    })
}

/// Load and run one file: YAML flow or a .md/.txt scenario.
pub fn run_file(s: &mut Session, path: &Path, force_ai: bool) -> Result<FlowResult> {
    run_file_from(s, path, force_ai, 0)
}

/// Like [`run_file`], starting a YAML flow at step `start` (0-based).
pub fn run_file_from(s: &mut Session, path: &Path, force_ai: bool, start: usize) -> Result<FlowResult> {
    let text = std::fs::read_to_string(path)?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let source = std::fs::canonicalize(path).unwrap_or(path.to_path_buf()).display().to_string();
    if matches!(ext, "md" | "txt") {
        let (name, feature, body) = scenario::meta(&text);
        let name = name.unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        s.meta.sources.insert(name.clone(), source);
        return run_scenario(s, &name, feature.or_else(|| s.feature.clone()), &body, force_ai);
    }
    let mut f = flow::parse_flow(&text, Some(path))?;
    s.meta.sources.insert(f.name.clone(), source);
    if f.feature.is_none() {
        f.feature = s.feature.clone();
    }
    Ok(run_flow_from(s, &f, start))
}

/// Quick health check: launch, settle, screenshot, checks, crash/API triage.
pub fn smoke(s: &mut Session) -> FlowResult {
    s.record = false;
    let f = Flow {
        name: "Smoke test".into(),
        feature: s.feature.clone(),
        steps: vec![Action::Launch { clear_state: false }, Action::Wait(2000), Action::CheckUi, Action::Screenshot(Some("home".into()))],
        ..Default::default()
    };
    run_flow(s, &f)
}
