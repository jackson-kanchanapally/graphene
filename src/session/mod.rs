//! A test session: one device, one app, one run folder. Every way of testing
//! (YAML flows, plain-English scenarios, the explorer, the AI agent, MCP
//! tools) goes through [`Session::perform`], so evidence, checks, crash
//! detection, network triage and findings behave identically everywhere.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::checks::Checker;
use crate::compare;
use crate::config::{Config, ScreenshotMode};
use crate::device::{self, Device, Element, Key, Platform, Rect};
use crate::evidence::Evidence;
use crate::findings::{self, Category, Finding, FindingStore, Owner, PromptContext, Severity};
use crate::flow::{Action, Dir};
use crate::network::{self, Exchange, NetworkCapture};
use crate::record;
use crate::term;
use crate::ui::{self, Selector};
use crate::util;

mod act;
mod end;
#[cfg(test)]
pub mod fake;
mod find;
mod pictures;
mod recording;
mod run;
mod screen;
mod triage;

use act::*;
use find::*;
use pictures::*;
use screen::*;
use triage::*;

pub use find::{DID_YOU_MEAN, MOVED, NO_ELEMENT, NOT_FOUND_WITHIN, OTHER_VALUE, test_may_be_wrong};
pub use pictures::{DESIGN_UNREAD, DIFFERS_FROM_DESIGN, NOT_THE_DESIGN, RENEW_SCREENSHOTS};
pub use run::*;

/// A step that has begun, and what was logged since.
struct Begun {
    index: usize,
    what: String,
    at: Instant,
    said: Vec<String>,
}

/// A setup flow's app state in this run (see `setup:` in flows).
#[derive(Debug, Clone)]
pub enum SetupState {
    /// Saved: put back before each flow that needs it.
    Saved(PathBuf),
    /// Ran and passed, but this device can't save app data: flows run the setup steps again.
    NotSaved,
    /// The setup flow failed (or is running): flows that need it are skipped with this reason.
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    pub name: String,
    pub feature: Option<String>,
    pub platform: Option<Platform>,
    pub device: Option<String>,
    pub app: Option<String>,
    pub mode: String,
    pub install: bool,
    pub no_network: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepOutcome {
    pub index: usize,
    pub ok: bool,
    pub action: String,
    pub error: Option<String>,
    pub screenshot: Option<String>,
    pub new_findings: Vec<String>,
}

pub struct Session {
    pub cfg: Config,
    pub dir: PathBuf,
    pub meta: RunMeta,
    pub device: Box<dyn Device>,
    pub steps: Vec<StepRecord>,
    pub findings: FindingStore,
    pub net: NetworkCapture,
    pub app: String,
    pub flow: Option<String>,
    pub feature: Option<String>,
    /// Elements from the last `screen` listing (for element-number selectors).
    pub listing: Vec<Element>,
    checker: Checker,
    evidence: Evidence,
    cache: Option<(Instant, Vec<Element>)>,
    /// The layout (fingerprint) of the latest read and when the screen first looked like that.
    seen: Option<(u64, Instant)>,
    /// Since when each element on screen has been where it is (see `place`): one that has only just arrived there
    /// may still be moving on screen, as iOS reports where an animation will end.
    placed: std::collections::HashMap<u64, Instant>,
    /// The loading indicators on the screen: where, and since when.
    turning: Vec<((i32, i32), Instant)>,
    /// The app was launched, and its first screen has not been waited for yet.
    launched: Option<()>,
    /// How long the app kept a read of its screen waiting, when that was suspiciously long.
    hung: Option<Duration>,
    /// The last tap, while nothing at all has come of it (see `tap_once_more`).
    unanswered: Option<Unanswered>,
    /// When the last action that can change the screen was made, and what was on the screen before it (if that was read).
    acted: Option<(Instant, Option<Vec<Element>>)>,
    /// Calls that go on and on (a page waiting for news from its server): waited for once.
    endless: std::collections::HashSet<String>,
    /// The screen's whole state before the tap being done.
    state_before: Option<u64>,
    /// A button tapped with no effect so far (see `check_quiet_tap`).
    quiet_tap: Option<QuietTap>,
    /// The screen (fingerprint) a tap was made on.
    before_tap: Option<u64>,
    /// Servers the app reached without the capture proxy.
    uncaptured: std::collections::BTreeMap<String, bool>,
    /// The last screenshot and the layout it shows, until something changes the screen: reused instead of
    /// taking another while the screen still has that layout.
    shot: Option<(Instant, String, Vec<u8>)>,
    /// The step being checked and the element it acted on, for screenshots taken when it gets a finding.
    step_mark: Option<(usize, Rect)>,
    /// This session's steps as a replayable flow (see record.rs).
    recorded: Vec<(serde_yaml::Value, bool)>,
    /// Values of the flow being run (`maestro.copiedText`, …) and its JavaScript.
    pub live: crate::compat::Live,
    /// While a flow is in another app than its own: its own.
    away: Option<String>,
    /// The picture the current step took itself.
    own_shot: Option<String>,
    /// The screen is being filmed.
    filming: bool,
    /// The current step may fail without failing the flow (an optional one, or one that will be retried).
    pub lenient: bool,
    /// An agent tries things by hand: what it does not find is its own miss, not an issue of the app.
    pub by_hand: bool,
    /// Texts graphene made up and typed while exploring: a server that refuses them does its work.
    pub made_up: Vec<String>,
    /// The element the next step means, when it gives only its place on the screen.
    pub aimed: Option<Element>,
    /// Wait this long for an element to act on, instead of `timeouts.element_ms`.
    pub patience: Option<u64>,
    /// The app was named on the command line: flows do not change it.
    app_fixed: bool,
    /// Permissions already set in this session, by name.
    permissions: std::collections::HashMap<String, String>,
    /// The app was stopped by a step: what is on the screen is not its own.
    stopped: bool,
    /// Record steps (off while exploring or smoke testing; steps replayed from a flow file are never recorded).
    pub record: bool,
    /// Save what is recorded among the tests, once it has passed. Without it the recording stays in the run's folder.
    pub keep_flow: bool,
    /// The text of the next step exactly as given (`${APP_PIN}`): recorded instead of its value.
    pub record_text: Option<String>,
    /// Texts with the values of `${NAME}` in them, and as they were given: only the latter are recorded.
    pub given_texts: Vec<(String, String)>,
    /// The flow file (if any) and step being run, for healing.
    pub replaying: Option<(Option<PathBuf>, usize)>,
    /// What the steps of the flow being run touched when it last passed (see known.rs).
    known: crate::known::Known,
    /// The step being run, as `known` calls it.
    known_key: Option<String>,
    /// What the app's git history says about texts that were not found.
    replaced: std::collections::HashMap<String, Vec<crate::known::Replaced>>,
    /// What a step that finds nothing may have been looking for.
    hint: String,
    /// The last fixed position touched: the step, and what was there.
    blind: Option<(usize, String)>,
    /// The element the current action found, and a selector that finds it again.
    last_target: Option<(Element, Selector)>,
    /// What the step used, for telling what no test uses (coverage.rs).
    touched: Vec<String>,
    /// The current action types: into a field.
    typing: bool,
    /// The last step that moved the focus touched a text field: a step that types without naming one types there.
    at_field: bool,
    /// The current action may be healed (taps, long presses, typing into a field).
    healable: bool,
    /// A flow step that could not be found or healed: the driving AI redoes it with graphene_act and the step
    /// is updated from what it did. (file, 0-based flow step, step description, index of the failed run step)
    pub pending_heal: Option<(PathBuf, usize, String, usize)>,
    /// Steps healed in this session, for the summary.
    pub heals: Vec<String>,
    /// Setup states made in this run, by setup name.
    pub states: std::collections::HashMap<String, SetupState>,
    /// Where this session was saved as a flow.
    pub saved_flow: Option<PathBuf>,
    checked_screens: HashSet<String>,
    /// Values typed as secrets (keypad PINs, masked inputs), only in memory: to spot them in logs and URLs.
    secrets: Vec<String>,
    /// Passwords recorded without a name of their own, in the order they came.
    unnamed_secrets: Vec<String>,
    /// The PIN/password screen protection check ran.
    secure_checked: bool,
    /// Device settings changed by the test, with their values before, restored at the end.
    changed_settings: Vec<(device::Setting, String)>,
    /// The network condition set by a `network` step (restored to normal at the end).
    pub net_condition: Option<network::Condition>,
    /// The device-setting variant being run (`--variants`): added to flow names.
    pub variant: Option<String>,
    flow_step_start: usize,
    started: Instant,
    screen: Option<(i32, i32)>,
    finished: bool,
    pub quiet: bool,
    /// Server calls the running test makes fail on purpose (its `expected_failures`).
    pub expected_failures: Vec<String>,
    /// The tests of this run that did not pass: those that need one of them are not run.
    pub not_passed: Vec<crate::flow::Saved>,
    /// The app was opened in this run. (When it is gone after that, something happened to it.)
    reached: bool,
    /// Why the app could not be opened at all: it is not running, or not installed. Nothing was tested then.
    pub unreachable: Option<String>,
    /// The app was left for the home screen or another app, as a step may do.
    left: bool,
    /// Lines held back while a sub-flow runs: one line says it passed, or all are shown when it did not (see runner.rs).
    folded: std::cell::RefCell<Option<Vec<String>>>,
    /// The step being done, when it is shown in a terminal.
    begun: std::cell::RefCell<Option<Begun>>,
    /// This process's hold on the device (see claim.rs), let go when the session is dropped.
    _claim: crate::claim::Claim,
}

impl Session {
    pub fn start(cfg: Config, opts: StartOptions) -> Result<Session> {
        let run_label = if opts.name.trim().is_empty() { opts.feature.clone().unwrap_or_else(|| "run".into()) } else { opts.name.clone() };
        // Claimed for as long as the session lives, so no other graphene process (another harness, the CLI) drives
        // this device at the same time.
        let web = opts.app.as_deref().is_some_and(device::web::is_address).then_some(Platform::Web);
        let (device, claim) = device::connect_claimed(&cfg, opts.platform.or(web), opts.device.as_deref(), &run_label)?;
        Session::start_on(cfg, opts, device, claim)
    }

    /// Start on a device that is connected already.
    fn start_on(cfg: Config, opts: StartOptions, mut device: Box<dyn Device>, claim: crate::claim::Claim) -> Result<Session> {
        let platform = device.platform();
        let app = opts.app.clone().or_else(|| cfg.app_id(platform)).with_context(|| {
            format!(
                "graphene does not know which app to test on {platform} yet. Run `graphene init` in the app's project folder: it finds the \
                 app and writes the settings. Or set app.{}.{} in graphene.yaml, or name the app with --app",
                platform,
                match platform {
                    Platform::Android => "package",
                    Platform::Ios => "bundle_id",
                    Platform::Web => "url",
                }
            )
        })?;

        if platform == Platform::Android && !device::android::is_package(&app) {
            bail!("`{app}` is not an Android package name (such as com.example.shop: letters, digits, `_` and dots)");
        }

        let mut name = if opts.name.trim().is_empty() { opts.feature.clone().unwrap_or_else(|| "run".into()) } else { opts.name.clone() };
        // One of several devices run together (see matrix.rs): its own run name, proxy port and maybe no capture.
        if let Ok(label) = std::env::var("GRAPHENE_DEVICE_LABEL") {
            name = format!("{name} ({label})");
        }
        let mut cfg = cfg;
        if let Some(p) = std::env::var("GRAPHENE_PROXY_PORT").ok().and_then(|p| p.parse().ok()) {
            cfg.network.proxy_port = p;
        }
        let opts = StartOptions { no_network: opts.no_network || std::env::var_os("GRAPHENE_NO_NETWORK").is_some(), ..opts };
        let run_id = format!("{}-{}", util::run_stamp(), util::slug(&name));
        let dir = cfg.output_root().join(&run_id);
        cfg.ensure_workspace();
        std::fs::create_dir_all(dir.join("screenshots"))?;

        if opts.install {
            match platform {
                Platform::Android => {
                    if let Some(apk) = cfg.app.android.as_ref().and_then(|a| a.apk.clone()) {
                        device.install(&cfg.resolve(&apk).to_string_lossy())?;
                    }
                }
                Platform::Ios => {
                    if let Some(p) = cfg.app.ios.as_ref().and_then(|a| a.app_path.clone()) {
                        device.install(&cfg.resolve(&p).to_string_lossy())?;
                    }
                }
                Platform::Web => {}
            }
        }

        let _ = device.begin_crash_watch(&app);
        let net = if opts.no_network {
            NetworkCapture::off()
        } else {
            NetworkCapture::start(&cfg.network, device.as_mut()).unwrap_or_else(|e| {
                let mut n = NetworkCapture::off();
                n.notes.push(format!("Network capture failed to start: {e}"));
                n
            })
        };

        let info = device.info().clone();
        let meta = RunMeta {
            run_id: run_id.clone(),
            name: name.clone(),
            feature: opts.feature.clone(),
            project: cfg.project_name(),
            platform: platform.to_string(),
            device: info.name.clone(),
            device_id: info.id.clone(),
            os_version: info.os_version.clone(),
            app_id: app.clone(),
            app_version: cfg.app.version.clone(),
            started_at: util::now_rfc3339(),
            status: "running".into(),
            mode: opts.mode.clone(),
            network_capture: net.mode.clone(),
            notes: net.notes.clone(),
            tool_version: env!("CARGO_PKG_VERSION").into(),
            dir: dir.display().to_string(),
            part: std::env::var_os("GRAPHENE_DEVICE_LABEL").is_some() || std::env::var_os(crate::queue::ENV).is_some(),
            ..Default::default()
        };
        let checker = Checker::new(&cfg.checks);
        // Get exact text recognition ready for a PIN pad. (For flows, only when one of them has a PIN pad.)
        // (A web page's keys are elements of the page.)
        if opts.mode != "flows" && device.info().platform != Platform::Web && std::env::var("GRAPHENE_OCR").map_or(true, |v| v != "0") {
            device::ocr::warm_up();
        }
        Ok(Session {
            cfg,
            dir,
            meta,
            device,
            steps: vec![],
            findings: FindingStore::default(),
            net,
            app,
            flow: None,
            feature: opts.feature,
            listing: vec![],
            checker,
            evidence: Evidence::default(),
            cache: None,
            seen: None,
            placed: Default::default(),
            turning: vec![],
            hung: None,
            launched: None,
            unanswered: None,
            acted: None,
            endless: Default::default(),
            state_before: None,
            quiet_tap: None,
            before_tap: None,
            uncaptured: Default::default(),
            shot: None,
            step_mark: None,
            recorded: vec![],
            live: Default::default(),
            away: None,
            own_shot: None,
            filming: false,
            lenient: false,
            by_hand: false,
            made_up: vec![],
            aimed: None,
            patience: None,
            app_fixed: opts.app.is_some(),
            permissions: Default::default(),
            stopped: false,
            record: true,
            keep_flow: true,
            record_text: None,
            given_texts: vec![],
            replaying: None,
            last_target: None,
            touched: vec![],
            typing: false,
            at_field: false,
            healable: false,
            known: Default::default(),
            known_key: None,
            replaced: Default::default(),
            hint: String::new(),
            blind: None,
            pending_heal: None,
            heals: vec![],
            states: Default::default(),
            saved_flow: None,
            checked_screens: HashSet::new(),
            secrets: vec![],
            unnamed_secrets: vec![],
            secure_checked: false,
            changed_settings: vec![],
            net_condition: None,
            variant: None,
            flow_step_start: 0,
            started: Instant::now(),
            screen: None,
            finished: false,
            quiet: false,
            folded: std::cell::RefCell::new(None),
            begun: std::cell::RefCell::new(None),
            expected_failures: vec![],
            not_passed: vec![],
            reached: false,
            unreachable: None,
            left: false,
            _claim: claim,
        })
    }

    /// The app was not there when it was opened, or what it runs on is gone: noted as such, and neither as a failed step nor as an issue of the app.
    fn app_not_there(&mut self, action: String, started_ms: u64, why: String) -> StepOutcome {
        self.step_ends('–');
        let index = self.steps.len() + 1;
        self.steps.push(StepRecord {
            index,
            flow: self.flow.clone(),
            feature: self.feature.clone(),
            action: action.clone(),
            status: StepStatus::Skipped,
            duration_ms: util::now_ms().saturating_sub(started_ms),
            screenshot: None,
            screen: None,
            error: Some(why.clone()),
            findings: vec![],
            started_ms,
            controls: vec![],
            touched: vec![],
        });
        self.stopped = true;
        self.unreachable = Some(why.clone());
        StepOutcome { index, ok: false, action, error: Some(why), screenshot: None, new_findings: vec![] }
    }

    /// Take back the steps from this one on, and what was found in them: they say nothing.
    pub fn forget_steps(&mut self, first: usize) {
        self.steps.truncate(first - 1);
        self.findings.remove(|f| f.step.is_some_and(|s| s >= first));
    }

    pub fn set_flow(&mut self, name: Option<String>, feature: Option<String>) {
        let name = match (&self.variant, name) {
            (Some(v), Some(n)) => Some(format!("{n} [{v}]")),
            (_, n) => n,
        };
        if let Some(n) = &name {
            if !self.meta.flows.contains(n) {
                self.meta.flows.push(n.clone());
            }
        }
        self.flow = name;
        // (Each test says its own; one that says none expects no failure.)
        self.expected_failures.clear();
        if feature.is_some() {
            self.feature = feature;
        }
        self.flow_step_start = self.steps.len();
    }

    pub fn log(&self, msg: &str) {
        if self.quiet {
            return;
        }
        // (In a terminal a step is written when it is done, with what was said meanwhile under it.)
        if let Some(b) = self.begun.borrow_mut().as_mut() {
            term::doing_note(msg);
            b.said.push(msg.to_string());
            return;
        }
        match self.folded.borrow_mut().as_mut() {
            Some(held) => held.push(msg.to_string()),
            None => eprintln!("{msg}"),
        }
    }

    /// Say which step is being done: as a line, or in a terminal as the row that moves until [`Self::step_ends`].
    fn step_begins(&self, index: usize, what: &str) {
        if self.quiet || !term::err().on() {
            self.log(&format!("  {index:>3}. {what}"));
            return;
        }
        self.step_ends('·');
        term::doing(&index.to_string(), what);
        *self.begun.borrow_mut() = Some(Begun { index, what: what.to_string(), at: Instant::now(), said: vec![] });
    }

    fn step_ends(&self, sign: char) {
        let Some(b) = self.begun.borrow_mut().take() else { return };
        term::still();
        self.log(&term::err().step(sign, &b.index.to_string(), &b.what, b.at.elapsed()));
        b.said.iter().for_each(|l| self.log(l));
    }

    /// Hold back the lines logged from now, until [`Self::unfold`]. False when they are held already (a sub-flow in a
    /// sub-flow): the outer one says how it went.
    pub fn fold(&self) -> bool {
        let mut f = self.folded.borrow_mut();
        if self.quiet || f.is_some() {
            return false;
        }
        *f = Some(vec![]);
        true
    }

    /// Stop holding lines back. What passed (`summary`) is said in that one line, with the findings made meanwhile
    /// under it; what did not shows every line held.
    pub fn unfold(&self, summary: Option<String>) {
        let held = self.folded.borrow_mut().take().unwrap_or_default();
        match summary {
            Some(line) => {
                eprintln!("{line}");
                for l in held.iter().filter(|l| l.trim_start().starts_with('⚑')) {
                    eprintln!("{l}");
                }
            }
            None => held.iter().for_each(|l| eprintln!("{l}")),
        }
    }

    fn is_web(&self) -> bool {
        self.device.platform() == Platform::Web
    }

    /// Run one action with full evidence, checks and triage.
    pub fn perform(&mut self, action: &Action) -> StepOutcome {
        self.perform_labeled(action, None)
    }

    /// Without the passwords typed so far. (A PIN stays: its digits may well be those of an amount.)
    fn without_secrets(&self, text: &str) -> String {
        let telling = |s: &&String| s.chars().count() >= 6 && !s.chars().all(|c| c.is_ascii_digit());
        self.secrets.iter().filter(telling).fold(text.to_string(), |t, s| t.replace(s.as_str(), crate::flow::MASK))
    }

    fn stopped_at(&self, action: String) -> StepOutcome {
        let error = Some(util::STOPPED.to_string());
        StepOutcome { index: self.steps.len(), ok: false, action, error, screenshot: None, new_findings: vec![] }
    }

    pub fn perform_labeled(&mut self, action: &Action, label: Option<String>) -> StepOutcome {
        // A password is kept nowhere, also when the step does not say that it is one.
        let mut action = std::borrow::Cow::Borrowed(action);
        // Is the field still to come? Until it is there, nobody knows that it is not one for a password.
        let mut unsure = false;
        if matches!(*action, Action::Input { secret: false, .. }) && !util::stopping() {
            let is = self.field_is_password(&action);
            unsure = is.is_none();
            if is.unwrap_or_else(|| action.target().is_some_and(Selector::names_password)) {
                action.to_mut().mask();
            }
        }
        let index = self.steps.len() + 1;
        let mut desc = named(&label, &if unsure { action.unseen() } else { action.clone().into_owned() }, &action);
        if !matches!(*action, Action::Input { .. }) {
            desc = self.without_secrets(&desc);
        }
        if util::stopping() {
            return self.stopped_at(desc);
        }
        let started_ms = util::now_ms();
        let t0 = Instant::now();
        self.step_begins(index, &ui::plain_step(&desc));
        // What the screen looked like before, if it was read recently: tells settle() whether the action did anything.
        let before = self.cache.as_ref().filter(|(t, _)| t.elapsed() < Duration::from_millis(2000)).map(|(_, els)| layout(els));
        if action.mutates() {
            let opens = matches!(*action, Action::Launch { .. } | Action::OpenLink(_));
            let shown = if opens { Some(vec![]) } else { self.cache.as_ref().map(|(_, els)| els.clone()) };
            self.acted = Some((t0, shown));
            self.check_quiet_tap(false);
            self.invalidate();
        }
        if matches!(*action, Action::Stop) {
            self.note_uncaptured();
        }
        let calls_before = self.net.all().len();
        self.before_tap = None;
        self.state_before = None;
        self.last_target = None;
        self.touched.clear();
        self.healable = matches!(*action, Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. });
        self.hint.clear();
        self.typing = matches!(*action, Action::Input { .. });
        self.known_key = (self.healable && self.replaying.is_some()).then(|| self.known.key(&action.as_given().describe()));
        let profile = std::env::var_os("GRAPHENE_PROFILE").is_some();
        let mut marks: Vec<(&str, Instant)> = vec![("start", t0)];
        self.own_shot = None;
        let mut res = self.exec(&action);
        if unsure {
            // Now the field is known, or it never came.
            let field = self.last_target.as_ref().map(|(e, _)| e.password);
            if field == Some(true) {
                action.to_mut().mask();
            }
            let shown = if field.is_some() { action.clone().into_owned() } else { action.unseen() };
            desc = named(&label, &shown, &action);
            if let Some(b) = self.begun.borrow_mut().as_mut() {
                b.what = ui::plain_step(&desc);
            }
            if let (Err(e), Action::Input { text, .. }) = (&res, &*action) {
                if let Some(hidden) = shown.hides(text).filter(|_| text.chars().count() > 2) {
                    res = Err(anyhow::anyhow!(format!("{e:#}").replace(text.as_str(), &hidden)));
                }
            }
        }
        // (A check that a password can be shown names it, and lists the texts of a screen that shows it.)
        if !matches!(*action, Action::Input { .. }) {
            if let Err(e) = &res {
                let said = format!("{e:#}");
                let kept = self.without_secrets(&said);
                if kept != said {
                    res = Err(anyhow::anyhow!(kept));
                }
            }
        }
        let action = &*action;
        // (What came of a step that was cut off says nothing about the app.)
        if util::stopping() {
            self.step_ends('–');
            return self.stopped_at(desc);
        }
        if matches!(action, Action::Launch { .. } | Action::OpenLink(_)) {
            match &res {
                Ok(_) => (self.reached, self.unreachable) = (true, None),
                Err(e) if !self.reached && e.downcast_ref::<device::NotRunning>().is_some() => {
                    let why = format!("{e:#}");
                    return self.app_not_there(desc, started_ms, why);
                }
                Err(_) => {}
            }
        }
        marks.push(("action", Instant::now()));
        match action {
            Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. } => {
                self.at_field = res.is_ok() && self.last_target.as_ref().is_some_and(|(e, _)| e.editable);
            }
            Action::Launch { .. } | Action::Stop | Action::OpenLink(_) | Action::Press(_) => self.at_field = false,
            _ => {}
        }
        self.healable = false;
        self.record_step(action, res.is_ok());
        if action.mutates() {
            self.invalidate();
        }
        let mut new_findings = vec![];

        // Observe the resulting screen.
        // After stopping the app the screen is the home screen: nothing of the app to wait for or check.
        // (An app that could not be opened at all has not crashed.)
        let closes = matches!(action, Action::Stop | Action::ClearState | Action::ClearKeychain)
            || matches!(action, Action::Launch { .. }) && res.is_err();
        self.stopped = closes || self.stopped && !action.mutates();
        let els = match action {
            _ if self.stopped => vec![],
            // (It has waited for the list to stop.)
            Action::ScrollTo { .. } if res.is_ok() => self.hierarchy().unwrap_or_default(),
            a if a.mutates() => self.settle(before).unwrap_or_default(),
            _ => self.hierarchy().unwrap_or_default(),
        };
        marks.push(("settle", Instant::now()));
        // (A phone is asked only when there is reason to: it takes a moment.)
        if self.is_web() || res.is_err() || els.is_empty() && !self.stopped {
            if let Some(why) = self.device.gone() {
                return self.app_not_there(desc, started_ms, why);
            }
        }
        let screen_name = ui::screen_name(&els);
        let mut failed = res.is_err();
        // The box around the element acted on, unless the screenshot shows what came after it: another screen, where
        // the box would be around something else.
        let touched = self.last_target.as_ref().map(|(e, _)| e);
        let mark = res.as_ref().ok().cloned().flatten().filter(|m| !action.mutates() || still_there(&els, *m, touched));
        let want_shot = match self.cfg.evidence.screenshots {
            ScreenshotMode::EveryStep => true,
            ScreenshotMode::OnIssue => failed,
            ScreenshotMode::Off => false,
        } || matches!(action, Action::Screenshot(_));
        let shot_name = match action {
            Action::Screenshot(Some(n)) => format!("{index:03}-{}", util::slug(n)),
            _ => format!("{index:03}-{}", util::slug(&desc)),
        };
        let screenshot = match self.own_shot.take() {
            Some(s) => Some(s),
            None if want_shot => self.capture(&shot_name, mark),
            None => None,
        };
        // A finding on this step takes the screenshot then, with the same box around the element acted on.
        self.step_mark = mark.map(|m| (index, m));
        let controls = self.controls(&els);

        self.steps.push(StepRecord {
            index,
            flow: self.flow.clone(),
            feature: self.feature.clone(),
            action: desc.clone(),
            status: if failed { StepStatus::Failed } else { StepStatus::Passed },
            duration_ms: 0,
            screenshot: screenshot.clone(),
            screen: (!els.is_empty()).then(|| screen_name.clone()),
            error: res.as_ref().err().map(|e| format!("{e:#}")),
            findings: vec![],
            started_ms,
            controls,
            touched: if failed || !action.mutates() || matches!(action, Action::ScrollTo { .. }) { vec![] } else { self.touched.clone() },
        });

        marks.push(("evidence", Instant::now()));
        // Network triage for calls made during this step.
        new_findings.extend(self.poll_network(Some(index)));
        if let (Action::Tap(_), false, Some(sig), Some((e, _))) = (action, failed, self.before_tap, &self.last_target) {
            if (e.class.ends_with("Button") || e.is_ios_switch())
                && !in_a_row(e, &els)
                && ui::fingerprint(&els) == sig
                && self.net.all().len() == calls_before
            {
                self.quiet_tap = Some(QuietTap { step: index, label: e.label(), screen: sig, calls: calls_before, at: Instant::now() });
            }
        }
        if action.mutates() {
            self.unanswered = None;
        }
        if let (Action::Tap(_), false, Some(state), Some((e, _))) = (action, failed, self.state_before, &self.last_target) {
            if !self.is_web() && ui::state(&els) == state && self.net.all().len() == calls_before {
                self.unanswered = Some(Unanswered {
                    step: index,
                    label: e.label(),
                    at: e.touch_point(),
                    menu: e.class.contains("PopUp") || e.class.contains("Spinner") || e.class.contains("DropDown"),
                    state,
                    calls: calls_before,
                    when: Instant::now(),
                    again: false,
                });
            }
        }
        marks.push(("network", Instant::now()));
        // Crashes / ANRs.
        let mut gone = false;
        if (action.mutates() || failed) && !self.stopped {
            // Back/Home/links may legitimately leave the app: only real crash reports count then.
            let may_leave = matches!(
                action,
                Action::Press(Key::Back) | Action::Press(Key::Home) | Action::OpenLink(_) | Action::Device(_) | Action::Network(_)
            ) || self.left && !action.mutates();
            let (ids, state) = self.check_crashes(index, may_leave);
            new_findings.extend(ids);
            gone = state != AppState::Open;
            self.left = state == AppState::Away;
            // The action itself went through, but the app did not survive it: that is no pass.
            if state == AppState::Dead && res.is_ok() && !util::stopping() {
                let why = "the app crashed or closed during this step";
                if let Some(s) = self.steps.last_mut() {
                    s.status = StepStatus::Failed;
                    s.error = Some(why.into());
                }
                res = Err(anyhow::anyhow!(why));
                failed = true;
            }
        }
        // (After Home, what is on the screen is not the app's until it is back in front.)
        if self.left && !gone && !self.stopped {
            self.left = self.device.in_foreground(&self.app).ok().flatten() == Some(false);
            gone = self.left;
        }
        // (A cold start may well take that long on a slow device: `launch` has a check of its own.)
        if gone || self.stopped || matches!(action, Action::Launch { .. } | Action::Install(_)) {
            self.hung = None;
        }
        new_findings.extend(self.check_frozen(index));
        marks.push(("crashes", Instant::now()));
        // UI heuristics once per distinct screen (or when asked).
        // (and not of the home screen or another app, when this one is gone).
        // (What another app looks like is its own business.)
        if !els.is_empty() && !gone && self.away.is_none() {
            let sig = ui::signature(&els) + &texts(&els);
            if matches!(action, Action::CheckUi) || self.checked_screens.insert(sig) {
                new_findings.extend(self.run_ui_checks(&els, index, matches!(action, Action::CheckUi)));
            }
        }
        marks.push(("ui checks", Instant::now()));
        // Security and speed.
        if !failed && self.away.is_none() {
            new_findings.extend(self.step_checks(action, &els, index, t0.elapsed().as_millis() as u64));
        }
        // Functional failure, attributed to the backend when an API failure explains it.
        // A crash has its own finding.
        let missed = |e: &anyhow::Error| {
            let e = format!("{e:#}");
            test_may_be_wrong(&e) || e.contains(NO_ELEMENT)
        };
        let slip = self.by_hand && res.as_ref().is_err_and(missed);
        let excused = (self.lenient || slip) && failed && !gone;
        if excused {
            if let Some(s) = self.steps.last_mut() {
                s.status = StepStatus::Skipped;
            }
        }
        if let (Err(e), false) = (&res, excused || gone && new_findings.iter().any(|id| self.is_crash(id))) {
            new_findings.extend(self.functional_failure(index, &desc, &format!("{e:#}")));
        }
        marks.push(("checks", Instant::now()));
        if profile {
            let parts: Vec<String> =
                marks.windows(2).map(|w| format!("{} {}", w[1].0, w[1].1.duration_since(w[0].1).as_millis())).collect();
            eprintln!("       ⏱ {} ms: {}", t0.elapsed().as_millis(), parts.join(" · "));
        }

        if let Some(s) = self.steps.last_mut() {
            s.duration_ms = t0.elapsed().as_millis() as u64;
            s.findings = new_findings.clone();
        }
        self.step_ends(if !failed {
            '✓'
        } else if excused {
            '·'
        } else {
            '✗'
        });
        if failed {
            let mark = if excused { "·" } else { "✗" };
            self.log(&format!("       {mark} {}", res.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default()));
        }
        for id in &new_findings {
            if let Some(f) = self.findings.items.iter().find(|f| &f.id == id) {
                // (On several devices the numbers are given at the end, when what they all found is put together.)
                let id = if self.meta.part { String::new() } else { format!("{} ", f.id) };
                self.log(&format!("       ⚑ {id}{}, {}: {}", f.severity.as_str(), f.owner.who(), f.title));
            }
        }
        self.step_mark = None;
        let screenshot = self.steps.last().and_then(|s| s.screenshot.clone());
        StepOutcome { index, ok: !failed, action: desc, error: res.err().map(|e| format!("{e:#}")), screenshot, new_findings }
    }

    /// Record a skipped step (flow aborted earlier).
    pub fn skip(&mut self, action: &Action) {
        self.steps.push(StepRecord {
            index: self.steps.len() + 1,
            flow: self.flow.clone(),
            feature: self.feature.clone(),
            action: action.unseen().describe(),
            status: StepStatus::Skipped,
            duration_ms: 0,
            screenshot: None,
            screen: None,
            error: None,
            findings: vec![],
            started_ms: util::now_ms(),
            controls: vec![],
            touched: vec![],
        });
    }

    /// Do a step on another app, or (`None`) on the flow's own while it is in another. A launched app is where the flow
    /// stays.
    pub fn in_app(&mut self, app: Option<&str>, a: &Action, label: Option<String>) -> StepOutcome {
        let was = (self.app.clone(), self.away.clone(), self.stopped);
        let own = self.away.clone().unwrap_or_else(|| self.app.clone());
        let to = app.unwrap_or(&own).to_string();
        self.away = (to != own).then(|| own.clone());
        let permissions = self.away.is_some().then(|| std::mem::take(&mut self.permissions));
        let label = label.or_else(|| app.map(|app| format!("{} ({app})", a.describe())));
        self.app = to;
        let out = self.perform_labeled(a, label);
        if let Some(p) = permissions {
            self.permissions = p;
        }
        // (Stopping an app that is not in front leaves the one that is.)
        if !matches!(a, Action::Launch { .. }) && was.0 != self.app {
            (self.app, self.away, self.stopped) = was;
        }
        out
    }

    /// Is the flow in another app than its own?
    pub fn is_away(&self) -> bool {
        self.away.is_some()
    }

    /// Back to the flow's own app, for the next flow.
    pub fn end_flow(&mut self) {
        if let Some(own) = self.away.take() {
            self.app = own;
        }
        if self.filming {
            if let Err(e) = self.stop_recording() {
                self.log(&format!("       (recording: {e:#})"));
            }
        }
    }

    /// Test another app from here on (a flow names its own), unless the command line named one.
    pub fn use_app(&mut self, app: &str) {
        if self.app_fixed || self.app == app {
            return;
        }
        self.log(&format!("  (this flow tests {app})"));
        self.app = app.to_string();
        self.permissions.clear();
        let _ = self.device.begin_crash_watch(app);
    }

    /// Start a flow with no values of an earlier one, waiting as long for elements as it expects.
    pub fn begin_flow_vars(&mut self, patience: Option<u64>) {
        self.patience = patience;
        self.live = Default::default();
        self.live.values.insert("maestro.platform".into(), self.device.platform().to_string());
        self.live.values.insert("MAESTRO_DEVICE_UDID".into(), self.meta.device_id.clone());
    }

    /// Are these permissions set already?
    pub fn has_permissions(&self, list: &[(String, String)]) -> bool {
        list.iter().all(|(k, v)| self.permissions.get(k) == Some(v)) && self.permissions.len() == list.len()
    }

    /// Where this run keeps saved app states (removed when the run finishes).
    pub fn states_dir(&self) -> PathBuf {
        self.dir.join(".states")
    }

    /// Change a device setting for the rest of the test (it is restored at the end).
    pub fn change_setting(&mut self, s: device::Setting, value: &str) -> Result<()> {
        let v = s.value_for(self.device.platform(), value)?;
        if !self.changed_settings.iter().any(|(k, _)| *k == s) {
            let before = self.device.setting(s)?;
            self.changed_settings.push((s, before));
        }
        self.device.set_setting(s, &v)?;
        self.screen = None;
        self.invalidate();
        Ok(())
    }

    /// Simulate network conditions: through the capture proxy, or (offline only) the device itself.
    pub fn set_network(&mut self, c: network::Condition) -> Result<()> {
        if !self.device.simulate(&c)? && !self.net.set_condition(&c) {
            match c {
                network::Condition::Offline => self.device.set_offline(true)?,
                network::Condition::Normal => {
                    if self.net_condition.is_some() {
                        self.device.set_offline(false)?;
                    }
                }
                _ => bail!(
                    "slow networks and server errors are simulated by graphene's proxy: turn on API capture \
                     (`network.capture: proxy`; on iOS run `graphene setup-capture` once)"
                ),
            }
        }
        self.net_condition = if c == network::Condition::Normal { None } else { Some(c) };
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

/// What a step is called: its label, or what it does. A text that must not be shown is in neither.
fn named(label: &Option<String>, shown: &Action, action: &Action) -> String {
    match (label, action) {
        (Some(l), Action::Input { text, .. }) if !text.is_empty() => shown.hides(text).map_or(l.clone(), |h| l.replace(text.as_str(), &h)),
        (Some(l), _) => l.clone(),
        (None, _) => shown.describe(),
    }
}

#[cfg(test)]
mod tests;
