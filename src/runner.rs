//! High-level test modes on top of [`Session`]: flows, scenarios, smoke.

use anyhow::{Result, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::flow::{self, Action, Block, Flow};
use crate::scenario;
use crate::session::{FlowRun, Session, SetupState, StepOutcome, StuckStep};
use crate::term;

/// How often `repeat: { while: … }` goes round when its condition never changes.
const MOST_ROUNDS: u32 = 200;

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

/// Run one step of a flow, which may be made of others.
pub fn run_step(s: &mut Session, a: &Action, label: Option<&str>) -> StepOutcome {
    match a {
        Action::Block(b) => run_block(s, b),
        Action::Late(l) => match l.resolve(&s.live) {
            Ok(steps) => run_steps(s, &steps, label),
            Err(e) => s.perform(&Action::Invalid(l.describe(), format!("{e:#}"))),
        },
        // Set earlier in this run, and nothing has undone them.
        Action::Permissions(p) if s.has_permissions(p) => fine(s, a.describe()),
        Action::InApp(app, a) => s.in_app(Some(app), a, label.map(str::to_string)),
        // (These are about the flow's own app, also while it is in another.)
        Action::Launch { .. } | Action::Stop | Action::ClearState | Action::Permissions(_) if s.is_away() => {
            s.in_app(None, a, label.map(str::to_string))
        }
        a => s.perform_labeled(a, label.map(str::to_string)),
    }
}

/// The outcome of steps that ended well.
fn fine(s: &Session, action: String) -> StepOutcome {
    StepOutcome { index: s.steps.len(), ok: true, action, error: None, screenshot: None, new_findings: vec![] }
}

/// Run steps one after the other, up to the first that fails.
fn run_steps(s: &mut Session, steps: &[Action], label: Option<&str>) -> StepOutcome {
    for a in steps {
        let out = run_step(s, a, label.filter(|_| steps.len() == 1));
        if !out.ok {
            return out;
        }
    }
    fine(s, label.map_or_else(String::new, str::to_string))
}

fn run_block(s: &mut Session, b: &Block) -> StepOutcome {
    // (A block's label names its only step, or heads its steps in the log.)
    let label = b.label.as_deref();
    let all = |s: &mut Session, conds: &[crate::flow::Cond]| -> Result<bool> {
        for c in conds {
            if !s.holds(c)? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let broken = |s: &mut Session, e: anyhow::Error| s.perform(&Action::Invalid(b.describe(), format!("{e:#}")));
    match all(s, &b.when) {
        Ok(true) => {}
        Ok(false) => {
            s.log(&format!("       ({}: no)", b.describe()));
            return run_steps(s, &b.otherwise, None);
        }
        Err(e) => return broken(s, e),
    }
    // Something optional that is not there: found out from the screen, instead of by waiting for it in full.
    if let (true, [one]) = (b.optional, b.steps.as_slice()) {
        if one.target().is_some_and(|t| t.point.is_none() && !s.shows(t, true)) {
            s.skip(one);
            s.log(&format!("       ({}: not there, and optional)", label.map_or_else(|| one.describe(), str::to_string)));
            return fine(s, b.describe());
        }
    }
    // (A sub-flow that passes is one line: its steps are shown only when one fails.)
    let first = s.steps.len() + 1;
    let folding = label.is_some() && b.steps.len() > 1 && s.fold();
    let t0 = std::time::Instant::now();
    if let (Some(l), true) = (label, b.steps.len() > 1) {
        s.log(&format!("     {l}"));
    }
    let out = run_block_steps(s, b, label);
    if folding {
        let last = s.steps.len();
        let name = label.unwrap_or_default();
        let name = name.strip_prefix("Run ").unwrap_or(name);
        let steps = if last > first { format!("{first}-{last}") } else { format!("{first}") };
        let p = term::err();
        let many = if last > first { format!("{name} ({} steps)", last - first + 1) } else { name.to_string() };
        s.unfold(
            out.ok.then(|| if p.on() { p.step('✓', &first.to_string(), &many, t0.elapsed()) } else { format!("  {steps:>3}. {name}  ✓") }),
        );
    }
    out
}

/// A block's steps, as many times and with as many retries as it says.
fn run_block_steps(s: &mut Session, b: &Block, label: Option<&str>) -> StepOutcome {
    let all = |s: &mut Session, conds: &[crate::flow::Cond]| -> Result<bool> {
        for c in conds {
            if !s.holds(c)? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let broken = |s: &mut Session, e: anyhow::Error| s.perform(&Action::Invalid(b.describe(), format!("{e:#}")));
    let was = s.lenient;
    let mut out = fine(s, b.describe());
    for _ in 0..b.times.unwrap_or(if b.whilst.is_empty() { 1 } else { MOST_ROUNDS }) {
        match all(s, &b.whilst) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => return broken(s, e),
        }
        for attempt in 0..=b.retries {
            s.lenient = was || b.optional || attempt < b.retries;
            out = run_steps(s, &b.steps, label);
            s.lenient = was;
            if out.ok {
                break;
            }
        }
        if !out.ok {
            break;
        }
    }
    if !out.ok && b.optional { fine(s, b.describe()) } else { out }
}

/// A test that can't be run as things are: its steps are listed as such, and it has neither passed nor failed.
fn not_run(s: &mut Session, f: &Flow, why: String) -> FlowResult {
    s.set_flow(Some(f.name.clone()), f.feature.clone());
    if !s.quiet {
        term::gap();
        eprintln!("▶ {}\n       – not run: {why}", f.name);
    }
    for a in &f.steps {
        s.skip(a);
    }
    FlowResult { name: f.name.clone(), passed: false, steps: 0, failed_step: Some(why), mode: NOT_RUN.into() }
}

const NOT_RUN: &str = "not run";

/// Run a flow from step `start` (0-based), e.g. to continue after a step was redone by hand.
pub fn run_flow_from(s: &mut Session, f: &Flow, start: usize) -> FlowResult {
    // A flow that starts from a setup state begins with the app open in that state.
    let mut start = start;
    if start == 0 {
        if let Some(name) = &f.setup {
            if let Err(why) = prepare(s, name, f.source.as_deref()) {
                return not_run(s, f, why);
            }
            // The app is already open in that state: relaunching (or clearing it) would only undo that.
            start = f.steps.iter().take_while(|a| matches!(a, Action::Stop | Action::Launch { .. })).count();
        }
    }
    s.set_flow(Some(f.name.clone()), f.feature.clone());
    s.expected_failures = f.expected_failures.clone();
    if let Some(app) = &f.app {
        s.use_app(app);
    }
    // (Continued after a step: what the steps before it touched was saved, or not, when they ran.)
    s.begin_known(f.source.as_deref());
    if start == 0 {
        s.begin_flow_vars(f.imported.then_some(crate::compat::FIND_MS));
    }
    if !s.quiet {
        term::gap();
        eprintln!(
            "▶ {}{}{}",
            f.name,
            f.feature.as_ref().map(|x| format!("  [{x}]")).unwrap_or_default(),
            f.setup.as_ref().map(|x| format!("  (from setup \"{x}\")")).unwrap_or_default()
        );
    }
    if s.cfg.evidence.video {
        if let Err(e) = s.start_recording(&crate::util::slug(&f.name)) {
            s.log(&format!("       (no video: {e:#})"));
        }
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
        let compound = f.imported || matches!(a, Action::Block(_) | Action::Late(_));
        // (Only a step graphene can find back in its own file is updated there when it is healed.)
        s.replaying = Some((f.source.clone().filter(|_| !compound), i));
        let record = s.record;
        s.record &= !compound || f.source.is_none() && !f.imported;
        let out = run_step(s, a, None);
        s.record = record;
        ran += 1;
        if s.unreachable.is_some() {
            failed = Some(out.action);
            break;
        }
        if !out.ok && failed.is_none() {
            failed = Some(out.action.clone());
            // An element that is gone and could not be healed: noted with the screen it was looked for on, so the
            // flow can be repaired after the run (or the driving AI redoes the step by hand).
            let lost =
                !compound && out.error.as_deref().is_some_and(|e| e.contains("not found within") || e.contains(crate::session::MOVED));
            if let (true, Some(path), Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. }) = (lost, &f.source, a)
            {
                s.pending_heal = Some((path.clone(), i, a.unseen().describe(), out.index));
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
    s.replaying = Some((None, f.steps.len()));
    let record = std::mem::replace(&mut s.record, false);
    for a in f.finally.iter().filter(|_| s.unreachable.is_none()).collect::<Vec<_>>() {
        let out = run_step(s, a, None);
        ran += 1;
        if !out.ok {
            failed.get_or_insert(out.action);
            break;
        }
    }
    s.record = record;
    s.patience = None;
    s.replaying = None;
    if failed.is_none() && ran > 0 {
        s.flow_evidence();
    }
    s.end_known(failed.is_none() && ran > 0);
    s.end_flow();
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
                "This device can't save app data (Android needs a debug build; physical iPhones can't, nor an app that comes with iOS), so flows using setup \"{name}\" repeat its steps."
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
        let dirs: Vec<PathBuf> =
            flow_dir.iter().map(|d| d.join("setup")).chain([s.cfg.resolve(&s.cfg.flows.setup_dir)]).chain(flow_dir.clone()).collect();
        for d in dirs {
            for n in [name, slug.as_str()] {
                for ext in ["yaml", "yml"] {
                    let p = d.join(format!("{n}.{ext}"));
                    if !candidates.contains(&p) {
                        candidates.push(p);
                    }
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

/// Whether a scenario can run here, before any device is touched: it says something, its Figma links are whole, and
/// what is not plain steps has an AI to do it.
pub fn check_scenario(text: &str, ai: &crate::config::AiConfig, force_ai: bool) -> Result<scenario::Compiled> {
    let compiled = scenario::compile(text);
    if compiled.clauses.is_empty() {
        bail!("scenario is empty");
    }
    if let Some(e) = compiled.bad_figma_link() {
        bail!("{e}\n\nIn Figma, select the screen's frame and use Copy link to selection, then paste the whole link.");
    }
    if (!compiled.complete() || force_ai) && !crate::agent::configured(ai) {
        bail!(
            "graphene did not understand {}, so nothing was tested:\n{}\n\nPut the exact texts from the screen in quotes, and say one action at a time. `graphene new` writes a test with you, step by step.\n\nTo test a goal in your own words (\"buy the cheapest lamp\") an AI has to do the steps: ask your AI agent (Claude Code, Codex, OpenCode…) to test it with graphene, or set up the built-in one (`ai:` in graphene.yaml).\n\nWhat was understood:\n{}",
            if compiled.unresolved().len() == 1 { "this step".to_string() } else { format!("{} steps", compiled.unresolved().len()) },
            compiled.unresolved().iter().map(|c| format!("  - {c}\n      → {}", scenario::hint(c))).collect::<Vec<_>>().join("\n"),
            scenario::masked(&compiled.plan())
        );
    }
    // (A missing value too: a test without its password would otherwise stop halfway, with things changed.)
    if let Some(name) = crate::util::missing_vars(text, &Default::default()).first() {
        bail!("{}", crate::util::missing_var_help(name));
    }
    Ok(compiled)
}

/// Steps made from words, with the values of the `${NAME}`s in them.
pub fn with_values(s: &mut Session, mut steps: Vec<Action>) -> Result<Vec<Action>> {
    for a in &mut steps {
        s.given_texts.extend(a.give_values()?);
    }
    Ok(steps)
}

/// Run a plain-English scenario: deterministic when every clause compiles,
/// otherwise via the built-in AI agent.
pub fn run_scenario(s: &mut Session, name: &str, feature: Option<String>, text: &str, force_ai: bool) -> Result<FlowResult> {
    let compiled = check_scenario(text, &s.cfg.ai, force_ai)?;
    if compiled.complete() && !force_ai {
        let mut steps = with_values(s, compiled.actions())?;
        if !matches!(steps.first(), Some(Action::Launch { .. })) {
            steps.insert(0, Action::Launch { clear_state: false });
        }
        designs_sent(s, &steps)?;
        let f = Flow { name: name.into(), feature, steps, ..Default::default() };
        return Ok(run_flow(s, &f));
    }
    s.set_flow(Some(name.into()), feature);
    if !s.quiet {
        term::gap();
        eprintln!("▶ {name}  (AI agent: {})", s.cfg.ai.model);
    }
    // Start from the app's launch screen unless the scenario handles it.
    if !matches!(compiled.clauses.first().and_then(|c| c.action.clone()), Some(Action::Launch { .. })) {
        let out = s.perform(&Action::Launch { clear_state: false });
        if s.unreachable.is_some() {
            return Ok(FlowResult { name: name.into(), passed: false, steps: 0, failed_step: Some(out.action), mode: NOT_RUN.into() });
        }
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
    // (A feature the file names is that file's: the next one without a feature must not get it.)
    let feature = s.feature.clone();
    s.unreachable = None;
    let mut ran = run_file_inner(s, path, force_ai, start);
    // The browser went, and the test with it: once more, in a new one.
    if s.unreachable.is_some()
        && s.steps.len() > first_step
        && s.device.platform() == crate::device::Platform::Web
        && s.device.gone().is_some()
    {
        let why = s.unreachable.take().unwrap_or_default();
        s.log(&format!("       ({why}: the test begins again)"));
        s.forget_steps(first_step);
        ran = run_file_inner(s, path, force_ai, start);
    }
    s.feature = feature;
    // The app is not there: the test could not be run, and has neither passed nor failed.
    if let Some(why) = s.unreachable.clone() {
        s.forget_steps(first_step);
        // (It may be there for the next one.)
        s.states.retain(|_, st| !matches!(st, SetupState::Failed(_)));
        ran = Err(anyhow::anyhow!(why));
    }
    let test = flow::read_saved(path.to_path_buf());
    s.not_passed.retain(|t| t.path != test.path);
    if !ran.as_ref().is_ok_and(|(r, _)| r.passed) {
        s.not_passed.push(test);
    }
    let (r, case) = ran?;
    if r.mode == NOT_RUN {
        return Ok(r);
    }
    // (One that was cut off has neither passed nor failed: see `RunMeta::unfinished`.)
    if start == 0 && (r.passed || !crate::util::stopping()) {
        s.meta.flow_runs.push(FlowRun {
            case,
            name: r.name.clone(),
            file: std::fs::canonicalize(path).unwrap_or(path.to_path_buf()).display().to_string(),
            variant: s.variant.clone().unwrap_or_default(),
            attempt: 1,
            passed: r.passed,
            serious: 0,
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
        let (name, feature, mut case, body) = scenario::meta(&text);
        crate::rules::note(&s.cfg, path, s.feature.as_deref(), &mut case);
        let name = name.unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        s.meta.sources.insert(name.clone(), source);
        return Ok((run_scenario(s, &name, feature.or_else(|| s.feature.clone()), &body, force_ai)?, case));
    }
    let mut f = flow::parse_flow(&text, Some(path))?;
    designs_sent(s, &f.steps)?;
    s.meta.sources.insert(f.name.clone(), source);
    if f.feature.is_none() {
        f.feature = s.feature.clone();
    }
    let mut case = f.case.clone();
    crate::rules::note(&s.cfg, path, s.feature.as_deref(), &mut case);
    if case.precondition.is_none() {
        case.precondition = f.setup.as_ref().map(|x| format!("Starts from the setup \"{x}\""));
    }
    let lacking = f.needs.iter().filter(|_| start == 0).find_map(|n| s.not_passed.iter().find(|t| t.is(n)));
    if let Some(t) = lacking {
        let why = format!("it needs \"{}\", which did not pass", if t.name.is_empty() { &t.stem } else { &t.name });
        return Ok((not_run(s, &f, why), case));
    }
    Ok((run_flow_from(s, &f, start), case))
}

/// A step that compares with the designs sent from Figma, when none were: said before the app is touched, as what to
/// do first, not as a failed step of the app.
fn designs_sent(s: &Session, steps: &[Action]) -> Result<()> {
    let wanted = steps.iter().any(|a| matches!(a, Action::MatchDesign(d) if d.figma.is_empty()));
    if wanted && crate::design::sent(&s.cfg.resolve(crate::design::SENT)).is_empty() {
        bail!(
            "this test compares a screen with its Figma design, and no design has been sent from Figma yet.\n\n\
             1. In this folder run: graphene figma   (the first time, it says how to add graphene's plugin to Figma)\n\
             2. In Figma, select the screens (or the section around them) and run Plugins → Development → graphene\n\
             3. Run this test again.\n\n\
             Or give the step a link to the frame, or a frame exported as SVG."
        );
    }
    Ok(())
}

/// Quick health check: launch, settle, screenshot, checks, crash/API triage.
pub fn smoke(s: &mut Session) -> FlowResult {
    s.record = false;
    let f = Flow {
        name: "Smoke test".into(),
        feature: s.feature.clone(),
        // (From its start, not from the screen it was left on: the runs are compared with each other.)
        steps: vec![
            Action::Stop,
            Action::Launch { clear_state: false },
            Action::Wait(2000),
            Action::CheckUi,
            Action::Screenshot(Some("home".into())),
        ],
        ..Default::default()
    };
    run_flow(s, &f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::StepStatus;
    use crate::session::fake::{Then, session};

    const SHOP: &[(&str, &[&str])] = &[
        ("shop", &["Corner shop", "[Tea]", "[Coffee]", "[Create account]"]),
        ("cart", &["Your cart", "Total $15.50", "[Order]"]),
        ("home", &["Phone"]),
    ];

    /// Runs this flow on the shop: the session after it, how it went, and the file as it is then.
    fn run(name: &str, steps: &str, taps: &[(&'static str, Then)]) -> (Session, Result<FlowResult>, String) {
        let (mut s, _) = session(&format!("runner-{name}"), SHOP, taps);
        let file = s.cfg.root.join(format!("{name}.yaml"));
        std::fs::write(&file, format!("name: {name}\n{steps}")).unwrap();
        let ran = run_file(&mut s, &file, false);
        let now = std::fs::read_to_string(&file).unwrap();
        (s, ran, now)
    }

    fn statuses(s: &Session) -> Vec<(String, StepStatus)> {
        s.steps.iter().skip(1).map(|s| (s.action.clone(), s.status)).collect()
    }

    fn done(mut s: Session) {
        s.discard();
        let _ = std::fs::remove_dir_all(&s.cfg.root);
    }

    #[test]
    fn a_failed_step_ends_the_flow_and_what_comes_finally_is_still_done() {
        let steps = "steps:\n  - launch\n  - assert_visible: Biscuits\n  - tap: Coffee\nfinally:\n  - tap: Tea\n";
        let (s, ran, _) = run("finally", steps, &[]);
        assert!(!ran.unwrap().passed);
        let did = statuses(&s);
        assert!(did.iter().any(|(a, st)| a.contains("Biscuits") && *st == StepStatus::Failed), "{did:?}");
        assert!(did.iter().any(|(a, st)| a.contains("Tea") && *st == StepStatus::Passed), "{did:?}");
        assert!(!did.iter().any(|(a, st)| a.contains("Coffee") && *st == StepStatus::Passed), "{did:?}");
        done(s);
    }

    #[test]
    fn an_optional_step_may_fail_and_a_condition_chooses_what_is_done() {
        let steps = "steps:\n  - launch\n  - tap: { text: Not now, optional: true }\n  - if:\n      visible: Tea\n      steps:\n        - tap: Tea\n      else:\n        - tap: Biscuits\n  \
                     - assert_visible: Total $15.50\n";
        let (s, ran, _) = run("optional", steps, &[("Tea", Then::Show("cart", 20))]);
        assert!(ran.unwrap().passed, "{:?}", statuses(&s));
        assert!(s.findings.items.iter().all(|f| !f.title.contains("Step failed")));
        done(s);
    }

    /// A test is changed only when its button has another name, and never to make it pass on another button.
    #[test]
    fn a_renamed_button_is_found_and_another_one_is_not_taken_for_it() {
        let (s, ran, file) = run("renamed", "steps:\n  - launch\n  - tap: Create an account\n", &[]);
        assert!(ran.unwrap().passed && file.contains("healed") && file.contains("Create account"), "{file}");
        done(s);
        for step in
            ["{ text: Tea, index: 1 }", "{ text: Tea, enabled: false }", "{ any: Tea, below: Create account }", "Order", "Create a list"]
        {
            let steps = format!("steps:\n  - launch\n  - tap: {step}\n");
            let (s, ran, file) = run("other", &steps, &[]);
            assert!(!ran.unwrap().passed, "{step}: {:?}", statuses(&s));
            assert!(!file.contains("healed"), "{file}");
            done(s);
        }
    }

    #[test]
    fn a_test_whose_phone_goes_has_neither_passed_nor_failed() {
        let (s, ran, _) = run("gone", "steps:\n  - launch\n  - tap: Tea\n  - assert_visible: Your cart\n", &[("Tea", Then::Off)]);
        assert!(ran.unwrap_err().to_string().contains("not there any more"));
        assert!(s.findings.items.is_empty() && s.meta.flow_runs.is_empty());
        assert!(s.steps.iter().all(|s| s.status != StepStatus::Failed));
        done(s);
    }
}
