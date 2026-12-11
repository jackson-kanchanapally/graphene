//! High-level test modes on top of [`Session`]: flows, scenarios, smoke.

use anyhow::{Result, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::flow::{self, Action, Flow};
use crate::scenario;
use crate::session::{FlowRun, Session, SetupState, StuckStep};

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
    // A flow that starts from a setup state begins with the app open in that state.
    let mut start = start;
    if start == 0 {
        if let Some(name) = &f.setup {
            if let Err(why) = prepare(s, name, f.source.as_deref()) {
                s.set_flow(Some(f.name.clone()), f.feature.clone());
                if !s.quiet {
                    eprintln!("▶ {}  ✗ skipped: {why}", f.name);
                }
                for a in &f.steps {
                    s.skip(a);
                }
                return FlowResult { name: f.name.clone(), passed: false, steps: 0, failed_step: Some(why), mode: "flow".into() };
            }
            // The app is already open in that state: relaunching (or clearing it) would only undo that.
            start = f.steps.iter().take_while(|a| matches!(a, Action::Stop | Action::Launch { .. })).count();
        }
    }
    s.set_flow(Some(f.name.clone()), f.feature.clone());
    if !s.quiet {
        eprintln!(
            "▶ {}{}{}",
            f.name,
            f.feature.as_ref().map(|x| format!("  [{x}]")).unwrap_or_default(),
            f.setup.as_ref().map(|x| format!("  (from setup \"{x}\")")).unwrap_or_default()
        );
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
            failed = Some(out.action.clone());
            // An element that is gone and could not be healed: noted with the screen it was looked for on, so the
            // flow can be repaired after the run (or the driving AI redoes the step by hand).
            let lost = out.error.as_deref().is_some_and(|e| e.contains("not found within"));
            if let (true, Some(path), Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. }) = (lost, &f.source, a)
            {
                s.pending_heal = Some((path.clone(), i, a.describe(), out.index));
                let (screen, elements) = s.screen_listing();
                s.meta.stuck.push(StuckStep {
                    flow: f.name.clone(),
                    file: std::fs::canonicalize(path).unwrap_or(path.clone()).display().to_string(),
                    step: i + 1,
                    action: out.action.clone(),
                    run_step: out.index,
                    screen,
                    screenshot: out.screenshot.clone(),
                    elements,
                });
            }
        }
    }
    s.replaying = None;
    if failed.is_none() && ran > 0 {
        s.flow_evidence();
    }
    FlowResult { name: f.name.clone(), passed: failed.is_none(), steps: ran, failed_step: failed, mode: "flow".into() }
}

/// Bring the app into the state the setup flow `name` leaves it in: put back the state saved earlier in this run,
/// or run the setup flow (once) and save the state it leaves. Leaves the app open.
fn prepare(s: &mut Session, name: &str, flow_file: Option<&Path>) -> std::result::Result<(), String> {
    let app = s.app.clone();
    match s.states.get(name).cloned() {
        Some(SetupState::Failed(why)) => return Err(why),
        Some(SetupState::Saved(dir)) => {
            let t0 = std::time::Instant::now();
            match s.device.restore_app_data(&app, &dir) {
                Ok(true) => {
                    launch_quietly(s, format!("Launch app (setup \"{name}\" restored)"));
                    // The setup's last check tells whether the restored state is still good (a sign-in can expire).
                    let ready = setup_flow(s, name, flow_file).ok().and_then(|f| ready_check(&f));
                    match ready {
                        Some((sel, ms)) if !s.visible_within(&sel, ms) => {
                            s.meta.notes.push(format!(
                                "The saved state of setup \"{name}\" no longer showed {}: ran the setup again.",
                                sel.describe()
                            ));
                        }
                        _ => {
                            if !s.quiet {
                                eprintln!("  ↺ setup \"{name}\" restored in {:.1}s", t0.elapsed().as_secs_f64());
                            }
                            return Ok(());
                        }
                    }
                }
                Ok(false) => {}
                Err(e) => s.meta.notes.push(format!("Could not restore setup \"{name}\" ({e:#}): ran the setup again.")),
            }
        }
        Some(SetupState::NotSaved) | None => {}
    }
    let f = match setup_flow(s, name, flow_file) {
        Ok(f) => f,
        Err(e) => {
            let why = format!("{e:#}");
            s.states.insert(name.into(), SetupState::Failed(why.clone()));
            return Err(why);
        }
    };
    // Marked failed while it runs, so a setup that names itself does not loop.
    s.states.insert(name.into(), SetupState::Failed(format!("setup \"{name}\" needs itself")));
    let mut setup = f.clone();
    setup.name = format!("Setup: {}", f.name);
    let r = run_flow_from(s, &setup, 0);
    if !r.passed {
        let why = format!("setup \"{name}\" failed at: {}", r.failed_step.unwrap_or_default());
        s.states.insert(name.into(), SetupState::Failed(why.clone()));
        return Err(why);
    }
    // Save the state it leaves, for the next flow that needs it.
    let dir = s.states_dir().join(crate::util::slug(name));
    let state = match s.device.save_app_data(&app, &dir) {
        Ok(true) => {
            launch_quietly(s, format!("Launch app (setup \"{name}\" saved)"));
            SetupState::Saved(dir)
        }
        Ok(false) => {
            s.meta.notes.push(format!(
                "This device can't save app data (Android needs a debug build; physical iPhones can't), so flows using setup \"{name}\" repeat its steps."
            ));
            SetupState::NotSaved
        }
        Err(e) => {
            s.meta.notes.push(format!("Could not save the app state after setup \"{name}\" ({e:#}): flows using it repeat its steps."));
            let _ = s.device.launch(&app, false);
            SetupState::NotSaved
        }
    };
    s.states.insert(name.into(), state);
    Ok(())
}

/// Launch the app as a step of its own that is not recorded: it is not part of any flow.
fn launch_quietly(s: &mut Session, label: String) {
    let was = std::mem::replace(&mut s.record, false);
    s.perform_labeled(&Action::Launch { clear_state: false }, Some(label));
    s.record = was;
}

/// The setup flow `name`: a path, or `<name>.yaml` in a `setup/` folder next to the flow or in `flows.setup_dir`.
fn setup_flow(s: &Session, name: &str, flow_file: Option<&Path>) -> Result<Flow> {
    let flow_dir = flow_file.and_then(Path::parent).map(Path::to_path_buf);
    let mut candidates = vec![];
    if name.ends_with(".yaml") || name.ends_with(".yml") {
        if let Some(d) = &flow_dir {
            candidates.push(d.join(name));
        }
        candidates.push(s.cfg.resolve(name));
    } else {
        let slug = crate::util::slug(name);
        let dirs: Vec<PathBuf> = flow_dir.iter().map(|d| d.join("setup")).chain([s.cfg.resolve(&s.cfg.flows.setup_dir)]).collect();
        for d in dirs {
            for n in [name, slug.as_str()] {
                for ext in ["yaml", "yml"] {
                    candidates.push(d.join(format!("{n}.{ext}")));
                }
            }
        }
    }
    let Some(path) = candidates.iter().find(|p| p.is_file()) else {
        bail!(
            "no setup flow named \"{name}\": put it in {}",
            candidates.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" or ")
        );
    };
    flow::parse_flow(&std::fs::read_to_string(path)?, Some(path))
}

/// What a restored state must show: the setup flow's last check.
fn ready_check(f: &Flow) -> Option<(crate::ui::Selector, u64)> {
    f.steps.iter().rev().find_map(|a| match a {
        Action::AssertVisible { target, timeout } | Action::WaitFor { target, timeout } => {
            Some((target.clone(), timeout.unwrap_or(5000).max(5000)))
        }
        _ => None,
    })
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

/// Like [`run_file`], starting a YAML flow at step `start` (0-based). A whole run is recorded with its time in
/// `flow_runs`.
pub fn run_file_from(s: &mut Session, path: &Path, force_ai: bool, start: usize) -> Result<FlowResult> {
    let (t0, first_step) = (std::time::Instant::now(), s.steps.len() + 1);
    let (r, case) = run_file_inner(s, path, force_ai, start)?;
    if start == 0 {
        s.meta.flow_runs.push(FlowRun {
            case,
            name: r.name.clone(),
            file: std::fs::canonicalize(path).unwrap_or(path.to_path_buf()).display().to_string(),
            variant: s.variant.clone().unwrap_or_default(),
            attempt: 1,
            passed: r.passed,
            duration_ms: t0.elapsed().as_millis() as u64,
            first_step,
            last_step: s.steps.len(),
            device: String::new(),
        });
    }
    Ok(r)
}

fn run_file_inner(s: &mut Session, path: &Path, force_ai: bool, start: usize) -> Result<(FlowResult, flow::TestCase)> {
    let text = std::fs::read_to_string(path)?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let source = std::fs::canonicalize(path).unwrap_or(path.to_path_buf()).display().to_string();
    if matches!(ext, "md" | "txt") {
        let (name, feature, case, body) = scenario::meta(&text);
        let name = name.unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        s.meta.sources.insert(name.clone(), source);
        return Ok((run_scenario(s, &name, feature.or_else(|| s.feature.clone()), &body, force_ai)?, case));
    }
    let mut f = flow::parse_flow(&text, Some(path))?;
    s.meta.sources.insert(f.name.clone(), source);
    if f.feature.is_none() {
        f.feature = s.feature.clone();
    }
    let mut case = f.case.clone();
    if case.precondition.is_none() {
        case.precondition = f.setup.as_ref().map(|x| format!("Starts from the setup \"{x}\""));
    }
    Ok((run_flow_from(s, &f, start), case))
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
