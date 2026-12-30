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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub index: usize,
    pub flow: Option<String>,
    pub feature: Option<String>,
    pub action: String,
    pub status: StepStatus,
    pub duration_ms: u64,
    pub screenshot: Option<String>,
    pub screen: Option<String>,
    pub error: Option<String>,
    pub findings: Vec<String>,
    pub started_ms: u64,
    /// The buttons and fields on screen after the step (digits as `#`), to notice screens that changed between runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<String>,
    /// The button or field the step used, as `controls` has it (two, where it holds the one that was named).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched: Vec<String>,
}

/// Timings and resource use, compared between runs.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Metrics {
    /// Each launch: ms until the first screen had content.
    #[serde(default)]
    pub launch_ms: Vec<u64>,
    /// The app's memory after each launch and at the end of the run.
    #[serde(default)]
    pub memory_mb: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunMeta {
    pub run_id: String,
    pub name: String,
    pub feature: Option<String>,
    pub project: String,
    pub platform: String,
    pub device: String,
    pub device_id: String,
    pub os_version: String,
    pub app_id: String,
    pub app_version: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: u64,
    /// passed | passed_with_issues | failed
    pub status: String,
    pub mode: String,
    pub flows: Vec<String>,
    pub network_capture: String,
    pub notes: Vec<String>,
    /// Tool/setup errors (not app issues). Any error makes the run status `error`.
    #[serde(default)]
    pub errors: Vec<String>,
    /// The tests that could not be run at all: a mistake in their file, a value they need that is missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_started: Vec<NotStarted>,
    pub tool_version: String,
    pub dir: String,
    #[serde(default)]
    pub metrics: Metrics,
    /// The earlier run this one was compared with (see changes.json).
    #[serde(default)]
    pub compared_with: Option<String>,
    /// Flow and scenario files run, by flow name: what `graphene verify` replays.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sources: std::collections::BTreeMap<String, String>,
    /// This session recorded as a flow (MCP-driven and plain-English sessions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<String>,
    /// Flow steps whose element was gone and could not be healed. The run went on; each one is repaired after it
    /// (see the run analysis, `graphene results`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stuck: Vec<StuckStep>,
    /// Each flow file run, with its time: what the next split run orders its queue by, and how a retried flow's
    /// attempts are told apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flow_runs: Vec<FlowRun>,
    /// Flows that failed once and passed when run again on another device (split runs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky: Vec<Flaky>,
    /// One device's part of a run on several devices: the combined run reports it (see matrix.rs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub part: bool,
    /// The tests that were being run when the run was stopped (Ctrl-C, a closed terminal), one for each device: neither
    /// passed nor failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unfinished: Vec<String>,
}

/// A test that could not be run, and why.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NotStarted {
    pub name: String,
    pub file: String,
    pub error: String,
}

/// A step that has begun, and what was logged since.
struct Begun {
    index: usize,
    what: String,
    at: Instant,
    said: Vec<String>,
}

/// One run of one flow file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FlowRun {
    pub name: String,
    /// The flow's test-case fields (id, precondition, expected result, priority), for the results workbook.
    #[serde(default, skip_serializing_if = "crate::flow::TestCase::is_empty")]
    pub case: crate::flow::TestCase,
    /// The flow file, as an absolute path.
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
    /// 1, or 2 for the retry of a flow that failed.
    pub attempt: u32,
    pub passed: bool,
    /// Every step passed, and it failed all the same: so many critical or high issues were found on its steps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub serious: usize,
    pub duration_ms: u64,
    /// The run steps it took (1-based, inclusive): setup steps included.
    pub first_step: usize,
    pub last_step: usize,
    /// The device it ran on, in a run on several devices (empty otherwise: the run's device).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A flow that failed on one device and passed when retried on another.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Flaky {
    pub flow: String,
    pub file: String,
    pub failed_on: String,
    pub passed_on: String,
    /// Why the first attempt failed.
    pub error: String,
}

/// A flow step that could not find its element, even by a close match: the flow is out of date or the control is
/// really gone. Holds what is needed to repair the flow without going back to the device.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StuckStep {
    pub flow: String,
    /// The flow file.
    pub file: String,
    /// The step's number in the flow file (1-based).
    pub step: usize,
    pub action: String,
    /// The run step it failed as.
    pub run_step: usize,
    pub screen: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
    /// The elements on screen when the step gave up, as `graphene inspect` lists them.
    pub elements: String,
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

/// Persisted as `run.json`; everything reports are built from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunData {
    pub meta: RunMeta,
    pub steps: Vec<StepRecord>,
    pub findings: Vec<Finding>,
}

impl RunData {
    /// Why the run failed when no step did: the serious issues found on the way.
    pub fn why(&self) -> Option<String> {
        if self.meta.status != "failed" || self.steps.iter().any(|s| s.status == StepStatus::Failed) {
            return None;
        }
        let ids: Vec<&str> = self.findings.iter().filter(|f| f.severity <= Severity::High).map(|f| f.id.as_str()).collect();
        let named = if ids.len() > 6 { format!("{} and {} more", ids[..5].join(", "), ids.len() - 5) } else { ids.join(", ") };
        (!ids.is_empty()).then(|| {
            format!(
                "Every step passed. It failed for the {} found on the way: {named}.",
                if ids.len() == 1 { "serious issue" } else { "serious issues" }
            )
        })
    }

    /// The critical and high issues found on the steps from `first` to `last`.
    pub fn serious_in(&self, first: usize, last: usize) -> usize {
        self.findings.iter().filter(|f| f.severity <= Severity::High && f.steps().any(|s| (first..=last).contains(&s))).count()
    }

    /// The tests that were not run at all, because what they need did not pass.
    pub fn not_run(&self) -> Vec<String> {
        let ran = |name: &String| self.steps.iter().any(|s| s.flow.as_ref() == Some(name) && s.status != StepStatus::Skipped);
        let mut out: Vec<String> = vec![];
        for name in self.steps.iter().filter(|s| s.status == StepStatus::Skipped).filter_map(|s| s.flow.clone()) {
            if !out.contains(&name) && !ran(&name) {
                out.push(name);
            }
        }
        out
    }

    pub fn load(dir: &Path) -> Result<RunData> {
        let p = dir.join("run.json");
        let text = std::fs::read_to_string(&p).with_context(|| format!("no run.json in {}", dir.display()))?;
        Ok(serde_json::from_str(&text)?)
    }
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
        let (mut device, claim) = device::connect_claimed(&cfg, opts.platform.or(web), opts.device.as_deref(), &run_label)?;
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
            _claim: claim,
        })
    }

    /// The app was not there when it was opened: noted as such, and neither as a failed step nor as an issue of the app.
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

    pub fn screen_size(&mut self) -> Result<(i32, i32)> {
        // (On a phone, a web page that is too wide is shrunk: more of it fits.)
        if let Some(s) = self.screen.filter(|_| !self.is_web()) {
            return Ok(s);
        }
        let s = self.device.screen_size()?;
        self.screen = Some(s);
        Ok(s)
    }

    /// Read the screen's elements, noticing when the app kept the read waiting (see `check_frozen`).
    fn read_tree(&mut self) -> Result<Vec<Element>> {
        // (Ends whatever waits for something to come up on the screen.)
        if util::stopping() {
            bail!(util::STOPPED);
        }
        let t0 = Instant::now();
        let els = self.device.hierarchy();
        let took = t0.elapsed();
        if took >= FROZEN && self.device.reads_wait_for_app() {
            self.hung = Some(self.hung.map_or(took, |h| h.max(took)));
        }
        els
    }

    /// The app answered a read of its screen only after 5 s or more, while the device answers quickly: its main
    /// thread was blocked. (When the next read is slow too, the device is.)
    fn check_frozen(&mut self, step: usize) -> Option<String> {
        let hung = self.hung.take()?;
        let t0 = Instant::now();
        let els = self.device.hierarchy().ok()?;
        if t0.elapsed() > Duration::from_millis(1000) {
            return None;
        }
        let mut f = Finding::new(
            format!("The app froze for {:.0} s", hung.as_secs_f64()),
            Severity::High,
            Category::Anr,
            Owner::Client,
            format!(
                "During this step the app did not respond for {:.1} s: its main (UI) thread was blocked, so taps and scrolling did nothing. \
                 Android offers the user to close an app that ignores a tap for 5 s. Move the work (network, database, files, locks, \
                 heavy computing) off the main thread.",
                hung.as_secs_f64()
            ),
        );
        f.key = format!("froze|{}|{}", ui::screen_name(&els), self.steps.get(step - 1).map(|s| s.action.clone()).unwrap_or_default());
        self.record_finding(f, Some(step), None)
    }

    /// Current hierarchy. Reads are cached until an action changes the screen (or for 2 s), so a step does not
    /// re-read what the previous step just settled on; lookups that miss re-read before giving up.
    pub fn hierarchy(&mut self) -> Result<Vec<Element>> {
        if let Some((t, els)) = &self.cache {
            if t.elapsed() < Duration::from_millis(2000) {
                return Ok(els.clone());
            }
        }
        let els = self.read_tree()?;
        self.cache = Some((Instant::now(), els.clone()));
        self.note_seen(&els, Instant::now());
        Ok(els)
    }

    /// Remember when the screen first looked like `els` (kept while it stays that way).
    fn note_seen(&mut self, els: &[Element], at: Instant) {
        let sig = still_sig(els);
        if self.seen.is_none_or(|(s, _)| s != sig) {
            self.seen = Some((sig, at));
        }
        // (What turns is a little wider or narrower at each look: a spinner is known by its middle.)
        let turning = std::mem::take(&mut self.turning);
        self.turning = els
            .iter()
            .filter(|e| e.is_spinner())
            .map(|e| {
                let c = e.bounds.center();
                let before = turning.iter().find(|((x, y), _)| (x - c.0).abs() <= 12 && (y - c.1).abs() <= 12);
                (c, before.map_or(at, |(_, t)| *t))
            })
            .collect();
        let was = std::mem::take(&mut self.placed);
        self.placed = els.iter().map(place).map(|p| (p, was.get(&p).copied().unwrap_or(at))).collect();
    }

    fn invalidate(&mut self) {
        self.cache = None;
        self.shot = None;
    }

    /// Wait until the screen has stayed the same, positions included, long enough to count as settled (or
    /// `settle_ms` passes). `before` is the layout from before the action, when known.
    ///
    /// Two equal reads are not enough: during an iOS push the old screen sits still at its parallax offset until
    /// the transition ends, and checking that frame gives false "cut off" and "overlap" findings. So the screen
    /// must stay still for `stable_ms` while it has not reacted to the action yet (a reply may still be on its
    /// way) or while elements stick out past a side edge (a transition in progress). Once it has changed and
    /// nothing sticks out, 30% of that is enough (150 ms by default: three equal reads), and less where the page itself
    /// says that it is done.
    pub fn settle(&mut self, before: Option<String>) -> Result<Vec<Element>> {
        self.invalidate();
        let width = self.screen_size().map(|s| s.0).unwrap_or(0);
        let t = &self.cfg.timeouts;
        let (poll, stable) = (Duration::from_millis(t.poll_ms), Duration::from_millis(t.stable_ms));
        let deadline = Instant::now() + Duration::from_millis(t.settle_ms);
        std::thread::sleep(poll.min(Duration::from_millis(300)));
        let mut read_at = Instant::now();
        let mut last = self.read_tree()?;
        self.note_seen(&last, read_at);
        let mut state = layout(&last);
        let mut changed = before.is_some_and(|b| b != state);
        // `launch` has been watching the first screen already: count from when it appeared.
        let shown = self.launched.take().and(self.seen).filter(|(s, _)| *s == still_sig(&last));
        let mut since = shown.map_or(read_at, |(_, t)| t);
        while Instant::now() < deadline {
            // Reads start at most every poll_ms; a slow read (idb CLI ~250 ms) already counts as the wait.
            std::thread::sleep(poll.saturating_sub(read_at.elapsed()));
            read_at = Instant::now();
            let Ok(next) = self.read_tree() else { continue };
            self.note_seen(&next, read_at);
            let next_state = layout(&next);
            if next_state != state {
                since = read_at;
                state = next_state;
                changed = true;
            }
            last = next;
            let needed = if changed && !off_side_edge(&last, width) { stable * 3 / 10 } else { stable };
            let same_for = read_at.duration_since(since);
            if same_for >= needed || changed && same_for >= BRIEFLY && self.at_rest(&last) {
                break;
            }
        }
        self.cache = Some((Instant::now(), last.clone()));
        Ok(last)
    }

    /// Was this on the screen already before the last action?
    fn was_shown(&mut self, sel: &Selector) -> bool {
        let screen = self.screen_size().unwrap_or((i32::MAX, i32::MAX));
        self.acted.as_ref().is_some_and(|(_, els)| {
            els.as_ref().is_none_or(|els| ui::find(els, sel, screen).is_some() || ui::find_anywhere(els, sel).is_some())
        })
    }

    /// Wait for the server to answer what the app has asked it since the last action, as far as the device can tell (web
    /// pages can). `false`: there was nothing to wait for, and the screen is what it was.
    fn wait_for_answers(&mut self, until: Instant) -> Result<bool> {
        let Some(since) = self.acted.as_ref().map(|(t, _)| *t).filter(|_| self.is_web()) else { return Ok(false) };
        let mut waited = false;
        loop {
            let open: Vec<String> = self.device.unanswered(since).into_iter().filter(|c| !self.endless.contains(c)).collect();
            if open.is_empty() {
                return Ok(waited);
            }
            waited = true;
            let was = layout(&self.hierarchy()?);
            while !util::stopping() && Instant::now() < until && self.device.unanswered(since).iter().any(|c| open.contains(c)) {
                std::thread::sleep(Duration::from_millis(30));
            }
            if Instant::now() >= until {
                self.endless.extend(self.device.unanswered(since));
                self.invalidate();
                return Ok(true);
            }
            // (What the page makes of the answer, which may be to ask for more.)
            self.settle(Some(was))?;
        }
    }

    /// Does the app say that it is done with what it was doing (web pages can)? Never when `stable_ms` was raised: then
    /// it is waited for in full.
    fn at_rest(&mut self, els: &[Element]) -> bool {
        self.cfg.timeouts.stable_ms <= crate::config::Timeouts::default().stable_ms
            && !els.iter().any(Element::is_loading)
            && self.device.at_rest()
    }

    /// Find `sel` on screen (waiting up to `timeout_ms`) and where to touch it.
    ///
    /// With `touch`, an element that has just arrived where it is (in an alert or sheet that is opening, a list that
    /// is still gliding) is only touched once it has been there for `stable_ms`: a tap during the animation is
    /// ignored by the app, or only stops the list. The rest of the screen may keep moving (a banner). A web page that
    /// says it is done is not waited for that long.
    fn resolve(&mut self, sel: &Selector, timeout_ms: u64, touch: bool) -> Result<(Option<Element>, (i32, i32))> {
        let screen = self.screen_size()?;
        let web = self.is_web();
        // How often a web page was scrolled to the element, and what lies over it.
        let (mut reveals, mut covered) = (0, String::new());
        if let Some(n) = sel.element {
            let el = self
                .listing
                .get(n)
                .cloned()
                .with_context(|| format!("{NO_ELEMENT}{n} in the last list of the screen: look at the screen again for its numbers"))?;
            let listing = self.listing.clone();
            self.last_target = Some((el.clone(), record::picked(&el, &listing, screen)));
            if touch {
                self.note_touched(Some(&el), &listing, screen);
            }
            return Ok((Some(el.clone()), el.touch_point()));
        }
        if let Some(p) = sel.resolve_point(screen) {
            if let Some(e) = self.aimed.take() {
                let els = self.hierarchy()?;
                self.last_target = Some((e.clone(), record::stable_selector(&e, &els, screen)));
            }
            return if touch && self.replaying.is_some() { self.resolve_position(sel, p, screen) } else { Ok((None, p)) };
        }
        let started = Instant::now();
        let deadline = started + Duration::from_millis(timeout_ms);
        // (A picture shows the text of a check box, and not whether it is ticked.)
        let state = [sel.enabled, sel.checked, sel.selected, sel.focused].iter().any(Option::is_some);
        let read_text = !state && (sel.text.is_some() || sel.any.is_some() || sel.contains.is_some() || sel.matches.is_some());
        // Screens (fingerprints) already looked for the text in a screenshot.
        let mut read: Vec<u64> = vec![];
        // Digits on their own are only read by the recogniser that may have to load its model first.
        let digits = [&sel.text, &sel.any, &sel.contains, &sel.matches]
            .iter()
            .any(|t| t.as_ref().is_some_and(|t| t.trim().chars().count() <= 2 && t.chars().any(|c| c.is_ascii_digit())));
        let mut worth_waiting = digits && !web;
        // A read of the screen that fails now and then (the device is busy) is tried again.
        let mut misread = 0;
        // The read in progress: the screen it is of, and where its result arrives.
        let mut reading: Option<(u64, std::sync::mpsc::Receiver<Result<Vec<Element>>>)> = None;
        // A replayed step whose element is gone: after a short wait, try healing before waiting it out.
        let mut may_heal = self.healable && self.replaying.is_some() && self.cfg.flows.heal;
        // (fingerprint, since): how long the screen has looked the same.
        let mut same: Option<(u64, Instant)> = None;
        let settled = Duration::from_millis(self.cfg.timeouts.stable_ms);
        // (message, since): an error message the app has been showing instead of the element.
        let mut error: Option<(String, Instant)> = None;
        let visible = |els: &[Element]| -> String {
            // (To touch something, what can be touched is of interest first.)
            let (first, rest): (Vec<_>, Vec<_>) =
                ui::interesting(els, screen).into_iter().partition(|e| touch && (e.clickable || e.editable) && e.class != "Key");
            let list = first.iter().chain(&rest).take(30);
            list.map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect::<Vec<_>>().join(", ")
        };
        let before = self.known_key.as_ref().filter(|_| self.healable).and_then(|k| self.known.of(k)).cloned();
        let mut keyboard_up = true;
        let (mut brought, mut told) = (0, false);
        // (Something may load for ever: then the check is made all the same.)
        let loaded = started + Duration::from_millis((timeout_ms / 2).min(10_000));
        loop {
            let els = match self.hierarchy() {
                Err(_) if misread < 3 => {
                    misread += 1;
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                r => r?,
            };
            misread = 0;
            let sig = ui::fingerprint(&els);
            // Stillness ignores digits that tick (a countdown, a clock) but not positions.
            let layout_sig = still_sig(&els);
            if same.is_none_or(|(s, _)| s != layout_sig) {
                same = Some((layout_sig, self.seen.filter(|(s, _)| *s == layout_sig).map_or_else(Instant::now, |(_, t)| t)));
            }
            let mut found = ui::find(&els, sel, screen);
            // What is typed goes into a field, not into a text that happens to contain the field's name.
            if self.typing && found.is_some_and(|e| !e.editable && !ui::exact(e, sel)) {
                found = ui::find_all(&els, sel, screen).into_iter().find(|e| e.editable).or(found);
            }
            // (On a web page the caption of a field is an element too, and often not tied to the field.)
            let mut by_caption = false;
            if let Some(caption) = found.filter(|e| web && self.typing && !e.editable) {
                let named = ui::find_all(&els, sel, screen).into_iter().find(|e| e.editable && ui::exact(e, sel));
                let field = named.or_else(|| ui::field_of(&els, caption, screen));
                by_caption = field.is_some();
                found = field.or(found);
            }
            // A web page can be longer than the window: bring the element into view, as a person would scroll to it.
            let sure = |e: &Element| by_caption || ui::exact(e, sel);
            if web && reveals < 8 && found.is_none_or(|e| !sure(e)) {
                let other = ui::find_anywhere(&els, sel).filter(|e| found.is_none() || ui::exact(e, sel));
                // (In view, when what it is "below" or "left of" is not.)
                found = other.filter(|e| ui::in_view(e, screen)).or(found);
                let outside = other.filter(|e| !ui::in_view(e, screen)).cloned();
                if let Some(r) = outside.and_then(|e| self.device.reveal(&e).ok().flatten()) {
                    covered = r.over;
                    if r.moved {
                        reveals += 1;
                        self.invalidate();
                        continue;
                    }
                }
            }
            // A check for part of a text ("$") says little while the screen is still loading what it is about.
            let loading = !touch && Instant::now() < loaded && els.iter().any(|e| e.is_loading() && ui::in_view(e, screen));
            if loading && found.is_some_and(|e| sel.contains.is_some() || !ui::exact(e, sel)) {
                found = None;
            }
            // "Add" is gone and "Add to list", which was there beside it when the flow last passed, contains it: not that.
            if let Some(b) = before.as_ref().filter(|_| found.is_some_and(|e| !sure(e))) {
                found = ui::find_all(&els, sel, screen).into_iter().find(|e| !b.was_another(e));
            }
            let steady = same.is_some_and(|(_, t)| t.elapsed() >= settled);
            if let Some(e) = found {
                // "PAY" contained in "Payment from …" may only mean the screen is still loading:
                // take a partial match once the screen has settled, and an exact one at once
                // (to touch it, once the screen is still).
                let there = self.placed.get(&place(e)).map_or(Duration::ZERO, Instant::elapsed);
                let still = !touch || there >= settled || there >= BRIEFLY && self.at_rest(&els);
                // (A web form often enables its button a moment after the last field is filled in.)
                let still = still && (e.enabled || !web || !touch);
                // (A heading that only contains the name, "Pay anyone" for "PAY", does nothing when touched: what is meant may
                // still be on its way from the server, however still the screen is.)
                let heading = touch
                    && !sure(e)
                    && !(e.clickable || e.editable)
                    && crate::known::element_at(&els, e.bounds.center(), screen).is_none()
                    && started.elapsed() < HEADING;
                if (still && !heading && (steady || sure(e))) || Instant::now() >= deadline {
                    let stable = record::stable_selector(e, &els, screen);
                    self.last_target = Some((e.clone(), record::keep_place(sel, stable, e, &els, screen)));
                    let e = e.clone();
                    if self.healable && !sure(&e) {
                        self.log(&format!("       (\"{}\", which contains it)", util::short(&e.label(), 60)));
                    }
                    self.note_touched(Some(&e), &els, screen);
                    return Ok((Some(e.clone()), sel.touch_point(&e)));
                }
            }
            // Its button is below the edge of the screen: bring the rest of the card or row into view.
            if touch && !web && found.is_none() && steady && brought < 2 && ui::belongs_elsewhere(&els, sel, screen) {
                brought += 1;
                let name = sel.next_to.as_ref().and_then(|n| ui::find(&els, n, screen)).map_or(0, |e| e.bounds.center().1);
                if name > screen.1 / 3 {
                    self.drag_list((name - screen.1 / 4).min(screen.1 * 6 / 10))?;
                    self.settle(None)?;
                    continue;
                }
            }
            if found.is_none() && self.tap_once_more(&els)? {
                may_heal = self.healable && self.replaying.is_some() && self.cfg.flows.heal;
                continue;
            }
            // iOS 27 leaves out what is behind the keyboard: put that away once, as a person would, and look again.
            if touch && found.is_none() && keyboard_up && steady && started.elapsed() >= Duration::from_millis(1200) {
                if let Some(top) = keyboard_top(&els) {
                    keyboard_up = false;
                    if self.hide_keyboard(top, sel).is_ok() {
                        continue;
                    }
                }
            }
            // Not in the accessibility tree: look for the text in a screenshot. Only on a screen that has settled
            // (one still loading has not drawn it either, and a read costs a screenshot and text recognition,
            // which is slow when Vision is cold or busy with parallel runs), once per screen. A screen that never
            // settles is read once, halfway through the wait, and so is one that says it is loading.
            let halfway = started.elapsed() * 2 >= Duration::from_millis(timeout_ms);
            let ready = steady && !els.iter().any(Element::is_spinner);
            if found.is_none() && read_text && reading.is_none() && !read.contains(&sig) && (ready || (halfway && read.is_empty())) {
                read.push(sig);
                reading = self.start_reading().ok().map(|rx| (sig, rx));
            }
            match reading.as_ref().map(|(of, rx)| (*of, rx.try_recv())) {
                Some((of, Ok(Ok(r)))) => {
                    // (A second, exact read of the same screen may follow: waited for only where this one saw nothing.)
                    // (Not for a web page, whose texts are elements, but for what is painted on a canvas.)
                    worth_waiting |= r.is_empty() && !web;
                    // (What was read of a screen that has changed since is out of date.)
                    // (A part of the label of something that is known to be another element, as for what is found in the tree.)
                    let another = |e: &Element| {
                        let on = crate::known::element_at(&els, e.bounds.center(), screen);
                        !ui::exact(e, sel) && before.as_ref().is_some_and(|b| b.was_another(e) || on.is_some_and(|x| b.was_another(&x)))
                    };
                    if let Some(e) = ui::find(&r, sel, screen).filter(|e| of == sig && !another(e)) {
                        if self.healable {
                            self.log(&format!("       (read from the screenshot: \"{}\")", util::short(&e.label(), 60)));
                        }
                        let stable = record::stable_selector(e, &r, screen);
                        self.last_target = Some((e.clone(), record::keep_place(sel, stable, e, &r, screen)));
                        return Ok((Some(e.clone()), sel.touch_point(e)));
                    }
                }
                Some((_, Err(std::sync::mpsc::TryRecvError::Empty))) | None => {}
                Some(_) => reading = None,
            }
            // (On a screen that has settled: one still loading lacks more than this element.)
            let waited = started.elapsed() >= Duration::from_millis(timeout_ms.min(2500));
            if found.is_none() && may_heal && waited && (steady || halfway) {
                may_heal = false;
                if let Some((e, why)) = self.find_renamed(&els, sel, screen) {
                    let new_sel = record::stable_selector(&e, &els, screen);
                    self.note_heal(sel, &new_sel, &why);
                    self.note_touched(Some(&e), &els, screen);
                    self.last_target = Some((e.clone(), new_sel));
                    return Ok((Some(e.clone()), e.touch_point()));
                }
            }
            // An error the app keeps showing will not turn into the element: stop waiting instead of waiting it out.
            if found.is_none() {
                error = self.checker.error_message(&els).map(|m| match error.take() {
                    Some((prev, since)) if prev == m => (prev, since),
                    _ => (m.to_string(), Instant::now()),
                });
                if let Some((m, since)) = &error {
                    if since.elapsed() >= ERROR_SHOWN {
                        bail!(
                            "{} not found: the app shows \"{}\" instead (graphene stops waiting once an error stays on screen). Visible: {}",
                            sel.describe(),
                            util::short(m, 80),
                            visible(&els)
                        );
                    }
                }
            }
            // (A read of this very screen still in progress may yet find it.)
            let pending = worth_waiting
                && !device::ocr::is_stuck()
                && reading.as_ref().is_some_and(|(of, _)| *of == sig)
                && started.elapsed() < deadline - started + OCR_LOAD;
            if pending && !told && Instant::now() >= deadline {
                told = true;
                self.log(
                    "       (macOS is loading its text reader, to look for it in a picture of the screen: up to a minute the first time)",
                );
            }
            if Instant::now() >= deadline && !pending {
                if !covered.is_empty() {
                    bail!("{} is covered by \"{}\" and stayed so for {timeout_ms} ms", sel.describe(), util::short(&covered, 60));
                }
                // (A test that names a button by a wrong text fails here as an app without the button does: say what is
                // there that it may have meant.)
                let unanswered = self.after_unanswered();
                // (The same text with another amount, or a button that is there and disabled, is no typo of the test's.)
                let other = ui::other_value(&els, sel, screen).map(|v| {
                    format!("{} {v}", Selector { says: None, enabled: None, checked: None, selected: None, ..sel.clone() }.describe())
                });
                let other = other.or_else(|| record::with_other_numbers(&els, sel, screen).map(|l| format!("\"{l}\"")));
                if let Some(why) = ui::why_not(&els, sel, screen) {
                    bail!("{}{NOT_FOUND_WITHIN}{timeout_ms} ms: {why}. Visible: {}", sel.describe(), visible(&els));
                }
                let near = if other.is_some() { vec![] } else { record::closest(&els, sel, screen) };
                let near = match near.as_slice() {
                    [] if other.is_some() => format!(" {OTHER_VALUE}{}.", other.unwrap_or_default()),
                    [] => String::new(),
                    [one] => format!(" {DID_YOU_MEAN}\"{one}\"?"),
                    many => format!(" {DID_YOU_MEAN}{}?", many.iter().map(|l| format!("\"{l}\"")).collect::<Vec<_>>().join(" or ")),
                };
                bail!(
                    "{}{NOT_FOUND_WITHIN}{} ms.{near} Visible: {}{}",
                    sel.describe(),
                    timeout_ms,
                    visible(&els),
                    self.after_blind() + &unanswered + &std::mem::take(&mut self.hint)
                );
            }
            self.invalidate();
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
        }
    }

    /// Where to touch for a fixed position in a flow. It says nothing about what it is meant for, so graphene goes by
    /// what was there when the flow last passed: if that has moved, it is touched where it is now; if something
    /// else is there now, the step fails instead of pressing that.
    fn resolve_position(&mut self, sel: &Selector, at: (i32, i32), screen: (i32, i32)) -> Result<(Option<Element>, (i32, i32))> {
        let before = self.known_key.as_ref().and_then(|k| self.known.of(k)).cloned();
        let deadline = Instant::now() + Duration::from_millis(2500);
        let (els, hit) = loop {
            let els = self.hierarchy().unwrap_or_default();
            let hit = crate::known::element_at(&els, at, screen);
            // (The screen may still be on its way to what it was.)
            let Some(b) = before.as_ref().filter(|b| b.target.is_some()) else { break (els, hit) };
            if hit.as_ref().is_some_and(|e| b.is_target(e, &els, screen)) || Instant::now() >= deadline {
                break (els, hit);
            }
            self.invalidate();
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
        };
        let there = hit.as_ref().map_or("nothing that can be touched".into(), |e| {
            let unlabelled = e.text.trim().is_empty() && e.desc.trim().is_empty();
            if unlabelled { format!("an unlabelled {}", e.short_class()) } else { format!("\"{}\"", util::short(&e.label(), 60)) }
        });
        if let Some((b, was)) = before.as_ref().and_then(|b| b.target.as_ref().map(|t| (b, t))) {
            if !hit.as_ref().is_some_and(|e| b.is_target(e, &els, screen)) {
                let moved = b.find(&els, screen).filter(|_| self.healable && self.cfg.flows.heal);
                if let (None, Some(_)) = (&moved, hit.as_ref().filter(|e| b.may_be(e))) {
                    self.log(&format!("       (at this position: {there}; last time {})", was.describe()));
                    self.blind = Some((self.steps.len() + 1, there));
                    self.note_touched(hit.as_ref(), &els, screen);
                    return Ok((None, at));
                }
                let Some(e) = moved else {
                    bail!(
                        "{} {MOVED}: {there} is there now, and it was {} when this flow last passed. Not touched. Name the element \
                         instead of its position: {}",
                        sel.describe(),
                        was.describe(),
                        self.on_screen(&els, screen)
                    );
                };
                let new_sel = record::stable_selector(&e, &els, screen);
                self.note_heal(sel, &new_sel, &format!("graphene (it has moved; {there} is at the old position now)"));
                self.note_touched(Some(&e), &els, screen);
                self.last_target = Some((e.clone(), new_sel));
                return Ok((Some(e.clone()), e.touch_point()));
            }
        }
        self.log(&format!("       (at this position: {there})"));
        self.blind = Some((self.steps.len() + 1, there));
        self.note_touched(hit.as_ref(), &els, screen);
        Ok((None, at))
    }

    /// A renamed button that pays, sends, deletes or the like is not pressed on a guess, however good: it may
    /// do at once what the old one only led to. It is named in the step's error instead.
    fn unless_final(&mut self, e: Element, why: String) -> Option<(Element, String)> {
        if crate::known::is_final(&e.label(), &self.cfg.explore.avoid) {
            self.hint = format!(
                ". It may be called \"{}\" now ({}). graphene does not press a button like that on a guess: if it is the one, change the step",
                util::short(&e.label(), 60),
                why.trim_start_matches("graphene (").trim_end_matches(')')
            );
            return None;
        }
        Some((e, why))
    }

    /// The element of a step whose selector finds nothing any more, and how it was told.
    fn find_renamed(&mut self, els: &[Element], sel: &Selector, screen: (i32, i32)) -> Option<(Element, String)> {
        let before = self.known_key.as_ref().and_then(|k| self.known.of(k)).cloned();
        let another = |e: &Element| before.as_ref().is_some_and(|b| b.was_another(e));
        if let Some(e) = record::heal(els, sel, screen, another) {
            return Some((e, "graphene".into()));
        }
        if let Some(e) = before.as_ref().and_then(|b| b.renamed(els, screen)) {
            return self.unless_final(e, "graphene (the new button in its place since this flow last passed)".into());
        }
        // (Only a text can have been replaced in the code, and only one that says which element is meant.)
        let text = sel.any.as_ref().or(sel.text.as_ref()).or(sel.desc.as_ref()).or(sel.contains.as_ref())?.clone();
        if sel.has_place() || sel.index.is_some() {
            return None;
        }
        let changes = self.replaced.entry(text.clone()).or_insert_with(|| crate::known::replaced_in_code(&self.cfg, &text)).clone();
        let (e, commit) = changes.iter().find_map(|c| c.find(&text, els, screen).filter(|e| !another(e)).map(|e| (e, c.commit.clone())))?;
        self.unless_final(e, format!("graphene (renamed in the app's code by {commit})"))
    }

    /// Remember what the current step touches, for the flow's next run.
    fn note_touched(&mut self, e: Option<&Element>, els: &[Element], screen: (i32, i32)) {
        if let Some(e) = e {
            // (A text in a row of a list is that row.)
            let row = crate::known::element_at(els, e.bounds.center(), screen);
            self.touched = row.iter().chain([e]).map(control_label).filter(|l| !l.is_empty()).collect();
            self.touched.dedup();
        }
        if let (true, Some(key)) = (self.healable, self.known_key.clone()) {
            self.known.note(key, crate::known::Touched::new(e, els, screen));
        }
    }

    /// Start a flow: what its steps touched when it last passed.
    pub fn begin_known(&mut self, source: Option<&Path>) {
        self.known = crate::known::Known::load(&self.cfg, source, &self.meta.platform);
        self.blind = None;
    }

    pub fn end_known(&mut self, passed: bool) {
        if passed {
            self.known.save(&self.cfg);
        }
        self.known = Default::default();
        self.blind = None;
    }

    /// After a step that found nothing: the step before it touched a position, which may have been the wrong thing.
    fn after_blind(&self) -> String {
        match &self.blind {
            Some((step, there)) if *step == self.steps.len() => format!(
                ". The step before it touched a fixed position, where {there} was: if that is not what it was meant for, name the \
                 element there instead of its position"
            ),
            _ => String::new(),
        }
    }

    /// What can be seen, for an error message.
    fn on_screen(&self, els: &[Element], screen: (i32, i32)) -> String {
        let list: Vec<String> =
            ui::interesting(els, screen).iter().take(20).map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect();
        format!("on screen are {}", list.join(", "))
    }

    /// A replayed step now finds its element with `new`: say so, and update the step in its flow file.
    fn note_heal(&mut self, old: &Selector, new: &Selector, by: &str) {
        let Some((file, idx)) = self.replaying.clone() else { return };
        let mut msg = format!("Healed step {} ({} → {})", idx + 1, old.describe(), new.describe());
        if let Some(path) = file {
            match self.rewrite_flow_step(
                &path,
                idx,
                new,
                &format!("healed by {by} on {}: was {}", &util::now_rfc3339()[..10], old.describe()),
            ) {
                Ok(()) => {
                    msg.push_str(&format!(" and updated {}", path.display()));
                    // (The next run knows the step by what it says then.)
                    self.known_key = self.known_key.take().map(|k| k.replace(&old.describe(), &new.describe()));
                }
                Err(e) => msg.push_str(&format!("; could not update {}: {e:#}", path.display())),
            }
        }
        self.log(&format!("       ↻ {msg}"));
        self.meta.notes.push(msg.clone());
        self.heals.push(msg);
    }

    fn rewrite_flow_step(&self, path: &Path, idx: usize, sel: &Selector, note: &str) -> Result<()> {
        let text = std::fs::read_to_string(path)?;
        let step = record::retarget_step(&text, idx, sel).context("cannot find the step in the file")?;
        let new_text = record::rewrite_step(&text, idx, &step, note).context("the file's layout is not one graphene can edit safely")?;
        std::fs::write(path, new_text)?;
        Ok(())
    }

    /// The driving AI redid a step that could not be found (see `pending_heal`): update the flow file with the
    /// element it used. Returns what was updated.
    pub fn apply_pending_heal(&mut self) -> Option<String> {
        let (path, idx, desc, failed_step) = self.pending_heal.clone()?;
        let (_, sel) = self.last_target.clone()?;
        self.pending_heal = None;
        let file = path.display().to_string();
        self.meta.stuck.retain(|st| !(st.file == file && st.step == idx + 1));
        // The step failed because the flow was out of date, not the app: drop that failure.
        self.findings.remove(|f| f.category == Category::Functional && f.step == Some(failed_step) && f.title.starts_with("Step failed"));
        if let Some(rec) = self.steps.get_mut(failed_step.wrapping_sub(1)) {
            rec.status = StepStatus::Skipped;
            rec.error = Some(format!("{} (the flow was out of date; redone and updated)", rec.error.clone().unwrap_or_default()));
            rec.findings.clear();
        }
        let note = format!("updated by the AI on {}: was {desc}", &util::now_rfc3339()[..10]);
        let msg = match self.rewrite_flow_step(&path, idx, &sel, &note) {
            Ok(()) => format!("Updated step {} of {} to {}", idx + 1, path.display(), sel.describe()),
            Err(e) => format!("Could not update step {} of {}: {e:#}", idx + 1, path.display()),
        };
        self.meta.notes.push(msg.clone());
        self.heals.push(msg.clone());
        Some(msg)
    }

    /// Add a step to this session's recording, with the element it touched as a stable selector and its text
    /// as given (variables, not their values).
    fn record_step(&mut self, action: &Action, ok: bool) {
        let raw = self.record_text.take();
        if !self.record || !self.cfg.flows.record || self.replaying.as_ref().is_some_and(|(f, _)| f.is_some()) {
            return;
        }
        // A failed tap changed nothing; a failed check is still a check worth replaying.
        if !ok && action.mutates() {
            return;
        }
        let stable = self.last_target.as_ref().map(|(_, s)| s.clone());
        let retarget =
            |sel: &Selector| if sel.element.is_some() || sel.any.is_some() { stable.clone().unwrap_or(sel.clone()) } else { sel.clone() };
        let action = match action {
            Action::Tap(s) => Action::Tap(retarget(s)),
            Action::LongPress(s) => Action::LongPress(retarget(s)),
            Action::Hover(s) => Action::Hover(retarget(s)),
            Action::Input { target: Some(s), text, clear, enter, secret, given } => Action::Input {
                target: Some(retarget(s)),
                text: text.clone(),
                clear: *clear,
                enter: *enter,
                secret: *secret,
                given: given.clone(),
            },
            a @ (Action::WaitFor { target, .. } | Action::AssertVisible { target, .. } | Action::AssertNotVisible { target, .. })
                if target.element.is_some() =>
            {
                let t = retarget(target);
                match a {
                    Action::WaitFor { timeout, .. } => Action::WaitFor { target: t, timeout: *timeout },
                    Action::AssertVisible { timeout, .. } => Action::AssertVisible { target: t, timeout: *timeout },
                    _ => Action::AssertNotVisible { target: t, timeout: None },
                }
            }
            a => a.clone(),
        };
        let as_given = |t: &str| self.given_texts.iter().find(|(now, _)| now == t).map(|(_, raw)| raw.clone());
        let raw = raw.filter(|r| !matches!(action, Action::Input { secret: true, .. }) || r.contains("${"));
        let raw = raw.or_else(|| match &action {
            Action::Input { text, .. } => as_given(text),
            Action::Keypad { keys, .. } => as_given(keys),
            _ => None,
        });
        // (Two passwords in one test are two names.)
        let raw = raw.or_else(|| match &action {
            Action::Input { text, secret: true, .. } => {
                let known = self.unnamed_secrets.iter().position(|s| s == text);
                let n = known.unwrap_or_else(|| {
                    self.unnamed_secrets.push(text.clone());
                    self.unnamed_secrets.len() - 1
                });
                Some(if n == 0 {
                    record::SECRET_PLACEHOLDER.into()
                } else {
                    record::SECRET_PLACEHOLDER.replace('}', &format!("_{}}}", n + 1))
                })
            }
            _ => None,
        });
        if let Some(mut step) = record::step_value(&action, raw.as_deref()) {
            record::replace_texts(&mut step, &as_given);
            self.recorded.push((step, action.mutates()));
        }
    }

    /// Save the recording as a flow file when the session did something worth replaying.
    /// How many steps are recorded; with a number, only that many are kept.
    pub fn recorded_steps(&mut self, keep: Option<usize>) -> usize {
        self.recorded.truncate(keep.unwrap_or(usize::MAX));
        self.recorded.len()
    }

    /// The steps recorded after the first `n`.
    pub fn recorded_from(&self, n: usize) -> Vec<serde_yaml::Value> {
        self.recorded.iter().skip(n).map(|(s, _)| s.clone()).collect()
    }

    pub fn take_recording(&mut self) -> Vec<serde_yaml::Value> {
        std::mem::take(&mut self.recorded).into_iter().map(|(s, _)| s).collect()
    }

    /// End a session that was no test (`graphene new`): the device is as it was, and nothing is left of the run.
    pub fn discard(&mut self) {
        self.end_flow();
        self.restore_device();
        self.net.stop(self.device.as_mut());
        self.evidence.flush();
        self.finished = true;
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn save_recording(&mut self) {
        if !self.cfg.flows.record || self.recorded.len() < 2 || !self.recorded.iter().any(|(_, m)| *m) {
            return;
        }
        let name = self.meta.feature.clone().or_else(|| self.feature.clone()).unwrap_or_else(|| self.meta.name.clone());
        let mut steps: Vec<serde_yaml::Value> = self.recorded.iter().map(|(s, _)| s.clone()).collect();
        // Replays start from a fresh launch: `launch` alone brings back the app where it was left.
        if steps.first().and_then(serde_yaml::Value::as_str) == Some("launch") {
            steps.insert(0, serde_yaml::Value::String("stop".into()));
        }
        let dir = self.cfg.resolve(&self.cfg.flows.dir);
        self.cfg.ensure_workspace();
        // (Another test may have the name already, as names are cut short: this one gets a number, unless it is that test.)
        let (path, saved_already) = record::free_file(&dir, &name, &steps);
        let shown = path.strip_prefix(&self.cfg.root).map(Path::to_path_buf).unwrap_or(path.clone());
        let body = steps.iter().map(record::step_line).collect::<Vec<_>>().join("\n");
        let mut header = format!(
            "Recorded by graphene on {} (session: {}, {}, {}).\nReplay it with: graphene run {}",
            &util::now_rfc3339()[..10],
            self.meta.mode,
            self.meta.platform,
            self.meta.device,
            shown.display()
        );
        // (What was typed without a variable has a name that graphene gave it, which nobody has set.)
        let bare = |v: &str| v.trim_start_matches("${").trim_end_matches('}').to_string();
        let mut named = util::var_names(&body);
        named.retain(|n| n.starts_with(&bare(record::PIN_PLACEHOLDER)) || n.starts_with(&bare(record::SECRET_PLACEHOLDER)));
        named.sort();
        named.dedup();
        for var in &named {
            header.push_str(&format!(
                "\nSet {var} before replaying (environment, or the macOS Keychain: security add-generic-password -U -s graphene -a {var} -w)."
            ));
        }
        let text = record::flow_file(&name, self.meta.feature.as_deref().or(self.feature.as_deref()), &header, &steps);
        let _ = std::fs::write(self.dir.join("recorded-flow.yaml"), &text);
        self.meta.replay = Some(self.dir.join("recorded-flow.yaml").display().to_string());
        // (The tests that were run are saved already: a recording of them all would be one more test.)
        if self.meta.mode == "flows" {
            return;
        }
        // A test that failed is no test to keep: it would fail in every `graphene run all` after it, and as a failed
        // tap is left out of the recording, it would not even be the same test. It is saved once it passes.
        if !self.meta.errors.is_empty() || self.steps.iter().any(|s| s.status == StepStatus::Failed) {
            if !self.keep_flow {
                return;
            }
            self.meta.notes.push(format!(
                "Not saved to {}: a step failed. Its steps are in {}; once the test passes, it is saved.",
                dir.strip_prefix(&self.cfg.root).unwrap_or(&dir).display(),
                self.dir.join("recorded-flow.yaml").display()
            ));
            return;
        }
        if !self.keep_flow {
            self.meta.notes.push(format!(
                "To keep this test and run it again: add --save to the command. (Its steps: {})",
                self.dir.join("recorded-flow.yaml").display()
            ));
            return;
        }
        if saved_already {
            self.meta.notes.push(format!("This test is saved already: {} (graphene run {})", shown.display(), shown.display()));
            self.saved_flow = Some(path);
            return;
        }
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &text)).is_ok() {
            let numbered = path.file_stem().is_some_and(|s| s.to_string_lossy() != util::slug(&name));
            let why = if numbered { ". Another test has that name: --name gives this one a name of its own" } else { "" };
            self.meta.notes.push(format!(
                "Saved this session as a replayable flow: {} (graphene run {}){why}",
                shown.display(),
                shown.display()
            ));
            for var in util::missing_vars(&body, &Default::default()).iter().filter(|v| named.contains(v)) {
                self.meta.notes.push(format!("The password or PIN typed is not in the saved test. {}", util::missing_var_help(var)));
            }
            self.meta.replay = Some(std::fs::canonicalize(&path).unwrap_or(path.clone()).display().to_string());
            self.saved_flow = Some(path);
        }
    }

    /// Text found in a screenshot by text recognition, as elements in device coordinates. For UI the
    /// accessibility tree does not expose. Off with `GRAPHENE_OCR=0`.
    fn recognized_elements(&mut self) -> Result<Vec<Element>> {
        use std::sync::mpsc::RecvTimeoutError::Timeout;
        let (rx, mut last, mut told) = (self.start_reading()?, None, false);
        loop {
            match rx.recv_timeout(if told { OCR_LOAD * 2 } else { Duration::from_secs(4) }) {
                Ok(r) => last = Some(r),
                Err(Timeout) if !told => {
                    told = true;
                    self.log(
                        "       (macOS is loading its text reader, to find the keys: up to a minute the first time. Please touch nothing)",
                    );
                }
                // (The last one is the exact one.)
                Err(_) => return last.context("text recognition stopped")?,
            }
        }
    }

    /// Take a screenshot and read its text in the background: its words at once, then everything exactly, which can
    /// take most of a minute the first time (macOS loads the model), and the element may well appear meanwhile.
    fn start_reading(&mut self) -> Result<std::sync::mpsc::Receiver<Result<Vec<Element>>>> {
        if std::env::var("GRAPHENE_OCR").is_ok_and(|v| v == "0") {
            bail!("text recognition is off (GRAPHENE_OCR=0)");
        }
        let png = self.device.screenshot()?;
        if device::ocr::is_blank(&png) {
            bail!("nothing is drawn on the screen");
        }
        let scale = self.device.screenshot_scale().max(0.01);
        let element = move |(text, r): (String, Rect)| Element {
            text,
            class: "RecognizedText".into(),
            bounds: r.scale(1.0 / scale),
            clickable: true,
            enabled: true,
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let all = |found: Vec<(String, Rect)>| found.into_iter().map(element).collect::<Vec<_>>();
            if let Ok(words) = device::ocr::read_words(&png) {
                // (Nobody is waiting any more when this fails.)
                if tx.send(Ok(all(words))).is_err() {
                    return;
                }
            }
            let _ = tx.send(device::ocr::read_text(&png).map(all));
        });
        Ok(rx)
    }

    /// Where each key of `keys` is on screen: single-character elements first, then text recognition, which
    /// also places the digits a phone-style keypad hides (see `ocr::keypad_digits`).
    fn keypad_keys(&mut self, keys: &str) -> Result<std::collections::HashMap<char, (i32, i32)>> {
        let mut map = std::collections::HashMap::new();
        let single = |s: &str| {
            let mut cs = s.trim().chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        for e in self.hierarchy()? {
            if let Some(c) = single(&e.text).or_else(|| single(&e.desc)).filter(|_| e.enabled) {
                map.entry(c).or_insert(e.bounds.center());
            }
        }
        if keys.chars().all(|c| map.contains_key(&c)) {
            return Ok(map);
        }
        let found: Vec<(String, Rect)> = self.recognized_elements()?.into_iter().map(|e| (e.text, e.bounds)).collect();
        for (c, p) in device::ocr::keypad_digits(&found) {
            map.entry(c).or_insert(p);
        }
        for (t, r) in &found {
            if let Some(c) = single(t) {
                map.entry(c).or_insert(r.center());
            }
        }
        Ok(map)
    }

    /// Find the element to touch, hiding the keyboard when that covers it: the tap would type a key instead.
    fn resolve_uncovered(&mut self, sel: &Selector, timeout_ms: u64) -> Result<(Option<Element>, (i32, i32))> {
        let (mut el, mut at) = self.resolve(sel, timeout_ms, true)?;
        if el.as_ref().is_none_or(|e| e.class == "Key") {
            return Ok((el, at));
        }
        if self.is_web() {
            return self.resolve_on_page(sel, timeout_ms, el, at);
        }
        let screen = self.screen_size()?;
        let els = self.hierarchy()?;
        if keyboard_top(&els).is_none() && el.as_ref().is_some_and(|e| ui::under_footer(e, &els, screen)) {
            self.log("       (it is covered at the bottom of the screen: scrolling it into reach)");
            self.drag_list(screen.1 * 30 / 100)?;
            self.settle(None)?;
            (el, at) = self.resolve(sel, timeout_ms, true)?;
        }
        let Some(top) = self.keyboard_over(at.1)? else { return Ok((el, at)) };
        self.hide_keyboard(top, sel)?;
        let (el, at) = self.resolve(sel, timeout_ms, true)?;
        if self.keyboard_over(at.1)?.is_some() {
            bail!("{} is still under the keyboard after hiding it", sel.describe());
        }
        Ok((el, at))
    }

    fn is_web(&self) -> bool {
        self.device.platform() == Platform::Web
    }

    /// On a web page the browser itself scrolls an element into view, and says what lies over it: a cookie banner, a
    /// dialog that is closing. That gets the time to go away.
    fn resolve_on_page(
        &mut self,
        sel: &Selector,
        timeout_ms: u64,
        mut el: Option<Element>,
        mut at: (i32, i32),
    ) -> Result<(Option<Element>, (i32, i32))> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut scrolls = 0;
        loop {
            let Some(e) = &el else { return Ok((el, at)) };
            let Some(r) = self.device.reveal(e)? else { return Ok((el, at)) };
            if r.over.is_empty() && (!r.moved || scrolls >= 5) {
                return Ok((el, at));
            }
            if !r.over.is_empty() && Instant::now() >= deadline {
                bail!("{} is covered by \"{}\": a tap would press that instead", sel.describe(), util::short(&r.over, 60));
            }
            if !r.over.is_empty() {
                std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
            }
            scrolls += 1;
            self.invalidate();
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            (el, at) = self.resolve(sel, left.max(1000), true)?;
        }
    }

    /// The top of the on-screen keyboard, when it covers the height `y`.
    fn keyboard_over(&mut self, y: i32) -> Result<Option<i32>> {
        let els = self.hierarchy()?;
        let mut top = keyboard_top(&els);
        // Where its keys are not among the elements (Android), ask the device, if there can be a keyboard there.
        if top.is_none() && y > self.screen_size()?.1 / 3 && els.iter().any(|e| e.focused) {
            top = self.device.keyboard_top();
        }
        Ok(top.filter(|top| y >= *top))
    }

    /// Hide the keyboard (its top at `top`) that covers `sel`, with the keyboard's Done (on its toolbar or its
    /// return key). Without one, say so rather than tap a key or submit the form with another return key.
    fn hide_keyboard(&mut self, top: i32, sel: &Selector) -> Result<()> {
        if self.device.platform() == Platform::Android {
            self.log("       (hiding the keyboard, which covers the element)");
            self.device.press(Key::Back)?;
            self.settle(None)?;
            return Ok(());
        }
        let els = self.hierarchy()?;
        let done = els.iter().find(|e| {
            let label = if e.text.trim().is_empty() { &e.desc } else { &e.text };
            label.trim().eq_ignore_ascii_case("done")
                && e.enabled
                && (e.class == "Key" || (e.bounds.y2 <= top + 4 && e.bounds.y1 >= top - 80))
        });
        // A plain "return" closes the keyboard of a one-line field. (In a text view it types a new line, and keys named
        // Go, Search or Send do something.)
        let one_line = !els.iter().any(|e| e.class == "TextView" && e.editable);
        let done = done.or_else(|| els.iter().find(|e| one_line && e.class == "Key" && e.label().trim().eq_ignore_ascii_case("return")));
        let Some(done) = done else {
            bail!(
                "{} is under the keyboard and the keyboard has no Done key: hide it first (a step tapping a blank area \
                 above it, or `enter` where return does not submit)",
                sel.describe()
            );
        };
        let (x, y) = done.bounds.center();
        self.log("       (hiding the keyboard, which covers the element)");
        self.device.tap(x, y)?;
        self.settle(None)?;
        Ok(())
    }

    /// After typing `text` into the field at `r`: the keyboard of another language turns typed digits and letters
    /// into its own script (१० for 10). Fail with the reason instead of going on with a wrong value.
    fn check_typed_script(&mut self, text: &str, r: Rect) -> Result<()> {
        if !text.chars().any(|c| c.is_ascii_alphanumeric()) || !text.is_ascii() {
            return Ok(());
        }
        self.invalidate();
        let (cx, cy) = r.center();
        let els = self.hierarchy()?;
        let field = els.iter().filter(|e| e.editable && !e.password).find(|e| {
            let b = e.bounds;
            b.x1 <= cx && cx <= b.x2 && b.y1 <= cy && cy <= b.y2
        });
        if let Some(f) = field {
            if let Some(other) = foreign_script(&f.text) {
                bail!(
                    "typed \"{}\" but the field shows \"{}\": the device keyboard is set to another language ({other}). \
                     Switch it to English (the globe key, or Settings > General > Keyboard) and run the step again",
                    util::short(text, 40),
                    util::short(&f.text, 40)
                );
            }
        }
        Ok(())
    }

    /// Tap the keypad's submit key: the labelled key right of "0" (DONE, CHECK, PAY…), read from accessibility
    /// or, on pads hidden from it, from a screenshot. An unlabelled key there is not guessed: it is often delete.
    fn submit_keypad(&mut self, pos: &std::collections::HashMap<char, (i32, i32)>) -> Result<()> {
        let zero = *pos.get(&'0').context("graphene could not find the keypad's 0 key, next to which its submit key is")?;
        let row = pos.get(&'8').map(|p| (zero.1 - p.1).abs()).filter(|g| *g > 0).unwrap_or(60);
        self.invalidate();
        let labels = |els: Vec<Element>| -> Vec<(String, Rect)> {
            els.into_iter().filter(|e| e.enabled).map(|e| (if e.text.trim().is_empty() { e.desc } else { e.text }, e.bounds)).collect()
        };
        let mut at = device::ocr::submit_key(&labels(self.hierarchy()?), zero, row);
        if at.is_none() {
            if let Ok(r) = self.recognized_elements() {
                at = device::ocr::submit_key(&labels(r), zero, row);
            }
        }
        let (x, y) = at.context(
            "no labelled key right of 0 on the keypad to submit with (an unlabelled one is not guessed: it is often delete). \
             Tap the submit key with a step of its own",
        )?;
        self.device.tap(x, y)
    }

    /// Scroll a vertical list by `by` (positive: further down), slowly enough that it does not glide on.
    fn drag_list(&mut self, by: i32) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let from = h / 2 + by / 2;
        self.invalidate();
        self.device.swipe((w / 2, from), (w / 2, from - by), 900)
    }

    /// Scroll the list by `by` (positive: to what is further down) and have it stop there. `false` when the device
    /// can't, and nothing happened.
    fn drag_exactly(&mut self, by: i32) -> Result<bool> {
        let (w, h) = self.screen_size()?;
        let by = by.clamp(-h * 66 / 100, h * 66 / 100);
        let from = h * 52 / 100 + by / 2;
        self.invalidate();
        self.device.drag((w / 2, from), (w / 2, from - by))
    }

    /// Scroll the list by about `by` (positive: to what is further down), as far as one flick goes. A list glides on
    /// after a flick for about half a second's worth of its speed.
    fn glide(&mut self, by: i32) -> Result<()> {
        const MS: i32 = 300;
        let (w, h) = self.screen_size()?;
        let finger = (by.abs() * MS / (MS + GLIDE_MS)).clamp(h * 8 / 100, h * 6 / 10) * by.signum();
        self.invalidate();
        self.device.swipe((w / 2, h / 2 + finger / 2), (w / 2, h / 2 - finger / 2), MS as u64)
    }

    fn swipe_dir(&mut self, d: Dir) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let (from, to) = match d {
            Dir::Up => ((w / 2, h * 7 / 10), (w / 2, h * 3 / 10)),
            Dir::Down => ((w / 2, h * 3 / 10), (w / 2, h * 7 / 10)),
            Dir::Left => ((w * 8 / 10, h / 2), (w * 2 / 10, h / 2)),
            Dir::Right => ((w * 2 / 10, h / 2), (w * 8 / 10, h / 2)),
        };
        self.invalidate();
        self.device.swipe(from, to, 300)
    }

    /// Scroll a list that is only a part of the screen.
    fn swipe_in(&mut self, list: Rect, d: Dir) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let r = Rect { x1: list.x1.max(0), y1: list.y1.max(0), x2: list.x2.min(w), y2: list.y2.min(h) };
        let ((x, y), (dx, dy)) = (r.center(), (r.w() * 4 / 10, r.h() * 4 / 10));
        let (from, to) = match d {
            Dir::Up => ((x, y + dy), (x, y - dy)),
            Dir::Down => ((x, y - dy), (x, y + dy)),
            Dir::Left => ((x + dx, y), (x - dx, y)),
            Dir::Right => ((x - dx, y), (x + dx, y)),
        };
        self.invalidate();
        if self.device.drag(from, to)? { Ok(()) } else { self.device.swipe(from, to, 300) }
    }

    /// Wait for what a list loads when its end is reached: a moment, or for as long as something is on its way (up to
    /// `until`). `false` when the screen stayed as it was in `before`.
    fn more_comes(&mut self, before: &[Element], since: Instant, until: Instant) -> Result<bool> {
        let brief = Instant::now() + MORE;
        let before = ui::signature(before) + &texts(before);
        loop {
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms.min(150)));
            self.invalidate();
            let els = self.hierarchy()?;
            if ui::signature(&els) + &texts(&els) != before {
                self.settle(None)?;
                return Ok(true);
            }
            let coming = els.iter().any(Element::is_loading) || self.device.unanswered(since).iter().any(|c| !self.endless.contains(c));
            if Instant::now() >= until {
                // (A call that never ends, such as one that waits for news, is not waited for again.)
                self.endless.extend(self.device.unanswered(since));
                return Ok(false);
            }
            if util::stopping() || !coming && Instant::now() >= brief {
                return Ok(false);
            }
        }
    }

    /// Execute the action itself. Returns the rect acted on (for annotation).
    fn exec(&mut self, a: &Action) -> Result<Option<Rect>> {
        let el_timeout = self.patience.unwrap_or(0).max(self.cfg.timeouts.element_ms);
        match a {
            Action::Launch { clear_state } => {
                let app = self.app.clone();
                let t0 = Instant::now();
                self.device.launch(&app, *clear_state)?;
                // Wait for first meaningful, stable screen.
                let deadline = t0 + Duration::from_millis(self.cfg.timeouts.launch_ms);
                loop {
                    std::thread::sleep(Duration::from_millis(100));
                    let els = self.read_tree().unwrap_or_default();
                    self.note_seen(&els, Instant::now());
                    if els.iter().filter(|e| e.clickable || !e.text.is_empty()).count() >= 2 || Instant::now() > deadline {
                        break;
                    }
                }
                self.launched = Some(());
                let ms = t0.elapsed().as_millis() as u64;
                self.meta.metrics.launch_ms.push(ms);
                if let Ok(Some(mb)) = self.device.memory_mb(&app) {
                    self.meta.metrics.memory_mb.push(mb);
                }
                if ms > 5000 && self.away.is_none() {
                    let f = Finding::new(
                        format!("Slow app launch ({:.1}s to first screen)", ms as f64 / 1000.0),
                        Severity::Low,
                        Category::Performance,
                        Owner::Client,
                        format!(
                            "The app took {ms} ms from launch until interactive content appeared (target < 2-3 s). Profile startup work on the main thread, lazy-load SDKs and defer non-critical network calls."
                        ),
                    );
                    self.record_finding(f, None, None);
                }
                Ok(None)
            }
            Action::Stop => {
                let app = self.app.clone();
                self.device.stop(&app).map(|_| None)
            }
            Action::Install(p) => {
                let p = self.cfg.resolve(p).to_string_lossy().to_string();
                self.device.install(&p).map(|_| None)
            }
            Action::Tap(sel) => {
                let (el, (x, y)) = self.resolve_uncovered(sel, el_timeout)?;
                if let Some(e) = &el {
                    if !e.enabled {
                        bail!("{} is disabled", sel.describe());
                    }
                }
                self.before_tap = self.cache.as_ref().map(|(_, els)| ui::fingerprint(els));
                self.state_before = self.cache.as_ref().map(|(_, els)| ui::state(els));
                if el.as_ref().is_some_and(Element::is_ios_switch) {
                    // A switch can miss a touch that lasts no time at all.
                    self.device.long_press(x, y, 100)?;
                } else {
                    self.device.tap(x, y)?;
                }
                Ok(Some(el.map(|e| e.bounds).unwrap_or(Rect { x1: x - 20, y1: y - 20, x2: x + 20, y2: y + 20 })))
            }
            Action::LongPress(sel) => {
                let (el, (x, y)) = self.resolve_uncovered(sel, el_timeout)?;
                self.device.long_press(x, y, 1000)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::Hover(sel) => {
                let (el, (x, y)) = self.resolve_uncovered(sel, el_timeout)?;
                self.device.hover(x, y)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::Keypad { keys, submit } => {
                if keys.is_empty() {
                    bail!(
                        "no keys to enter: the variable is empty or not set for graphene. Set it in graphene's environment, or \
                         on macOS store it in the Keychain: `security add-generic-password -U -s {} -a <NAME> -w`",
                        crate::util::KEYCHAIN_SERVICE
                    );
                }
                if !self.secrets.contains(keys) {
                    self.secrets.push(keys.clone());
                }
                // A PIN pad often opens a moment after the tap before it (a sheet sliding up, a call to the
                // server): wait for its keys as for any element, instead of failing on the screen before it.
                let mut deadline = Instant::now() + Duration::from_millis(el_timeout);
                let mut before: Option<std::collections::HashMap<char, (i32, i32)>> = None;
                let pos = loop {
                    let looked = Instant::now();
                    let pos = self.keypad_keys(keys)?;
                    // What took long to read is an old picture: the pad may be gone, and the keys of a PIN would be tapped
                    // on whatever is there now. They count once they are seen again.
                    let old = looked.elapsed() >= OLD_PICTURE;
                    let all = |on: &std::collections::HashMap<char, (i32, i32)>| keys.chars().all(|c| on.contains_key(&c));
                    let seen = before.as_ref().is_some_and(all);
                    if all(&pos) && (!old || before.as_ref().is_some_and(|b| same_keys(b, &pos, keys))) {
                        break pos;
                    }
                    if old && (before.is_none() || all(&pos) && !seen) {
                        deadline = Instant::now() + Duration::from_millis(el_timeout);
                    } else if Instant::now() >= deadline {
                        if seen {
                            bail!("the keypad went away while graphene was reading it, so no key was tapped: did somebody use the device?");
                        }
                        break pos;
                    }
                    before = old.then_some(pos).or(before);
                    std::thread::sleep(Duration::from_millis(250));
                    self.invalidate();
                };
                let n = keys.chars().count();
                for (i, c) in keys.chars().enumerate() {
                    // Never name the key itself: it is usually part of a PIN.
                    let &(x, y) = pos.get(&c).with_context(|| {
                        format!("key {} of {n} is not on the screen (checked accessibility and text recognition)", i + 1)
                    })?;
                    self.device.tap(x, y)?;
                    std::thread::sleep(Duration::from_millis(120));
                }
                if *submit {
                    self.submit_keypad(&pos)?;
                }
                Ok(None)
            }
            Action::Input { target, text, clear, enter, secret, .. } => {
                if text.is_empty() && !*clear {
                    bail!(
                        "there is no text to type: the variable is empty or not set for graphene. Pass it with `-e NAME=…`, set it in \
                         graphene's environment, or on macOS store it in the Keychain: `security add-generic-password -U -s {} -a <NAME> -w`",
                        crate::util::KEYCHAIN_SERVICE
                    );
                }
                let mut secret = *secret;
                let mut rect = None;
                let target = match target {
                    Some(t) => Some(t.clone()),
                    None => self.field_to_type_into(text, secret)?,
                };
                if let Some(t) = &target {
                    let (el, (x, y)) = self.resolve_uncovered(t, el_timeout)?;
                    self.device.tap(x, y)?;
                    std::thread::sleep(Duration::from_millis(200));
                    if *clear {
                        let n = el.as_ref().map(|e| e.text.chars().count()).unwrap_or(0);
                        if n > 0 {
                            self.device.clear_text(n + 2)?;
                        }
                    }
                    secret |= el.as_ref().is_some_and(|e| e.password);
                    rect = el.map(|e| e.bounds);
                }
                if secret && !self.secrets.contains(text) {
                    self.secrets.push(text.clone());
                }
                // (The keys go to the page itself when the field is gone, or never took the focus: a space would scroll it.)
                if !text.is_empty() && self.last_target.as_ref().is_some_and(|(e, _)| e.editable) {
                    let until = Instant::now() + Duration::from_secs(1);
                    while !self.device.field_has_focus()? {
                        if Instant::now() >= until {
                            bail!("the field lost the focus, or the page took it away, before anything was typed into it");
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                if !text.is_empty() {
                    self.device.input_text(text)?;
                }
                if !secret {
                    if let Some(r) = rect {
                        self.check_typed_script(text, r)?;
                    }
                }
                if *enter {
                    self.device.press(Key::Enter)?;
                }
                Ok(rect)
            }
            Action::Swipe(d) => self.swipe_dir(*d).map(|_| None),
            Action::SwipePoints { from, to, ms } => {
                let s = self.screen_size()?;
                if let (Some(f), Some(t)) = (from.resolve_point(s), to.resolve_point(s)) {
                    return self.device.swipe(f, t, *ms).map(|_| None);
                }
                // (Scrolling to one may move the other.)
                self.resolve(to, el_timeout, false)?;
                let (el, f) = self.resolve_uncovered(from, el_timeout)?;
                let (_, t) = match to.resolve_point(s) {
                    Some(p) => (None, p),
                    None => {
                        let els = self.hierarchy()?;
                        let e = ui::find(&els, to, s)
                            .with_context(|| format!("{} is not in view together with {}", to.describe(), from.describe()))?;
                        (Some(e.clone()), to.touch_point(e))
                    }
                };
                self.device.swipe(f, t, *ms)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::ScrollTo { target, dir, max } => {
                let screen = self.screen_size()?;
                // A web page says where everything on it is. (What it only loads while it is scrolled, it does not.)
                if self.is_web() {
                    for _ in 0..5 {
                        let els = self.hierarchy()?;
                        let Some(e) = ui::find(&els, target, screen).or_else(|| ui::find_anywhere(&els, target)).cloned() else { break };
                        let Some(r) = self.device.reveal(&e)? else { break };
                        self.invalidate();
                        if !r.moved {
                            return Ok(Some(r.bounds));
                        }
                    }
                }
                let vertical = matches!(dir, Dir::Up | Dir::Down);
                let (top, bottom) = (screen.1 * 12 / 100, screen.1 * 9 / 10);
                let (mut unchanged, mut swipes, mut nudges) = (0, 0, 0);
                // A swipe can carry the list further than one screen, past the target: then look back, in short drags.
                let (mut overshot, mut back) = (false, false);
                // Is the list one that moves with the swipes made for a target whose place is known?
                let mut glides = true;
                // A screen on which nothing moves may have nothing on it yet: it gets the time other steps give it.
                let (began, mut moved) = (Instant::now(), false);
                let deadline = began + Duration::from_millis(el_timeout);
                // A list whose end was reached may be about to load more. And when the screen goes no further, there are
                // the lists inside it: those left to scroll, the largest one last, and the one being scrolled.
                let mut rested = false;
                let mut lists: Option<Vec<Element>> = None;
                let mut inside: Option<Rect> = None;
                while swipes <= *max {
                    let els = self.hierarchy()?;
                    if let Some(e) = ui::find(&els, target, screen) {
                        // Bring it fully on screen if it is cut off at the bottom, or under the header after a swipe.
                        let off = e.bounds.y2 > bottom || (swipes > 0 && e.bounds.y1 < top);
                        if !off || !vertical || nudges >= 3 {
                            return Ok(Some(e.bounds));
                        }
                        let (found, before, y) = (e.bounds, still_sig(&els), screen.1 / 2);
                        let by = (found.center().1 - y).clamp(-screen.1 * 35 / 100, screen.1 * 35 / 100);
                        if !self.drag_exactly(by)? {
                            self.drag_list(by)?;
                        }
                        nudges += 1;
                        if still_sig(&self.settle(None)?) == before {
                            return Ok(Some(found));
                        }
                        continue;
                    }
                    // (Before anything is scrolled: what the tap before was to open may not have come, and never will.)
                    if swipes == 0 && self.unanswered.as_ref().is_some_and(|u| !u.again) {
                        if !self.tap_once_more(&els)? {
                            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
                            self.invalidate();
                        }
                        continue;
                    }
                    // Its place further down or up is known: go there in one go.
                    if let Some(e) = ui::find_beyond(&els, target, screen).filter(|_| vertical && glides && inside.is_none()) {
                        let y = e.bounds.center().1;
                        let after = if self.drag_exactly(y - screen.1 / 2)? {
                            self.hierarchy()?
                        } else {
                            swipes += 1;
                            self.glide(y - screen.1 / 2)?;
                            self.settle(None)?
                        };
                        let now = ui::find(&after, target, screen).or_else(|| ui::find_beyond(&after, target, screen));
                        glides = now.is_some_and(|e| (e.bounds.center().1 - y).abs() > 20);
                        continue;
                    }
                    let before = in_sight(&els, screen);
                    let on = if matches!(dir, Dir::Up) { 1 } else { -1 };
                    if let Some(list) = inside {
                        self.swipe_in(list, *dir)?;
                    } else if back {
                        self.drag_list(-on * screen.1 * 3 / 10)?;
                    } else if !(vertical && self.drag_exactly(on * screen.1 * 6 / 10)?) {
                        self.swipe_dir(*dir)?;
                    }
                    let after = self.settle(Some(layout(&els)))?;
                    swipes += 1;
                    overshot |= !back && vertical && !rows_in_common(&els, &after, (top, bottom));
                    if in_sight(&after, screen) == before {
                        unchanged += 1;
                        if unchanged >= 2 && moved && !rested {
                            rested = true;
                            if self.more_comes(&after, began, Instant::now() + Duration::from_millis(el_timeout))? {
                                unchanged = 0;
                            }
                            continue;
                        }
                        if unchanged >= 2 {
                            if lists.is_none() && !back {
                                lists = Some(lists_in(&after, screen, vertical));
                            }
                            if let Some(list) = lists.as_mut().and_then(Vec::pop) {
                                // (On a web page, one that is further up or down than what is in view.)
                                let shown = if self.is_web() { self.device.reveal(&list)?.map(|r| r.bounds) } else { None };
                                self.invalidate();
                                inside = Some(shown.unwrap_or(list.bounds));
                                (unchanged, rested) = (0, false);
                                continue;
                            }
                            inside = None;
                            let (mut more, all) = (false, ui::signature(&after) + &texts(&after));
                            while !moved && !more && Instant::now() < deadline {
                                std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
                                self.invalidate();
                                let now = self.hierarchy()?;
                                more = ui::signature(&now) + &texts(&now) != all;
                            }
                            if more {
                                (unchanged, swipes) = (0, 0);
                                continue;
                            }
                            if back || !overshot {
                                break;
                            }
                            (back, unchanged, swipes) = (true, 0, 0);
                        }
                    } else {
                        (moved, unchanged, rested) = (true, 0, false);
                    }
                }
                let els = self.hierarchy()?;
                if let Some(e) = ui::find(&els, target, screen) {
                    return Ok(Some(e.bounds));
                }
                let there = self.on_screen(&els, screen);
                let limit = if swipes > *max { format!(" (It stopped after {max} swipes: `max` allows more.)") } else { String::new() };
                bail!("scrolled but {}{NEVER_APPEARED}{there}{}{limit}", target.describe(), self.after_unanswered())
            }
            Action::Press(Key::Reload) if !self.is_web() => self.swipe_dir(Dir::Down).map(|_| None),
            Action::Press(k) => self.device.press(*k).map(|_| None),
            Action::Wait(ms) => {
                let until = Instant::now() + Duration::from_millis(*ms);
                while !util::stopping() && Instant::now() < until {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(200)));
                }
                self.invalidate();
                Ok(None)
            }
            Action::WaitFor { target, timeout } | Action::AssertVisible { target, timeout } => {
                let patience = timeout.unwrap_or(el_timeout);
                let until = Instant::now() + Duration::from_millis(patience);
                let (mut el, _) = self.resolve(target, patience, false)?;
                // (What was there before the last action says nothing of what came of it, until the server has answered.)
                if self.was_shown(target) && self.wait_for_answers(until)? {
                    (el, _) = self.resolve(target, patience, false)?;
                }
                Ok(el.map(|e| e.bounds))
            }
            Action::AssertNotVisible { target, timeout } => {
                let screen = self.screen_size()?;
                let deadline = Instant::now() + Duration::from_millis(timeout.unwrap_or(el_timeout));
                let (mut waited, mut still) = (false, "still ");
                loop {
                    self.invalidate();
                    let els = self.hierarchy()?;
                    // (Further down a web page is still on it.)
                    let below = self.is_web().then(|| ui::find_anywhere(&els, target)).flatten();
                    match ui::find(&els, target, screen).or(below.filter(|e| e.bounds.x2 > device::web::COVERED)) {
                        // (A screen of which nothing can be read, as while the app is busy, does not show that it is gone.)
                        None if Instant::now() < deadline && ui::interesting(&els, screen).is_empty() => {}
                        // (An error the server is about to answer with is not on the screen yet.)
                        None if !waited => {
                            waited = true;
                            if !self.wait_for_answers(deadline)? {
                                return Ok(None);
                            }
                            still = "";
                        }
                        None => return Ok(None),
                        Some(e) if Instant::now() >= deadline => {
                            let r = e.bounds;
                            // What else the screen says (an error's reason, usually right below it).
                            let visible: Vec<String> = ui::interesting(&els, screen)
                                .iter()
                                .filter(|e| !e.text.trim().is_empty())
                                .take(20)
                                .map(|e| format!("\"{}\"", util::short(&e.text, 60)))
                                .collect();
                            bail!(
                                "{} is {still}visible (at [{},{}][{},{}]). Visible: {}",
                                target.describe(),
                                r.x1,
                                r.y1,
                                r.x2,
                                r.y2,
                                visible.join(", ")
                            )
                        }
                        Some(_) => std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms)),
                    }
                }
            }
            Action::Screenshot(_) | Action::CheckUi | Action::Note(_) => Ok(None),
            Action::MultiTap { target, times, delay } => {
                let (el, (x, y)) = self.resolve_uncovered(target, el_timeout)?;
                for i in 0..*times {
                    if i > 0 {
                        std::thread::sleep(Duration::from_millis(*delay));
                    }
                    self.device.tap(x, y)?;
                }
                Ok(el.map(|e| e.bounds))
            }
            Action::SwipeFrom { from, dir, ms } => {
                let (el, (x, y)) = self.resolve_uncovered(from, el_timeout)?;
                let (w, h) = self.screen_size()?;
                let to = match dir {
                    Dir::Left => (w / 10, y),
                    Dir::Right => (w * 9 / 10, y),
                    Dir::Up => (x, h / 10),
                    Dir::Down => (x, h * 9 / 10),
                };
                self.device.swipe((x, y), to, *ms)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::EraseText(n) => {
                // No more key presses than the longest field on the screen needs.
                let longest = self.hierarchy()?.iter().filter(|e| e.editable).map(|e| e.text.chars().count()).max();
                self.device.clear_text(longest.map_or(*n, |l| (*n).min(l + 2)))?;
                Ok(None)
            }
            Action::HideKeyboard => {
                let els = self.hierarchy()?;
                let Some(top) = keyboard_top(&els).or_else(|| self.device.keyboard_top()) else { return Ok(None) };
                if self.hide_keyboard(top, &Selector::any("the rest of the screen")).is_err() {
                    // Without a key for it: many lists put the keyboard away when they are dragged.
                    let (w, h) = self.screen_size()?;
                    self.invalidate();
                    self.device.swipe((w / 2, h / 2), (w / 2, h / 2 - h * 3 / 100), 100)?;
                    let after = self.settle(None)?;
                    if keyboard_top(&after).is_some() {
                        bail!("the keyboard has no Done key and stays open: hide it with a step that taps a blank area above it");
                    }
                }
                Ok(None)
            }
            Action::WaitStill(ms) => {
                let deadline = Instant::now() + Duration::from_millis(*ms);
                let still = Duration::from_millis(self.cfg.timeouts.stable_ms);
                while Instant::now() < deadline {
                    self.invalidate();
                    self.hierarchy()?;
                    if self.seen.is_some_and(|(_, since)| since.elapsed() >= still) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
                }
                Ok(None)
            }
            Action::ClearState => {
                let app = self.app.clone();
                self.permissions.clear();
                self.device.clear_data(&app).map(|_| None)
            }
            Action::ClearKeychain => self.device.clear_keychain().map(|_| None),
            Action::Permissions(list) => {
                let app = self.app.clone();
                for (name, to) in list {
                    let done = self.device.set_permission(&app, name, to);
                    // (Allowing everything is what Maestro does unasked: no reason to fail where it can't be done.)
                    match done {
                        Err(e) if name == "all" && to == "allow" => {
                            self.meta.notes.push(format!("Could not allow the app's permissions beforehand: {e:#}"));
                        }
                        r => r?,
                    }
                    if name == "all" {
                        self.permissions.clear();
                    }
                    self.permissions.insert(name.clone(), to.clone());
                }
                Ok(None)
            }
            Action::Location(lat, lon) => self.device.set_location(lat, lon).map(|_| None),
            Action::AddMedia(files) => files.iter().try_for_each(|f| self.device.add_media(f)).map(|_| None),
            Action::CopyText(target) => {
                let (el, _) = self.resolve(target, el_timeout, false)?;
                let el = el.context("a point has no text to copy")?;
                let text = if el.text.is_empty() { el.label() } else { el.text.clone() };
                self.live.values.insert("maestro.copiedText".into(), text);
                Ok(Some(el.bounds))
            }
            Action::Script(x) => {
                self.run_script(x)?;
                Ok(None)
            }
            Action::Check(x) => {
                let v = self.run_script(x)?;
                if !v.truthy {
                    bail!("`{}` is not true (it is {})", x.code, if v.text.is_empty() { "empty".into() } else { v.text });
                }
                Ok(None)
            }
            Action::Invalid(_, why) => bail!("{why}"),
            Action::Arguments(a) => {
                self.device.next_launch(a);
                Ok(None)
            }
            Action::ScreenshotOf(name, target) => {
                let (el, _) = self.resolve(target, el_timeout, false)?;
                let el = el.context("a point is not a part of the screen")?;
                let png = self.part_of_screen(Some(el.bounds))?;
                self.own_picture(&format!("{:03}-{}", self.steps.len() + 1, util::slug(name)), png);
                Ok(None)
            }
            Action::SameScreenshot { path, crop, least } => self.same_screenshot(path, crop.as_ref(), *least, el_timeout).map(|_| None),
            Action::MatchDesign(d) => self.match_design(d).map(|_| None),
            Action::Record(Some(name)) => self.start_recording(name).map(|_| None),
            Action::Record(None) => self.stop_recording().map(|_| None),
            Action::ToggleNetwork => {
                let off = matches!(self.net_condition, Some(network::Condition::Offline));
                self.set_network(if off { network::Condition::Normal } else { network::Condition::Offline }).map(|_| None)
            }
            Action::Travel { points, speed } => {
                for w in points.windows(2) {
                    let far = metres(w[0], w[1]);
                    let t0 = Instant::now();
                    loop {
                        let done = (t0.elapsed().as_secs_f64() * speed / far.max(0.1)).min(1.0);
                        let at = |a: f64, b: f64| format!("{:.6}", a + (b - a) * done);
                        self.device.set_location(&at(w[0].0, w[1].0), &at(w[0].1, w[1].1))?;
                        if done >= 1.0 {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                Ok(None)
            }
            Action::Block(_) | Action::Late(_) | Action::InApp(..) => bail!("this step is run by its flow"),
            Action::Network(c) => self.set_network(c.clone()).map(|_| None),
            Action::Device(changes) => {
                for (s, v) in changes {
                    self.change_setting(*s, v)?;
                }
                // Let the app redraw with the new setting.
                std::thread::sleep(Duration::from_millis(800));
                Ok(None)
            }
            Action::OpenLink(u) => self.device.open_link(u).map(|_| None),
            Action::ExpectApi { url_contains, method, status, timeout } => {
                let deadline = Instant::now() + Duration::from_millis(timeout.unwrap_or(el_timeout));
                loop {
                    self.poll_network(None);
                    let all = self.net.all();
                    let hit = all.iter().rev().find(|e| {
                        e.url.contains(url_contains.as_str()) && method.as_ref().is_none_or(|m| e.method.eq_ignore_ascii_case(m))
                    });
                    if let Some(e) = hit {
                        if let Some(s) = status {
                            if e.status != *s {
                                bail!(
                                    "{} {} returned {} (expected {s})",
                                    e.method,
                                    network::redact::clean_url(e, &self.cfg.network),
                                    e.status
                                );
                            }
                        }
                        return Ok(None);
                    }
                    if Instant::now() >= deadline {
                        if self.net.mode == "off" {
                            bail!("no API capture active (network.capture is off), cannot verify {url_contains}");
                        }
                        bail!("no request matching `{url_contains}` was captured");
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
        }
    }

    /// Run one action with full evidence, checks and triage.
    pub fn perform(&mut self, action: &Action) -> StepOutcome {
        self.perform_labeled(action, None)
    }

    fn stopped_at(&self, action: String) -> StepOutcome {
        let error = Some(util::STOPPED.to_string());
        StepOutcome { index: self.steps.len(), ok: false, action, error, screenshot: None, new_findings: vec![] }
    }

    /// Does this step type a password that is not marked as one? By what the screen says of the field, or else by the
    /// field's name.
    pub fn types_password(&mut self, action: &Action) -> bool {
        self.field_is_password(action).unwrap_or_else(|| action.target().is_some_and(Selector::names_password))
    }

    /// The same, or nothing when the field is not on the screen (yet) and so nobody can say.
    fn field_is_password(&mut self, action: &Action) -> Option<bool> {
        let Action::Input { target, text, secret: false, .. } = action else { return Some(false) };
        if text.is_empty() {
            return Some(false);
        }
        let screen = self.screen_size().unwrap_or((i32::MAX, i32::MAX));
        let els = self.hierarchy().unwrap_or_default();
        let Some(t) = target else {
            let fields: Vec<&Element> = ui::interesting(&els, screen).into_iter().filter(|e| e.editable && e.enabled).collect();
            return match (fields.iter().find(|e| e.focused), fields.as_slice()) {
                (Some(e), _) => Some(e.password),
                (None, []) => None,
                (None, all) => Some(all.len() == 1 && all[0].password),
            };
        };
        if let Some(n) = t.element {
            return self.listing.get(n).map(|e| e.password);
        }
        let found = ui::find_all(&els, t, screen);
        let field = found.iter().find(|e| e.editable).copied().or_else(|| ui::field_of(&els, found.first()?, screen));
        // (A code or a hint next to a password is not one. An app that draws its own fields does not say.)
        field.map(|e| e.password || t.names_password())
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
            );
            let (ids, state) = self.check_crashes(index, may_leave);
            new_findings.extend(ids);
            gone = state != AppState::Open;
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

    /// Take a screenshot now; returns its path relative to the run folder.
    pub fn capture(&mut self, name: &str, mark: Option<Rect>) -> Option<String> {
        let png = match self.device.screenshot() {
            Ok(p) => p,
            Err(e) => {
                self.log(&format!("       (screenshot failed: {e})"));
                return None;
            }
        };
        self.remember_shot(&png);
        let scale = self.device.screenshot_scale();
        let mark = if self.cfg.evidence.annotate { mark.map(|r| r.scale(scale)) } else { None };
        let rel = format!("screenshots/{name}.jpg");
        self.evidence.save(png, self.dir.join(&rel), mark);
        Some(rel)
    }

    /// The current screen as PNG. Reuses the step's screenshot when nothing has changed the screen since.
    pub fn screenshot_png(&mut self) -> Result<Vec<u8>> {
        if let (Some((t, shown, png)), Some((_, els))) = (&self.shot, &self.cache) {
            if t.elapsed() < Duration::from_millis(2000) && *shown == layout(els) {
                return Ok(png.clone());
            }
        }
        let png = self.device.screenshot()?;
        self.remember_shot(&png);
        Ok(png)
    }

    /// Keep a screenshot for reuse, with the layout read just before it (when there is one).
    fn remember_shot(&mut self, png: &[u8]) {
        self.shot = self.cache.as_ref().map(|(_, els)| (Instant::now(), layout(els), png.to_vec()));
    }

    fn repro(&self, upto: usize) -> Vec<String> {
        let from = self.flow_step_start.max(upto.saturating_sub(60));
        self.steps
            .iter()
            .filter(|s| s.index > from && s.index <= upto && s.status != StepStatus::Skipped)
            .map(|s| s.action.clone())
            .collect()
    }

    /// Evidence that a flow passed: a screenshot of the screen it ended on, on its last step (unless that step has
    /// one, or `evidence.pass_screenshot` / `evidence.screenshots: off` say not to).
    pub fn flow_evidence(&mut self) {
        self.check_quiet_tap(true);
        self.await_loading();
        if !self.cfg.evidence.pass_screenshot || self.cfg.evidence.screenshots == crate::config::ScreenshotMode::Off {
            return;
        }
        let Some(last) = self.steps.last() else { return };
        if last.screenshot.is_some() || last.status != StepStatus::Passed {
            return;
        }
        let i = last.index;
        if let (Some(shot), Some(rec)) = (self.capture(&format!("{i:03}-passed"), None), self.steps.get_mut(i - 1)) {
            rec.screenshot = Some(shot);
        }
    }

    fn step_screenshot(&mut self, step: Option<usize>) -> Option<String> {
        if let Some(i) = step {
            if let Some(s) = self.steps.get(i - 1).and_then(|s| s.screenshot.clone()) {
                return Some(s);
            }
            let mark = self.step_mark.filter(|(n, _)| *n == i).map(|(_, r)| r);
            let shot = self.capture(&format!("{i:03}-evidence"), mark);
            if let (Some(s), Some(rec)) = (shot.clone(), self.steps.get_mut(i - 1)) {
                rec.screenshot = Some(s);
            }
            return shot;
        }
        None
    }

    /// Add a finding with context, evidence, backend logs or a fix prompt.
    pub fn record_finding(&mut self, mut f: Finding, step: Option<usize>, ex: Option<&Exchange>) -> Option<String> {
        let step = step.or(if self.steps.is_empty() { None } else { Some(self.steps.len()) });
        let at = step.and_then(|i| self.steps.get(i - 1));
        f.feature = f.feature.or_else(|| at.and_then(|s| s.feature.clone())).or_else(|| self.feature.clone());
        f.flow = f.flow.or_else(|| self.flow.clone());
        f.step = f.step.or(step);
        if f.screen.is_none() {
            f.screen = step.and_then(|i| self.steps.get(i - 1)).and_then(|s| s.screen.clone());
        }
        if f.repro.is_empty() {
            if let Some(i) = step {
                f.repro = self.repro(i);
            }
        }
        if util::stopping() {
            return None;
        }
        let id = self.findings.add(f)?;
        if let Some(shot) = self.step_screenshot(step) {
            if let Some(f) = self.findings.get_mut(&id) {
                if !f.evidence.contains(&shot) {
                    f.evidence.insert(0, shot);
                }
            }
        }
        if let Some(ex) = ex {
            if let Ok(b) = network::save_evidence(&self.dir, &id, ex, &self.cfg.network, self.cfg.report.pdf.max_log_chars) {
                if let Some(f) = self.findings.get_mut(&id) {
                    f.evidence.push(b.request_file.clone());
                    f.evidence.push(b.response_file.clone());
                    f.backend = Some(b);
                }
            }
        }
        self.attach_fix_prompt(&id);
        Some(id)
    }

    fn attach_fix_prompt(&mut self, id: &str) {
        let Some(f) = self.findings.items.iter().find(|f| f.id == id).cloned() else { return };
        if f.owner == Owner::Backend {
            return; // backend issues get logs, not client fix prompts
        }
        if f.description.contains(DESIGN_UNREAD) {
            return; // nothing in the app to fix
        }
        let near = [&f.feature, &f.flow, &f.screen].into_iter().flatten().cloned().collect();
        let mut needles = findings::Needles { near, ..Default::default() };
        if let Some(st) = &f.stack_trace {
            needles.names.extend(findings::stack_needles(st, &self.app));
        }
        if let Some(el) = &f.element {
            if let Some(idpart) = el.split(" id=").nth(1).and_then(|s| s.split_whitespace().next()) {
                needles.names.push(idpart.to_string());
            }
            if let Some(q) = el.split('"').nth(1) {
                if q.len() >= 4 && q.len() <= 40 {
                    needles.texts.push(q.to_string());
                }
            }
        }
        if let Some(b) = &f.backend {
            if let Some(seg) = b.url.split('?').next().and_then(|u| u.rsplit('/').find(|s| s.len() >= 4)) {
                needles.names.push(seg.to_string());
            }
        }
        let dirs: Vec<PathBuf> = self.cfg.source_dirs.iter().map(|d| self.cfg.resolve(d)).collect();
        let ctx = PromptContext {
            platform: &self.meta.platform,
            device: &format!("{} ({})", self.meta.device, self.meta.os_version),
            app_id: &self.app,
            source_hits: findings::locate_sources(&dirs, &needles),
        };
        let mut prompt = findings::fix_prompt(&f, &ctx);
        if f.owner == Owner::Unknown && !f.missing_element() {
            prompt.push_str("\nNote: ownership is unclear. First confirm the problem is in the client; if the server response is wrong, report it to the backend team instead.\n");
        }
        let file = self.cfg.report.markdown.then(|| {
            let rel = format!("fix-prompts/{id}.md");
            let _ = std::fs::create_dir_all(self.dir.join("fix-prompts"));
            let _ = std::fs::write(self.dir.join(&rel), &prompt);
            rel
        });
        if let Some(f) = self.findings.get_mut(id) {
            f.fix_prompt = Some(prompt);
            f.fix_prompt_file = file;
        }
    }

    fn poll_network(&mut self, step: Option<usize>) -> Vec<String> {
        let new = self.net.poll(self.device.as_mut());
        let mut ids = vec![];
        for ex in new {
            if let Some(v) = network::classify(&ex, &self.cfg.network) {
                let url = network::redact::clean_url(&ex, &self.cfg.network);
                let said = network::diagnose::diagnose(&ex).explain();
                // (A failure the test makes on purpose, by its address or by what the server said: said, not reported.)
                let meant = v.category == Category::Api
                    && self.expected_failures.iter().any(|w| [&ex.url, &v.title, &said].iter().any(|t| t.contains(w.as_str())));
                // (Exploring, graphene types what it makes up: a server that refuses it is right to.)
                let refused = (400..500).contains(&ex.status)
                    && self.made_up.iter().any(|t| ex.req_body.contains(t.as_str()) || ex.url.contains(t.as_str()));
                if refused && v.category == Category::Api {
                    self.log(&format!("       ✓ refused what graphene had typed: {}", v.title));
                    continue;
                }
                if meant {
                    self.log(&format!("       ✓ failed as expected: {}", v.title));
                    continue;
                }
                let mut f = Finding::new(
                    v.title.clone(),
                    v.severity,
                    v.category,
                    v.owner,
                    format!(
                        "{}\n\n{} {} → {} in {} ms.{}",
                        v.reason,
                        ex.method,
                        url,
                        if ex.status == 0 { "no response".to_string() } else { ex.status.to_string() },
                        ex.duration_ms,
                        match v.diagnosis.explain() {
                            why if why.is_empty() => String::new(),
                            why => format!("\n\nWhy it failed:\n{why}"),
                        }
                    ),
                );
                // Same endpoint + status counts once.
                f.key = format!("api|{}|{}|{}", ex.method, url.split('?').next().unwrap_or(""), ex.status);
                // An answer that came late belongs to the step, and the test case, that asked.
                let asked = self.step_at(ex.started_ms).filter(|i| ex.started_ms > 0 && step.is_none_or(|s| *i < s));
                if let Some(s) = asked.and_then(|i| self.steps.get(i - 1)) {
                    (f.flow, f.feature) = (s.flow.clone(), s.feature.clone());
                }
                let Some(id) = self.record_finding(f, asked.or(step), Some(&ex)) else { continue };
                match asked.and_then(|i| self.steps.get_mut(i - 1)) {
                    Some(s) => {
                        s.findings.push(id.clone());
                        let (n, title) = (s.index, self.findings.items.iter().find(|f| f.id == id).map(|f| f.title.clone()));
                        let id = if self.meta.part { String::new() } else { format!("{id} ") };
                        self.log(&format!("       ⚑ {id}(step {n}) {}", title.unwrap_or_default()));
                    }
                    None => ids.push(id),
                }
            }
        }
        ids
    }

    fn is_crash(&self, id: &str) -> bool {
        self.findings.items.iter().any(|f| f.id == id && f.category == Category::Crash)
    }

    /// Record the crash reports that have appeared. One can come long after the crash (iOS writes it up to a minute
    /// later): it goes to the step that was running when it happened, and completes the "App closed unexpectedly"
    /// recorded there. Returns the new findings, and whether one of them is about `step`.
    fn record_crashes(&mut self, step: usize) -> (Vec<String>, bool) {
        let app = self.app.clone();
        let (mut ids, mut now) = (vec![], false);
        for c in self.device.collect_crashes(&app).unwrap_or_default() {
            let at = c.at_ms.and_then(|t| self.step_at(t)).unwrap_or(step);
            now |= at == step && c.kind != "script";
            // (A web page goes on after an error in one of its scripts.)
            let script = c.kind == "script";
            let (cat, sev, title) = if script {
                (Category::Functional, Severity::High, format!("JavaScript error: {}", util::short(&c.summary, 90)))
            } else if c.kind == "anr" {
                (Category::Anr, Severity::High, format!("ANR: {}", util::short(&c.summary, 90)))
            } else {
                (Category::Crash, Severity::Critical, crash_title(&c.summary, &c.details, &app))
            };
            let mut f = Finding::new(
                title,
                sev,
                cat,
                Owner::Client,
                match c.kind.as_str() {
                    "anr" => format!("The app stopped responding during this step.\n\n{}", c.summary),
                    "script" => format!(
                        "A script on the page failed during this step and nothing caught the error. What it was about to do did not \
                         happen.\n\n{}",
                        c.summary
                    ),
                    _ => format!("The app crashed during this step.\n\n{}", c.summary),
                },
            );
            f.stack_trace = Some(c.details.clone());
            f.key = format!("crash|{}", c.summary);
            let closed = self.findings.items.iter_mut().filter(|_| !script).find(|x| x.step == Some(at) && x.title == CLOSED);
            if let Some(x) = closed {
                (x.title, x.description, x.stack_trace) = (f.title, f.description, f.stack_trace);
                let id = x.id.clone();
                self.attach_fix_prompt(&id);
                continue;
            }
            if let Some(s) = self.steps.get(at.saturating_sub(1)) {
                (f.flow, f.feature) = (s.flow.clone(), s.feature.clone());
            }
            if let Some(id) = self.record_finding(f, Some(at), None) {
                if at == step {
                    ids.push(id);
                } else if let Some(s) = self.steps.get_mut(at - 1) {
                    s.findings.push(id);
                }
            }
        }
        (ids, now)
    }

    /// The step that was running at a time.
    fn step_at(&self, ms: u64) -> Option<usize> {
        self.steps.iter().rev().find(|s| s.started_ms <= ms).map(|s| s.index)
    }

    /// Record something found about an API call after the test, with the step and test case that made the call.
    fn record_for_call(&mut self, mut f: Finding, ex: &Exchange) {
        let at = self.step_at(ex.started_ms);
        if let Some(s) = at.and_then(|i| self.steps.get(i - 1)) {
            (f.flow, f.feature) = (s.flow.clone(), s.feature.clone());
        }
        let Some(id) = self.record_finding(f, at, None) else { return };
        if let Some(s) = at.and_then(|i| self.steps.get_mut(i - 1)) {
            s.findings.push(id);
        }
    }

    /// At the end of a run in which the app closed: wait for iOS to write the crash report, which says why.
    fn await_crash_report(&mut self) {
        let closed = |s: &Self| s.findings.items.iter().filter(|f| f.title == CLOSED).filter_map(|f| f.step).max();
        if self.device.platform() != Platform::Ios {
            return;
        }
        let Some(at) = closed(self).and_then(|step| self.steps.get(step - 1)).map(|s| s.started_ms) else { return };
        let mut said = false;
        while closed(self).is_some() && util::now_ms() < at + CRASH_REPORT_MS {
            if !std::mem::replace(&mut said, true) {
                self.log("  waiting for the crash report (iOS writes it up to a minute after a crash)");
            }
            std::thread::sleep(Duration::from_millis(1000));
            let last = self.steps.len();
            self.record_crashes(last);
        }
    }

    fn check_crashes(&mut self, step: usize, may_leave: bool) -> (Vec<String>, AppState) {
        let app = self.app.clone();
        let (mut ids, crashed) = self.record_crashes(step);
        let running = self.device.is_running(&app).unwrap_or(true);
        if crashed {
            // The app may have been started again by the system (Android): the step still crashed it.
            return (ids, AppState::Dead);
        }
        if may_leave {
            let away = !running || self.device.in_foreground(&app).ok().flatten() == Some(false);
            return (ids, if away { AppState::Away } else { AppState::Open });
        }
        if !running {
            let mut f = Finding::new(
                CLOSED,
                Severity::Critical,
                Category::Crash,
                Owner::Client,
                "The app process is no longer running after this step and no crash report was captured (native crash, OOM kill, or an explicit exit/finish()).",
            );
            f.key = format!("gone|{}", self.steps.get(step - 1).map(|s| s.action.clone()).unwrap_or_default());
            if let Some(id) = self.record_finding(f, Some(step), None) {
                ids.push(id);
            }
            return (ids, AppState::Dead);
        } else if self.device.in_foreground(&app).ok().flatten() == Some(false) {
            let f = Finding::new(
                "App left the foreground",
                Severity::Medium,
                Category::Functional,
                Owner::Client,
                "After this step another app/activity is in the foreground (unexpected external intent, permission dialog, or browser hand-off).",
            );
            if let Some(id) = self.record_finding(f, Some(step), None) {
                ids.push(id);
            }
            return (ids, AppState::Away);
        }
        (ids, AppState::Open)
    }

    /// Does the page stay blank for 2 s, also in a screenshot (a map, game or web page may have no elements)?
    fn looks_blank(&mut self, screen: (i32, i32)) -> bool {
        let until = Instant::now() + Duration::from_millis(2000);
        loop {
            self.invalidate();
            match self.hierarchy() {
                Ok(els) if self.checker.blank(&els, screen) => {}
                _ => return false,
            }
            if Instant::now() >= until {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        self.screenshot_png().is_ok_and(|png| plain_picture(&png))
    }

    fn run_ui_checks(&mut self, els: &[Element], step: usize, force: bool) -> Vec<String> {
        let screen = match self.screen_size() {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let density = self.device.density();
        // (What is further down a web page, or under a dialog, is checked when it is in view.)
        let in_view: Vec<Element>;
        let els = if self.is_web() {
            in_view = els.iter().filter(|e| ui::in_view(e, screen)).cloned().collect();
            &in_view[..]
        } else {
            els
        };
        let mut issues = self.checker.analyze(els, screen, density, self.device.platform(), &self.app);
        // Two screens can be listed at once while one gives way to the other: report a layout problem only when it is
        // still there a moment later.
        let layout_issue = |i: &crate::checks::UiIssue| ["overlap", "offscreen"].iter().any(|k| i.key.contains(k));
        if issues.iter().any(|i| layout_issue(i) && !self.findings.seen(&i.key)) {
            std::thread::sleep(Duration::from_millis(400));
            if let Ok(mut now) = self.read_tree() {
                if self.is_web() {
                    now.retain(|e| ui::in_view(e, screen));
                }
                let still = self.checker.analyze(&now, screen, density, self.device.platform(), &self.app);
                issues.retain(|i| !layout_issue(i) || still.iter().any(|s| s.key == i.key));
            }
        }
        // Small touch targets not reported yet: one finding for the screen, listing them all.
        let (small, rest): (Vec<_>, Vec<_>) = issues.into_iter().partition(|i| i.key.starts_with("small-target|"));
        issues = rest;
        let small: Vec<_> = small.into_iter().filter(|i| !self.findings.seen(&i.key)).collect();
        if small.len() > 1 {
            let sizes = same_counted(small.iter().map(|i| i.title.trim_start_matches("Small touch target: ")));
            issues.push(crate::checks::UiIssue {
                // (Named, as one is: `Small touch targets: "Back" (16x32pt), "Add" (52x20pt)`.)
                title: match sizes.len() {
                    n if n <= 3 => format!("Small touch targets: {}", sizes.join(", ")),
                    n => format!("Small touch targets: {} and {} more", sizes[..3].join(", "), n - 3),
                },
                detail: format!("{}\n\n{}", sizes.join(", "), small[0].detail),
                key: small.iter().map(|i| i.key.as_str()).collect::<Vec<_>>().join("\n"),
                ..small[0].clone()
            });
        } else {
            issues.extend(small);
        }
        // Nothing on the page, going by its elements: give it time to load, then look at it.
        if issues.iter().any(|i| i.key == "blank") && !self.looks_blank(screen) {
            issues.retain(|i| i.key != "blank");
        }
        // An error message shown while a backend call failed is the backend's problem.
        let backend_now: Option<Finding> = self
            .findings
            .items
            .iter()
            .rev()
            .find(|f| f.category == Category::Api && f.owner == Owner::Backend && f.step.is_some_and(|s| s + 1 >= step))
            .cloned();
        let mut ids = vec![];
        for i in issues {
            // (The missing file is reported with its address already: this is what it looks like.)
            if let Some(file) = i.key.strip_prefix("broken-image|") {
                let of = |f: &&mut Finding| {
                    f.backend.as_ref().is_some_and(|b| b.status >= 400 && b.url.split(['?', '#']).next().unwrap_or("").ends_with(file))
                };
                if let Some(known) = self.findings.items.iter_mut().find(of) {
                    let seen = format!("On the page it is {}.", i.title.replacen("Image does not load: ", "the picture ", 1));
                    if !known.description.contains("On the page it is ") {
                        known.description.push_str(&format!("\n\n{seen}"));
                    }
                    continue;
                }
            }
            // (A `check_ui` step names what is wrong on its screen, but not what this test has just been told.)
            let again = |f: &Finding| {
                f.flow == self.flow && (f.key == i.key || f.key.strip_prefix(i.key.as_str()).is_some_and(|r| r.starts_with('|')))
            };
            if force && self.findings.items.iter().any(again) {
                continue;
            }
            let mut f = Finding::new(i.title, i.severity, i.category, Owner::Client, i.detail);
            if i.key.starts_with("error-text") || i.key == "blank" {
                if let Some(b) = &backend_now {
                    f.owner = Owner::Backend;
                    f.related.push(b.id.clone());
                    f.backend = b.backend.clone();
                    f.description
                        .push_str(&format!("\n\nThis coincides with backend failure {} ({}), which is the likely cause.", b.id, b.title));
                }
            }
            f.element = i.element.as_ref().map(|e| e.summary());
            f.key = i.key;
            if force {
                f.key.push_str(&format!("|{step}"));
            }
            if let Some(id) = self.record_finding(f, Some(step), None) {
                ids.push(id);
            }
        }
        ids
    }

    /// Where a step that names no field types, when no field has the focus: the only one on the screen. `None`: type
    /// where the focus is. Typing with the focus nowhere would type into nothing, and the steps after it would test a
    /// screen where nothing was typed.
    fn field_to_type_into(&mut self, text: &str, secret: bool) -> Result<Option<Selector>> {
        if self.at_field {
            return Ok(None);
        }
        let els = self.hierarchy()?;
        // (iOS says of no element that it has the focus: a keyboard on the screen says that one has.)
        if els.iter().any(|e| e.focused && e.editable) || keyboard_top(&els).is_some() {
            return Ok(None);
        }
        let screen = self.screen_size()?;
        let fields: Vec<&Element> = ui::interesting(&els, screen).into_iter().filter(|e| e.editable && e.enabled).collect();
        let what = if secret { "it".to_string() } else { format!("\"{}\"", util::short(text, 40)) };
        match fields.as_slice() {
            [one] => Ok(Some(record::stable_selector(one, &els, screen))),
            [] => bail!("there is no field on the screen to type {what} into ({NO_FIELD})"),
            many => {
                let names: Vec<String> = many.iter().map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect();
                bail!(
                    "{NO_FIELD} to type {what} into, and the screen has {}: {}. Name the field, e.g. enter {what} into {}",
                    many.len(),
                    names.join(", "),
                    names[0]
                )
            }
        }
    }

    fn functional_failure(&mut self, step: usize, desc: &str, err: &str) -> Vec<String> {
        if err.contains(DIFFERS_FROM_DESIGN) {
            return vec![]; // its design issue was made by the step
        }
        // Did a backend failure happen in this or the previous step?
        let window_start = self.steps.get(step.saturating_sub(2)).map(|s| s.started_ms).unwrap_or(0);
        let culprits: Vec<Finding> = self
            .findings
            .items
            .iter()
            .filter(|f| f.category == Category::Api && f.step.is_some_and(|s| s + 1 >= step))
            .filter(|f| self.steps.get(f.step.unwrap_or(1) - 1).is_some_and(|s| s.started_ms >= window_start))
            .cloned()
            .collect();
        let backend = culprits.iter().find(|f| f.owner == Owner::Backend);
        // An element the step names and the screen lacks is as often a mistake in the test (a typo, an old name) as
        // one in the app: graphene cannot tell which, and must not send a fix of the app's code after a typo.
        let missing = test_may_be_wrong(err);
        // Figma could not be read, or the step is on another screen: the test's setup, not the app.
        let unread = err.contains(DESIGN_UNREAD);
        let elsewhere = err.contains(NOT_THE_DESIGN);
        let untyped = err.contains(device::CANT_TYPE);
        let owner = if unread || elsewhere || untyped {
            Owner::Unknown
        } else if backend.is_some() {
            Owner::Backend
        } else if let Some(c) = culprits.first() {
            c.owner
        } else if missing {
            Owner::Unknown
        } else {
            Owner::Client
        };
        let mut description = format!("Step \"{desc}\" failed: {err}");
        if unread {
            description
                .push_str("\n\ngraphene could not read the design from Figma, so the screen was not compared: not a problem of the app.");
        } else if untyped {
            description.push_str("\n\nThis is a limit of graphene, not a problem of the app: the text was never typed.");
        } else if elsewhere {
            description.push_str(
                "\n\nEither the step is on another screen than the design (or links to another frame), or the app shows \
                 something else entirely: check the test first.",
            );
        } else if let Some(b) = backend {
            description.push_str(&format!("\n\nLikely caused by backend failure {} ({}).", b.id, b.title));
        } else if let Some(c) = culprits.first() {
            description.push_str(&format!("\n\nRelated API problem: {} ({}).", c.id, c.title));
        } else if err.contains(OTHER_VALUE) {
            description.push_str(
                "\n\nWhat the step names is on the screen with another value or state: the app shows a wrong one, unless what the \
                 test expects is out of date.",
            );
        } else if missing {
            description.push_str(if err.contains(DID_YOU_MEAN) {
                "\n\nThe screen shows something much like what the step names: either the test has its name wrong, or the app does. Check the test first."
            } else {
                "\n\nEither the test names this element wrongly, or the app does not show it: check the test first."
            });
        }
        let mut f = Finding::new(format!("Step failed: {desc}"), Severity::High, Category::Functional, owner, description);
        f.related = culprits.iter().map(|c| c.id.clone()).collect();
        if let Some(b) = backend {
            f.backend = b.backend.clone();
        }
        f.key = format!("step|{}|{}", self.flow.clone().unwrap_or_default(), desc);
        self.record_finding(f, Some(step), None).into_iter().collect()
    }

    /// Add an issue reported by an AI reviewer (MCP / agent).
    pub fn report_issue(&mut self, title: &str, description: &str, severity: &str, category: &str, owner: &str) -> Option<String> {
        let mut f = Finding::new(title, Severity::parse(severity), Category::parse(category), Owner::parse(owner), description);
        f.source = "agent".into();
        if f.owner == Owner::Backend && f.backend.is_none() {
            // Attach the most recent failed call as evidence, if any.
            let last_bad = self.net.all().into_iter().rev().find(|e| e.status == 0 || e.status >= 400);
            let id = self.record_finding(f, None, last_bad.as_ref());
            return id;
        }
        self.record_finding(f, None, None)
    }

    /// Numbered listing of the current screen; stores it for element selectors.
    /// Is `sel` on screen within `ms`? Records no step and no finding.
    /// Run JavaScript: its value. What it prints goes to the log.
    fn run_script(&mut self, x: &crate::flow::Script) -> Result<crate::expr::Val> {
        let done = x.run(&self.live)?;
        for line in &done.logs {
            self.log(&format!("       {line}"));
        }
        self.live.values.insert("maestro.copiedText".into(), done.copied);
        Ok(done.val)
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

    /// The screen, or a part of it (in element units), as PNG in full size.
    fn part_of_screen(&mut self, part: Option<Rect>) -> Result<Vec<u8>> {
        let png = self.device.screenshot()?;
        match part {
            Some(r) => {
                let scale = self.device.screenshot_scale();
                crate::evidence::crop(&png, r.scale(scale))
            }
            None => Ok(png),
        }
    }

    /// Keep a picture as the current step's screenshot.
    fn own_picture(&mut self, name: &str, png: Vec<u8>) {
        let rel = format!("screenshots/{name}.jpg");
        self.evidence.save(png, self.dir.join(&rel), None);
        self.own_shot = Some(rel);
    }

    fn same_screenshot(&mut self, path: &Path, crop: Option<&Selector>, least: f64, wait: u64) -> Result<()> {
        let mut path = self.cfg.resolve(&path.to_string_lossy());
        if path.extension().is_none() {
            path.set_extension("png");
        }
        let part = match crop {
            Some(c) => Some(self.resolve(c, wait, false)?.0.context("a point is not a part of the screen")?.bounds),
            None => None,
        };
        let renew = std::env::var_os(RENEW_SCREENSHOTS).is_some();
        if !renew && !path.is_file() {
            bail!("there is no picture to compare with at {}: `graphene run … --update-screenshots` takes it", path.display());
        }
        // The screen may still be changing into what it should look like.
        let deadline = Instant::now() + Duration::from_millis(3000);
        let before = if path.is_file() { Some(std::fs::read(&path)?) } else { None };
        loop {
            let now = self.part_of_screen(part)?;
            let seen = before.as_ref().map(|b| crate::evidence::alike(b, &now));
            match seen {
                Some(Ok((same, _))) if same >= least => return Ok(()),
                _ if renew => {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    std::fs::write(&path, now).with_context(|| path.display().to_string())?;
                    self.meta.notes.push(format!("Updated the picture {}", path.display()));
                    return Ok(());
                }
                _ if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(400)),
                Some(Ok((same, marked))) => {
                    self.own_picture(&format!("{:03}-differences", self.steps.len() + 1), marked);
                    bail!(
                        "only {same:.1}% looks like {} ({least}% is needed); what differs is red in the screenshot. If the new look is \
                         right: `graphene run … --update-screenshots`",
                        path.display()
                    );
                }
                Some(Err(e)) => return Err(e.context(path.display().to_string())),
                None => bail!("{} could not be read", path.display()),
            }
        }
    }

    /// `match_design`: compare the screen with its design (design.rs). What differs is one issue of this screen, or with
    /// `strict` a failed step.
    fn match_design(&mut self, d: &crate::design::Step) -> Result<()> {
        use crate::design::{self, Link};
        let sent = d.figma.is_empty();
        // The device's mode: for the dark frame, and to choose between a light and a dark one.
        let dark_mode = if self.variant.as_deref().is_some_and(|v| v.contains("dark")) {
            Some(true)
        } else {
            self.device.setting(crate::device::Setting::Appearance).ok().map(|a| a.trim().eq_ignore_ascii_case("dark"))
        };
        let dark = d.dark.is_some() && dark_mode == Some(true);
        let url = if dark { d.dark.clone().unwrap_or_default() } else { d.figma.clone() };
        let unread = |e: anyhow::Error| anyhow::anyhow!("{DESIGN_UNREAD}{e:#}");
        let vars = d.vars();
        let local = sent || design::is_file(&url);
        // (Each design: what Figma gave, its link, and what to call it.)
        let mut sources = vec![];
        let mut note = None;
        if sent {
            let dir = self.cfg.resolve(design::SENT);
            let files = design::sent(&dir);
            if files.is_empty() {
                return Err(unread(anyhow::anyhow!(
                    "no designs from Figma yet in {}: run `graphene figma`, then in Figma select the screens (or the \
                     section around them) and run the graphene plugin. Or give the step a link or a design file",
                    design::SENT
                )));
            }
            for f in files {
                let (answer, link) = design::from_file(&f, &d.ignore_layers).map_err(unread)?;
                sources.push((answer, link, f.file_name().unwrap_or_default().to_string_lossy().to_string()));
            }
        } else if local {
            let (answer, link) = design::from_file(&self.cfg.resolve(url.trim()), &d.ignore_layers).map_err(unread)?;
            sources.push((answer, link, url.trim().to_string()));
        } else {
            let link = Link::parse(&url).map_err(unread)?;
            let (answer, n) = design::load(&self.cfg.resolve(crate::config::WORKSPACE), &link, &vars).map_err(unread)?;
            note = n;
            sources.push((answer, link, String::new()));
        }
        let note_free = note.is_none();
        if dark {
            let which = if local { url.trim().to_string() } else { format!("frame {}", sources[0].1.node) };
            self.log(&format!("       (dark mode: compared with {which})"));
        }
        if let Some(n) = note {
            self.log(&format!("       ({n})"));
            self.meta.notes.push(n);
        }
        let mut frames = vec![];
        let mut whence = vec![];
        for (answer, link, label) in &sources {
            for f in design::frames(answer, &d.ignore_layers).map_err(unread)? {
                // (A frame of a section is fetched as a picture by its own id.)
                whence.push((Link { file: link.file.clone(), node: if local { link.node.clone() } else { f.id.clone() } }, label.clone()));
                frames.push(f);
            }
        }
        // (Of frames alike, the one of the test's feature, or else named like the test.)
        let about = self.feature.clone().or_else(|| self.flow.clone()).unwrap_or_default();
        let closest = |seen: &design::Seen| design::pick(&frames, seen, &d.ignore, d.tolerance, d.colours, dark_mode, &about);
        // (The screen may still be loading what the design shows: look again for a few seconds, while it changes, by its
        // texts alone. Then once with its colours.)
        let deadline = Instant::now() + Duration::from_millis(4000);
        let mut before = String::new();
        let (els, screen) = loop {
            self.invalidate();
            let els = self.hierarchy()?;
            let screen = self.screen_size()?;
            let seen = self.seen_for_design(&els, screen, None)?;
            let now = texts(&els);
            let settled = now == before;
            before = now;
            if closest(&seen).is_some_and(|(_, r)| r.fits(frames.len())) || Instant::now() >= deadline || settled {
                break (els, screen);
            }
            std::thread::sleep(Duration::from_millis(600));
        };
        let png = self.device.screenshot()?;
        let seen = self.seen_for_design(&els, screen, Some(&png))?;
        let (k, report) = closest(&seen).context("the design has no frames")?;
        let frame = &frames[k];
        let (link, label) = whence[k].clone();
        let name = frame.label();
        let url = if sent || (frames.len() > 1 && !local) {
            if local { format!("{label}, frame \"{}\"", frame.name) } else { format!("{url} → frame {}", frame.id) }
        } else {
            url
        };
        let step = self.steps.len() + 1;
        self.own_picture(&format!("{step:03}-screen"), png);
        // (Only with differences to show, and not while Figma can't be read.)
        let wanted = !report.diffs.is_empty() && note_free && report.fits(frames.len()) && !local;
        let workspace = self.cfg.resolve(crate::config::WORKSPACE);
        let picture = wanted.then(|| design::picture(&workspace, &link, &vars)).flatten().map(|p| {
            let rel = format!("screenshots/{step:03}-design.jpg");
            self.evidence.save(p, self.dir.join(&rel), None);
            rel
        });
        if !report.fits(frames.len()) {
            if frames.len() > 1 {
                bail!(
                    "{NOT_THE_DESIGN}: none of the {} frames is this screen (the closest, {name}, has {} of its {} \
                     texts on it, and {} of the screen's {}). Were this screen's frames sent from Figma? Texts that are \
                     sample data go in `ignore`",
                    frames.len(),
                    report.matched,
                    report.texts,
                    report.found,
                    report.shown
                );
            }
            bail!(
                "{NOT_THE_DESIGN} {name}: only {} of its {} texts are on it. Is the step on the right \
                 screen, and the link to the right frame? Texts that are sample data go in `ignore`",
                report.matched,
                report.texts
            );
        }
        // (Of several, which one: the frame's name alone is often "Frame 12".)
        let chosen = if frames.len() > 1 { format!(" (the closest of {} frames)", frames.len()) } else { String::new() };
        if report.diffs.is_empty() {
            self.log(&format!("       matches the design {name}{chosen}"));
            return Ok(());
        }
        let lines: Vec<String> = report.diffs.iter().map(ToString::to_string).collect();
        let places = if lines.len() == 1 { "1 place".to_string() } else { format!("{} places", lines.len()) };
        // (Listed with the findings at the end of the run, not here between the steps.)
        self.log(&format!("       ≠ differs in {places} from the design {name}{chosen}"));
        let mut description = format!("The screen differs in {places} from its design {name} ({url}):\n");
        for l in &lines {
            description.push_str(&format!("- {l}\n"));
        }
        if !dark && d.dark.is_some() {
            description.push_str("\n(Compared with the light frame: the device was not in dark mode.)\n");
        }
        let title = format!("Differs in {places} from the design {name}");
        // (With `strict` the step fails: this is its issue, and no other is made for it.)
        let severity = if d.strict { Severity::Medium } else { Severity::Low };
        let mut f = Finding::new(title, severity, Category::Design, Owner::Client, description);
        f.points = lines.clone();
        f.key = format!("design|{}|{}", self.flow.clone().unwrap_or_default(), if frame.id.is_empty() { &link.node } else { &frame.id });
        if let Some(p) = picture {
            f.evidence.push(p);
        }
        self.record_finding(f, Some(step), None);
        if d.strict {
            bail!("{DIFFERS_FROM_DESIGN}{places} from {name}, first {}", lines.first().cloned().unwrap_or_default());
        }
        Ok(())
    }

    /// The screen as `match_design` compares it: its elements in points, with colours from the browser or a screenshot.
    /// Without a screenshot, its texts and places alone.
    fn seen_for_design(&mut self, els: &[Element], screen: (i32, i32), png: Option<&[u8]>) -> Result<crate::design::Seen> {
        use crate::design::{self, Align, Item, Rect as R, Rgb, Seen};
        let density = self.device.density().max(0.01);
        let shown = ui::interesting(els, screen);
        let boxes: Vec<crate::device::Rect> = shown.iter().map(|e| e.bounds).collect();
        let styles = if png.is_some() { self.device.styles(&boxes).unwrap_or(None) } else { None };
        let img = png.and_then(|p| image::load_from_memory(p).ok()).map(|i| i.to_rgb8());
        // Screenshot pixels per element unit.
        let px = img.as_ref().map_or(1.0, |i| i.width() as f32 / screen.0.max(1) as f32);
        let part = |r: &crate::device::Rect, inset: f32| -> (u32, u32, u32, u32) {
            let x = ((r.x1 as f32 + inset) * px).max(0.0) as u32;
            let y = ((r.y1 as f32 + inset) * px).max(0.0) as u32;
            let w = (((r.x2 - r.x1) as f32 - 2.0 * inset) * px).max(1.0) as u32;
            let h = (((r.y2 - r.y1) as f32 - 2.0 * inset) * px).max(1.0) as u32;
            (x, y, w, h)
        };
        let mut items = vec![];
        for (k, e) in shown.iter().enumerate() {
            let b = &e.bounds;
            let rect = R {
                x: b.x1 as f32 / density,
                y: b.y1 as f32 / density,
                w: (b.x2 - b.x1) as f32 / density,
                h: (b.y2 - b.y1) as f32 / density,
            };
            let control = e.clickable || e.editable;
            // (What the screen shows: an element's id or kind is no text of it.)
            let label = if e.text.trim().is_empty() { e.desc.trim() } else { e.text.trim() };
            let mut it = Item {
                label: label.to_string(),
                rect,
                control,
                editable: e.editable,
                icon: e.class.contains("Image") || e.class.ends_with("Icon"),
                ..Default::default()
            };
            match styles.as_ref().and_then(|s| s.at.get(k).cloned().flatten()) {
                Some(st) => {
                    it.color = Rgb::css(&st.color);
                    it.fill = control.then(|| st.background.as_deref().and_then(Rgb::css)).flatten();
                    it.size = st.size;
                    it.weight = st.weight;
                    it.family = (!st.family.is_empty()).then(|| st.family.clone());
                    it.align = Align::from_css(&st.align);
                    if control {
                        it.radius = st.radius.map(|r| r / density);
                        it.border = st.border.as_deref().and_then(Rgb::css);
                    }
                }
                None => {
                    if let Some(img) = &img {
                        if control {
                            // (The control's own colour: above its text, inside its border, away from rounded ends and
                            // from an icon at either end.)
                            let (w, h) = (b.x2 - b.x1, b.y2 - b.y1);
                            let band = crate::device::Rect {
                                x1: b.x1 + w / 5,
                                y1: b.y1 + (h * 3 / 20).max(2),
                                x2: b.x2 - w / 5,
                                y2: b.y1 + (h * 3 / 10).max(3),
                            };
                            let (x, y, w, hh) = part(&band, 0.0);
                            it.fill = design::main_colour(img, x, y, w, hh);
                        } else {
                            let (x, y, w, h) = part(b, 0.0);
                            it.color = design::ink_colour(img, x, y, w, h);
                        }
                    }
                }
            }
            items.push(it);
        }
        let background = styles
            .as_ref()
            .and_then(|s| s.page.as_deref().and_then(Rgb::css))
            .or_else(|| img.as_ref().and_then(|i| design::main_colour(i, 0, i.height() / 10, i.width(), i.height() * 8 / 10)));
        Ok(Seen { width: screen.0 as f32 / density, height: screen.1 as f32 / density, background, items })
    }

    /// Film the screen into `videos/<name>.mp4` of this run.
    pub fn start_recording(&mut self, name: &str) -> Result<()> {
        if self.filming {
            bail!("the screen is being recorded already (stop that recording first)");
        }
        let name = name.trim().trim_end_matches(".mp4");
        let rel = Path::new(name);
        let inside = rel.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
        if name.is_empty() || name.ends_with('/') || !inside {
            bail!("invalid path `{name}`: a file name is needed, inside the run's folder");
        }
        let to = self.dir.join("videos").join(format!("{name}.mp4"));
        std::fs::create_dir_all(to.parent().unwrap_or(&self.dir))?;
        self.device.start_recording(&to)?;
        self.filming = true;
        Ok(())
    }

    pub fn stop_recording(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.filming) {
            return Ok(());
        }
        for f in self.device.stop_recording()? {
            self.log(&format!("       video: {}", f.display()));
            self.meta.notes.push(format!("Video: {}", f.strip_prefix(&self.dir).unwrap_or(&f).display()));
        }
        Ok(())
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

    pub fn holds(&mut self, c: &crate::flow::Cond) -> Result<bool> {
        use crate::flow::Cond;
        Ok(match c {
            Cond::Visible(s) => self.shows(s, true),
            Cond::NotVisible(s) => self.shows(s, false),
            Cond::Platform(p) => self.device.platform().to_string().eq_ignore_ascii_case(p),
            Cond::True(x) => self.run_script(x)?.truthy,
            Cond::Late(l) => {
                for c in l.conditions(&self.live)? {
                    if !self.holds(&c)? {
                        return Ok(false);
                    }
                }
                true
            }
        })
    }

    /// Does the screen show (or, with `want` false, not show) the element? For steps that depend on it: waits for a
    /// screen that is still changing or loading, not for one that has been still for a while.
    pub fn shows(&mut self, sel: &Selector, want: bool) -> bool {
        const MOST: Duration = Duration::from_millis(7000);
        const STILL: Duration = Duration::from_millis(1500);
        let t0 = Instant::now();
        let Ok(screen) = self.screen_size() else { return !want };
        loop {
            let Ok(els) = self.hierarchy() else { return !want };
            if ui::find(&els, sel, screen).is_some() == want {
                return true;
            }
            let still = self.seen.is_some_and(|(_, since)| since.elapsed() >= STILL);
            if t0.elapsed() >= MOST || still && !els.iter().any(Element::is_spinner) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
            self.invalidate();
        }
    }

    pub fn visible_within(&mut self, sel: &Selector, ms: u64) -> bool {
        let was = std::mem::replace(&mut self.healable, false);
        let found = self.resolve(sel, ms, false).is_ok_and(|(e, _)| e.is_some());
        self.healable = was;
        found
    }

    /// The current screen's name and its elements as a numbered listing.
    pub fn screen_listing(&mut self) -> (String, String) {
        let els = self.hierarchy().unwrap_or_default();
        let screen = self.screen_size().unwrap_or((1080, 2400));
        (ui::screen_name(&els), ui::listing(&ui::interesting(&els, screen)))
    }

    /// Where this run keeps saved app states (removed when the run finishes).
    pub fn states_dir(&self) -> PathBuf {
        self.dir.join(".states")
    }

    pub fn describe_screen(&mut self) -> Result<String> {
        self.cache = None;
        let els = self.hierarchy()?;
        let screen = self.screen_size()?;
        let list: Vec<Element> = ui::interesting(&els, screen).into_iter().cloned().collect();
        let refs: Vec<&Element> = list.iter().collect();
        let text =
            format!("Screen \"{}\" ({}x{}), {} elements:\n{}", ui::screen_name(&els), screen.0, screen.1, list.len(), ui::listing(&refs));
        self.listing = list;
        Ok(text)
    }

    /// Checks tied to one step: a slow screen, a PIN or password screen that screenshots and the app switcher can
    /// see (Android: no FLAG_SECURE).
    fn step_checks(&mut self, action: &Action, els: &[Element], step: usize, ms: u64) -> Vec<String> {
        let mut ids = vec![];
        let slow = self.cfg.checks.slow_screen_ms;
        if let (Action::WaitFor { target, .. } | Action::AssertVisible { target, .. }, true) = (action, slow > 0 && ms > slow) {
            let mut f = Finding::new(
                format!("Slow screen: {} took {:.1}s to appear", target.describe(), ms as f64 / 1000.0),
                Severity::Low,
                Category::Performance,
                Owner::Unknown,
                format!(
                    "{} appeared {ms} ms after the previous step (checks.slow_screen_ms: {slow}). Users see a blank or loading \
                     screen meanwhile. Check the API calls of this step and any work done on the main thread before the screen is shown.",
                    target.describe()
                ),
            );
            f.key = format!("slow-screen|{}", target.describe());
            ids.extend(self.record_finding(f, Some(step), None));
        }
        // A spinner that has been turning in the same place for longer than a screen may take.
        ids.extend(self.still_loading(els, step));
        let sensitive = matches!(action, Action::Keypad { .. } | Action::Input { secret: true, .. }) || els.iter().any(|e| e.password);
        if self.cfg.checks.security && sensitive && !self.secure_checked {
            self.secure_checked = true;
            let app = self.app.clone();
            if let Ok(Some(false)) = self.device.window_secure(&app) {
                let mut f = Finding::new(
                    "PIN or password screen is not protected from screenshots and the app switcher",
                    Severity::Medium,
                    Category::Security,
                    Owner::Client,
                    "This screen takes a PIN or password, but its window does not set FLAG_SECURE: other apps can record it, \
                     screenshots capture it and the recent-apps switcher shows its content. Set \
                     `window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)` for \
                     this screen (or the activity hosting it).",
                );
                f.key = "flag-secure".into();
                ids.extend(self.record_finding(f, Some(step), None));
            }
        }
        ids
    }

    /// A loading indicator on the last screen of a test gets the time a slow screen may take. One that is still turning
    /// then is reported (`true`): the test is over, and nobody else would see it.
    pub fn await_loading(&mut self) -> bool {
        let slow = self.cfg.checks.slow_screen_ms;
        let limit = Duration::from_millis(slow);
        let Some(last) = self.steps.last().map(|s| s.index) else { return false };
        if slow == 0 || self.stopped || self.away.is_some() {
            return false;
        }
        while !util::stopping() {
            self.invalidate();
            let Ok(els) = self.hierarchy() else { return false };
            let Some(since) = self.turning.iter().map(|(_, t)| *t).min() else { return false };
            if since.elapsed() >= limit {
                let ids = self.still_loading(&els, last);
                if let Some(s) = self.steps.get_mut(last - 1) {
                    s.findings.extend(ids);
                }
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        false
    }

    fn still_loading(&mut self, els: &[Element], step: usize) -> Option<String> {
        let slow = self.cfg.checks.slow_screen_ms;
        let stuck = self.turning.iter().map(|(_, t)| t.elapsed()).max().filter(|_| els.iter().any(|e| e.is_spinner()));
        if let Some(t) = stuck.filter(|t| slow > 0 && t.as_millis() as u64 >= slow) {
            let screen = ui::screen_name(els);
            let mut f = Finding::new(
                format!("Still loading after {:.0} s", t.as_secs_f64()),
                Severity::Medium,
                Category::Performance,
                Owner::Unknown,
                format!(
                    "The loading indicator on this screen had been turning for {:.1} s when graphene looked (checks.slow_screen_ms: {slow}). \
                     Check for a request that never finishes or whose failure is not handled, and give the user a way out (a timeout, a retry).",
                    t.as_secs_f64()
                ),
            );
            f.key = format!("still-loading|{screen}|{}", self.flow.clone().unwrap_or_default());
            return self.record_finding(f, Some(step), None);
        }
        None
    }

    /// A button that was tapped without any effect since: no element changed, no API call. The app gets 1.5 s to
    /// react; at the end of a flow (`wait`) graphene waits for that, before another action it does not.
    pub fn check_quiet_tap(&mut self, wait: bool) {
        const REACT: Duration = Duration::from_millis(1500);
        let Some(q) = self.quiet_tap.take() else { return };
        if q.at.elapsed() < REACT {
            if !wait {
                return;
            }
            std::thread::sleep(REACT - q.at.elapsed());
        }
        self.invalidate();
        let Ok(els) = self.hierarchy() else { return };
        self.poll_network(Some(q.step));
        if ui::fingerprint(&els) != q.screen || self.net.all().len() != q.calls {
            return;
        }
        // (An error the tap caused is the reason, and is reported.)
        let step = &self.steps[q.step - 1];
        if self
            .findings
            .items
            .iter()
            .any(|f| f.step == Some(step.index) && (f.category == Category::Crash || f.title.starts_with("JavaScript error")))
        {
            return;
        }
        let mut f = Finding::new(
            format!("Nothing happened after tapping \"{}\"", util::short(&q.label, 40)),
            Severity::Low,
            Category::Functional,
            Owner::Client,
            "The button was tapped, but no text or control on the screen changed and no API call was made. Either it does nothing, \
             or it gives no sign that it worked (a message, a changed label, a loading indicator). If only its look changed (a \
             colour, an icon), tell accessibility about that state too: selected, checked or a value.",
        );
        f.key = format!("quiet-tap|{}", q.label);
        if let Some(id) = self.record_finding(f, Some(q.step), None) {
            if let Some(s) = self.steps.get_mut(q.step - 1) {
                s.findings.push(id);
            }
        }
    }

    /// What comes next is not there, and nothing at all has come of the tap before it: no element changed, no API call was
    /// made. An app that is still busy (just after it opened) loses a tap now and then, so graphene taps once more, as a
    /// person would. Not what pays, sends or deletes, and nothing that may have sent a call graphene could not see.
    fn tap_once_more(&mut self, els: &[Element]) -> Result<bool> {
        let Some(u) = self.unanswered.as_ref().filter(|u| !u.again && u.when.elapsed() >= UNANSWERED) else { return Ok(false) };
        let (step, at, state, calls) = (u.step, u.at, u.state, u.calls);
        let sees_calls = self.net.proxy_port().is_some() && self.uncaptured.is_empty();
        let safe = (u.menu || sees_calls) && !crate::known::is_final(&u.label, &self.cfg.explore.avoid);
        let label = util::short(&u.label, 40);
        self.poll_network(Some(step));
        if ui::state(els) != state || self.net.all().len() != calls {
            self.unanswered = None;
            return Ok(false);
        }
        if let Some(u) = &mut self.unanswered {
            u.again = true;
        }
        if !safe {
            return Ok(false);
        }
        self.log(&format!("       (nothing came of the tap on \"{label}\": tapping it once more)"));
        self.device.tap(at.0, at.1)?;
        self.settle(None)?;
        Ok(true)
    }

    /// For the error of a step whose element is not there: the tap before it did nothing, which is what to look at first.
    fn after_unanswered(&self) -> String {
        let same = |u: &&Unanswered| self.cache.as_ref().is_some_and(|(_, els)| ui::state(els) == u.state);
        self.unanswered.as_ref().filter(same).map_or(String::new(), |u| {
            format!(
                ". Nothing on the screen changed after step {}, the tap on \"{}\": look at that step first",
                u.step,
                util::short(&u.label, 40)
            )
        })
    }

    /// Remember servers the app talks to directly, so that a run says which calls it could not see.
    fn note_uncaptured(&mut self) {
        if let Some(port) = self.net.proxy_port() {
            let app = self.app.clone();
            self.uncaptured.extend(self.device.uncaptured_peers(&app, port));
        }
    }

    /// Say at the end of the run which API traffic was not captured: without it, no API finding means nothing.
    fn report_uncaptured(&mut self) {
        self.note_uncaptured();
        let list =
            |own: bool| self.uncaptured.iter().filter(|(_, o)| **o == own).map(|(p, _)| p.as_str()).take(5).collect::<Vec<_>>().join(", ");
        let (own, others) = (list(true), list(false));
        let mut notes = vec![];
        if !own.is_empty() {
            notes.push(format!(
                "API calls to {own} were NOT captured or checked: that is this computer, and macOS does not send connections to its own \
                 addresses through a proxy. Give the app a hostname instead of the address (one that resolves to it, not localhost or *.local)."
            ));
        }
        if !others.is_empty() {
            notes.push(format!(
                "API calls to {others} were NOT captured or checked: the app connects there without using the system's proxy settings."
            ));
        }
        if notes.is_empty() && self.net.proxy_port().is_some() && self.net.all().is_empty() && self.steps.len() > 1 {
            notes.push("No API calls were captured in this run, so none were checked. If the app makes some, see docs/network.md.".into());
        }
        for n in notes {
            self.log(&format!("  note: {n}"));
            self.meta.notes.push(n);
        }
    }

    /// End-of-run checks: secrets in the app's logs and URLs, plain HTTP, memory growth.
    fn final_checks(&mut self) {
        let app = self.app.clone();
        if self.cfg.checks.security {
            let since = self.steps.first().map(|s| s.started_ms).unwrap_or_else(util::now_ms).saturating_sub(2000);
            let logs = self.device.app_logs(&app, since).unwrap_or_default();
            for leak in crate::security::scan_logs(&logs, &self.secrets) {
                let rel = format!("security/log-leak-{}.txt", util::slug(&leak.what));
                let _ = std::fs::create_dir_all(self.dir.join("security"));
                let _ = std::fs::write(
                    self.dir.join(&rel),
                    format!("{} line(s) of the app's log contain {} (masked here):\n\n{}\n", leak.count, leak.what, leak.lines.join("\n")),
                );
                let mut f = Finding::new(
                    format!("App writes {} to the device log", leak.what),
                    leak.severity,
                    Category::Security,
                    Owner::Client,
                    format!(
                        "{} line(s) the app logged during this test contain {}. Device logs can be read by anyone with the phone \
                         and a cable, by crash and log collectors, and on older Android versions by other apps. Remove the \
                         log call or log a masked value, and make sure debug logging is off in release builds.\n\nExample (masked):\n{}",
                        leak.count,
                        leak.what,
                        leak.lines.first().cloned().unwrap_or_default()
                    ),
                );
                f.key = format!("log-leak|{}", leak.what);
                f.evidence.push(rel);
                f.step = None;
                self.record_finding(f, None, None);
            }
            let exs: Vec<Exchange> = self.net.all();
            // Without the calls of other companies' SDKs and of the system (network.ignore_hosts).
            // (The key of a page for such a service is public: every visitor gets it.)
            let ours = |e: &&Exchange| network::is_relevant(e, &self.cfg.network) && !network::is_report_elsewhere(e, &self.cfg.network);
            let own: Vec<Exchange> = exs.iter().filter(ours).cloned().collect();
            let mut hosts: Vec<(&str, &Exchange)> = vec![];
            for e in crate::security::plain_http(&own) {
                if !hosts.iter().any(|(h, _)| *h == e.host()) {
                    hosts.push((e.host(), e));
                }
            }
            for (h, e) in hosts {
                let mut f = Finding::new(
                    format!("API calls over plain HTTP to {h}"),
                    Severity::High,
                    Category::Security,
                    Owner::Client,
                    format!(
                        "The app sent requests to http://{h} without TLS: anyone on the same network can read and change them. \
                         Use https:// (and remove cleartext exceptions from the network security config / App Transport Security)."
                    ),
                );
                f.key = format!("plain-http|{h}");
                self.record_for_call(f, e);
            }
            for e in crate::security::secrets_in_urls(&exs, &self.secrets).into_iter().take(3) {
                let url = crate::security::masked_url(&network::redact::clean_url(e, &self.cfg.network), &self.secrets);
                let mut f = Finding::new(
                    "A PIN or password typed in the test is sent in a URL",
                    Severity::High,
                    Category::Security,
                    Owner::Client,
                    format!(
                        "{} {url}\n\nValues in URLs end up in server, proxy and analytics logs and in browser history. Send them \
                         in the request body (over HTTPS) instead.",
                        e.method
                    ),
                );
                f.key = format!("secret-url|{}", compare::endpoint(&e.url));
                self.record_for_call(f, e);
            }
            let typed: Vec<String> =
                crate::security::secrets_in_urls(&exs, &self.secrets).iter().map(|e| compare::endpoint(&e.url)).collect();
            let mut named: Vec<String> = vec![];
            for (e, param) in crate::security::secret_params(&own) {
                let endpoint = compare::endpoint(&e.url);
                if typed.contains(&endpoint) || named.contains(&endpoint) || named.len() >= 3 {
                    continue;
                }
                let shown = network::redact::clean(e, &self.cfg.network);
                let mut f = Finding::new(
                    format!("Secret in a URL: \"{param}\" in {} {}", e.method, shown.path().split('?').next().unwrap_or_default()),
                    Severity::High,
                    Category::Security,
                    Owner::Client,
                    format!(
                        "The parameter `{param}` of {} {} carries a secret. Values in URLs end up in server, proxy and analytics logs. \
                         Send it in a header (for an access token: `Authorization`) or in the request body instead.",
                        e.method,
                        shown.url.split('?').next().unwrap_or_default()
                    ),
                );
                f.key = format!("secret-url|{endpoint}");
                self.record_for_call(f, e);
                named.push(endpoint);
            }
        }
        let growth = self.cfg.checks.memory_growth_mb;
        if let (Some(first), Some(last)) = (self.meta.metrics.memory_mb.first(), self.meta.metrics.memory_mb.last()) {
            if growth > 0.0 && last - first > growth {
                let mut f = Finding::new(
                    format!("Memory grew from {first:.0} MB to {last:.0} MB during the test"),
                    Severity::Medium,
                    Category::Performance,
                    Owner::Client,
                    format!(
                        "The app used {first:.0} MB after launch and {last:.0} MB at the end (checks.memory_growth_mb: {growth:.0}). \
                         Steady growth while moving between screens usually means a leak: screens, images or listeners kept \
                         after they are closed. Profile with Android Studio's Memory Profiler or Xcode's Memory Graph."
                    ),
                );
                f.key = "memory-growth".into();
                f.step = None;
                self.record_finding(f, None, None);
            }
        }
    }

    /// Put back device settings and the network as they were before the test.
    pub fn restore_device(&mut self) {
        for (s, v) in std::mem::take(&mut self.changed_settings).into_iter().rev() {
            if let Err(e) = self.device.set_setting(s, &v) {
                self.meta.notes.push(format!("Could not restore the {}: {e}", s.name()));
            }
        }
        if self.net_condition.take().is_some() {
            let _ = self.set_network(network::Condition::Normal);
        }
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

    /// Labels of the buttons and fields on screen, digits as `#`, for comparing screens between runs.
    fn controls(&mut self, els: &[Element]) -> Vec<String> {
        let Ok(screen) = self.screen_size() else { return vec![] };
        // (The keys of the keyboard are not the app's.)
        let keys = keyboard_top(els).unwrap_or(i32::MAX);
        let mut out: Vec<String> = ui::interesting(els, screen)
            .into_iter()
            .filter(|e| e.bounds.y1 < keys)
            .filter(|e| (e.clickable || e.editable) && !e.password)
            .map(control_label)
            .filter(|l| !l.is_empty())
            .collect();
        out.sort();
        out.dedup();
        out.truncate(60);
        out
    }

    /// Compare with the previous run of the same test, mark findings it did not have, write changes.json.
    fn compare_with_previous(&mut self) {
        let Ok(cur) = self.data() else { return };
        let Some((base_dir, base)) = compare::previous_run(&self.cfg.output_root(), &cur) else { return };
        let changes = compare::compare(&base, &base_dir, &cur, &compare::load_api(&base_dir), &compare::load_api(&self.dir));
        compare::mark_regressions(&mut self.findings.items, &self.steps, &changes);
        self.meta.compared_with = Some(base.meta.run_id.clone());
        let _ = compare::write(&self.dir, &changes, self.cfg.report.markdown);
        self.meta.notes.push(changes.headline());
    }

    /// A run that did not come to its end has not passed, whatever its steps so far: it was stopped, or graphene broke off.
    fn note_cut_off(&mut self) {
        let why = if util::stopping() {
            "the run was stopped before its end"
        } else if std::thread::panicking() {
            "graphene broke off because of a fault of its own, before the end of the run"
        } else {
            return;
        };
        let last = self.steps.last().map(|s| s.index).unwrap_or(0);
        let at = self.steps.last().and_then(|s| s.flow.clone()).unwrap_or_else(|| self.meta.name.clone());
        let done = last > 0 && self.meta.flow_runs.iter().any(|r| r.last_step == last);
        self.meta.errors.push(if done { why.to_string() } else { format!("{why}, while running \"{at}\"") });
        self.meta.unfinished = (!done).then_some(at).into_iter().collect();
    }

    pub fn finish(&mut self) -> Result<RunData> {
        if self.finished {
            return self.data();
        }
        self.note_cut_off();
        self.end_flow();
        if let Some(why) = self.unreachable.take() {
            self.meta.errors.push(why);
            // (Without the app no step was done.)
            if self.steps.iter().all(|s| s.status == StepStatus::Skipped || s.action == Action::Stop.describe()) {
                self.steps.clear();
            }
        }
        self.poll_network(None);
        self.await_crash_report();
        self.report_uncaptured();
        let app = self.app.clone();
        if let Ok(Some(mb)) = self.device.memory_mb(&app) {
            self.meta.metrics.memory_mb.push(mb);
        }
        self.restore_device();
        if self.meta.unfinished.is_empty() {
            self.final_checks();
        }
        let mut calls: Vec<Exchange> = self.net.all().into_iter().filter(|e| network::is_relevant(e, &self.cfg.network)).collect();
        if !self.cfg.network.redact_fields.is_empty() {
            for e in &mut calls {
                *e = network::redact::clean(e, &self.cfg.network);
            }
        }
        let api = compare::api_calls(&calls);
        if !api.is_empty() {
            let _ = std::fs::write(self.dir.join("api.json"), serde_json::to_vec_pretty(&api).unwrap_or_default());
        }
        self.net.stop(self.device.as_mut());
        self.evidence.flush();
        self.save_recording();
        let _ = std::fs::remove_dir_all(self.states_dir());
        self.finished = true;
        self.meta.finished_at = Some(util::now_rfc3339());
        self.meta.duration_ms = self.started.elapsed().as_millis() as u64;
        let failed_steps = self.steps.iter().any(|s| s.status == StepStatus::Failed);
        let serious = self.findings.items.iter().any(|f| f.severity <= Severity::High);
        // (The run fails for these, and so does the test they were found in: one verdict wherever the run is shown.)
        for r in self.meta.flow_runs.iter_mut().filter(|r| r.passed) {
            let on = |f: &&Finding| f.severity <= Severity::High && f.step.is_some_and(|s| (r.first_step..=r.last_step).contains(&s));
            r.serious = self.findings.items.iter().filter(on).count();
            r.passed = r.serious == 0;
        }
        self.meta.status = if !self.meta.errors.is_empty() {
            "error".into()
        } else if failed_steps || serious {
            "failed".into()
        } else if self.findings.items.iter().any(|f| f.severity <= Severity::Low) {
            "passed_with_issues".into()
        } else {
            "passed".into()
        };
        // One part of a split run is compared as part of the whole run (see matrix.rs), not on its own.
        if self.meta.errors.is_empty() && std::env::var_os(crate::queue::ENV).is_none() {
            self.compare_with_previous();
        }
        let data = self.data()?;
        std::fs::write(self.dir.join("run.json"), serde_json::to_vec_pretty(&data)?)?;
        let mut meta_json = serde_json::to_value(&self.meta)?;
        meta_json["feature"] = serde_json::Value::String(self.meta.feature.clone().unwrap_or_else(|| "-".into()));
        meta_json["device"] =
            serde_json::Value::String(format!("{} ({}, {})", self.meta.device, self.meta.os_version, self.meta.device_id));
        if !self.meta.part {
            crate::coverage::write(&self.cfg, &self.dir, &data);
        }
        if self.cfg.report.markdown {
            findings::write_files(&self.dir, &meta_json, &self.findings)?;
            let _ = crate::analysis::write(&self.dir, &data);
        }
        let _ = std::fs::write(self.dir.join("junit.xml"), crate::publish::junit(&data));
        // A device's part of a combined run is added to the workbook with the combined run.
        if !self.meta.part {
            if let Err(e) = crate::workbook::update(&self.cfg) {
                eprintln!("note: could not update the results workbook: {e:#}");
            }
        }
        // One result file per test case, for evaluating the run afterwards (after the workbook: it gives the ids).
        if let Err(e) = crate::flowreport::write(&self.cfg, &self.dir) {
            eprintln!("note: could not write the result files per test case: {e:#}");
        }
        Ok(data)
    }

    /// Note a test that could not be run.
    pub fn could_not_run(&mut self, file: &Path, error: &str) {
        let test = crate::flow::read_saved(file.to_path_buf());
        self.unreachable = None;
        self.meta.errors.push(format!("{}: {error}", file.display()));
        self.meta.not_started.push(NotStarted {
            name: if test.name.is_empty() { test.stem } else { test.name },
            file: std::fs::canonicalize(file).unwrap_or(file.to_path_buf()).display().to_string(),
            error: error.to_string(),
        });
    }

    pub fn data(&self) -> Result<RunData> {
        Ok(RunData { meta: self.meta.clone(), steps: self.steps.clone(), findings: self.findings.items.clone() })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

/// Set to renew the pictures screens are compared with, instead of comparing.
pub const RENEW_SCREENSHOTS: &str = "GRAPHENE_UPDATE_SCREENSHOTS";

/// The distance between two places on earth.
fn metres(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la, lb) = (a.0.to_radians(), b.0.to_radians());
    let (dla, dlo) = ((lb - la) / 2.0, (b.1 - a.1).to_radians() / 2.0);
    let h = dla.sin().powi(2) + la.cos() * lb.cos() * dlo.sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().min(1.0).asin()
}

/// "Crash: NullPointerException in HomeViewModel.onCrashClicked"
fn crash_title(summary: &str, details: &str, app: &str) -> String {
    let exc = summary.split(':').next().unwrap_or(summary).trim();
    let exc = exc.rsplit('.').next().unwrap_or(exc);
    let frame = details
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("at ") && l.contains(app))
        .and_then(|l| l.trim_start_matches("at ").split('(').next())
        .map(|f| {
            let parts: Vec<&str> = f.rsplitn(3, '.').collect();
            if parts.len() >= 2 { format!("{}.{}", parts[1], parts[0]) } else { f.to_string() }
        });
    match frame {
        Some(f) if !exc.is_empty() && exc.len() < 80 => format!("Crash: {exc} in {f}"),
        _ => format!("Crash: {}", util::short(summary, 90)),
    }
}

/// What a button or field is called, digits as `#`. (A field by its name, not by what was typed into it.)
fn control_label(e: &Element) -> String {
    let named = || [e.desc.trim(), e.short_id()].into_iter().find(|s| !s.is_empty()).map(str::to_string);
    let l = if e.editable || e.password { named().unwrap_or_else(|| e.short_class().to_string()) } else { e.label() };
    let l: String = l.split_whitespace().collect::<Vec<_>>().join(" ");
    let l: String = l.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
    crate::util::short(&l, 40)
}

/// Is this one of three or more controls side by side (tabs, segments, a keypad)? Tapping the selected one again
/// rightly does nothing.
fn in_a_row(e: &Element, els: &[Element]) -> bool {
    let same_row = |o: &&Element| o.clickable && (o.bounds.center().1 - e.bounds.center().1).abs() * 4 < e.bounds.h().max(1);
    let row: Vec<&Element> = els.iter().filter(same_row).collect();
    let on = |o: &Element| o.selected || o.checked == Some(true);
    // (Tabs differ in their names, and one of them is on: the button of a card, next to those of other cards, or a button
    // beside the tab that is on, has no such excuse.)
    let others = || row.iter().filter(|o| o.bounds != e.bounds);
    let name = |o: &Element| if o.text.trim().is_empty() { o.desc.trim().to_string() } else { o.text.trim().to_string() };
    let mine = name(e);
    let twin = !mine.is_empty() && others().any(|o| name(o) == mine && o.class == e.class);
    // (An icon without a name beside buttons that have one is no tab of theirs.)
    let alike = others().all(|o| name(o).is_empty() == mine.is_empty());
    // (Tabs and the keys of a keypad are as wide as each other; the buttons of a toolbar are as wide as their names.)
    let even = others().all(|o| (o.bounds.w() - e.bounds.w()).abs() * 8 <= e.bounds.w());
    row.len() >= 3 && !twin && alike && (on(e) || even && !others().any(|o| on(o)))
}

/// A flicked iOS list glides on as far as its speed takes it in this time (`UIScrollView.DecelerationRate.normal`).
const GLIDE_MS: i32 = 500;

/// Says in an error that a fixed position no longer holds what it did.
pub const MOVED: &str = "is no longer the same element";

/// Says in an error that what a step looks for never came on the screen.
pub const NOT_FOUND_WITHIN: &str = " not found within ";

/// Says in an error that a step typed without naming a field, and no field had the focus.
pub const NO_FIELD: &str = "no field has the focus";

/// How long an app gets to react to a tap before it counts as lost.
const UNANSWERED: Duration = Duration::from_millis(1500);

/// Says that a list was scrolled to its end without the element.
const NEVER_APPEARED: &str = " never appeared. ";

/// Is this a step's error that a mistake in the test explains as well as one in the app (an element it names that is
/// not on the screen, a field it does not name)?
pub fn test_may_be_wrong(err: &str) -> bool {
    !err.contains(OTHER_VALUE) && (err.contains(NOT_FOUND_WITHIN) || err.contains(NO_FIELD) || err.contains(NEVER_APPEARED))
}

/// Starts the error of a number that is not in the list of what is on the screen.
pub const NO_ELEMENT: &str = "there is no element #";

/// Before what the screen has where the step expects another value: "Total $24.00" for "Total $12.00".
pub const OTHER_VALUE: &str = "The screen shows another value: ";

/// Starts the error of a design that could not be read (from Figma or its cache).
pub const DESIGN_UNREAD: &str = "the design could not be read: ";

/// Starts the error of a `strict` design step whose screen differs: the step made the issue already.
pub const DIFFERS_FROM_DESIGN: &str = "the screen differs from its design: ";

/// Starts the error of a screen that is not the one a design shows.
pub const NOT_THE_DESIGN: &str = "the screen does not look like the design";

/// Says in a "not found" error which text on the screen the step may have meant.
pub const DID_YOU_MEAN: &str = "Did you mean ";

/// A picture that took this long to read may be of a screen that has gone.
const OLD_PICTURE: Duration = Duration::from_secs(2);

/// How long macOS may take to load its text recognition model.
const OCR_LOAD: Duration = Duration::from_secs(90);

/// How long an app may keep a read of its screen waiting before it counts as frozen (Android's limit for a tap).
const FROZEN: Duration = Duration::from_secs(5);

/// A tap on a button that has had no effect yet.
struct Unanswered {
    step: usize,
    label: String,
    at: (i32, i32),
    /// It opens a menu: tapped twice, nothing else can have come of it.
    menu: bool,
    state: u64,
    calls: usize,
    when: Instant,
    again: bool,
}

struct QuietTap {
    step: usize,
    label: String,
    /// The screen it was tapped on, as a fingerprint.
    screen: u64,
    /// How many API calls had been captured.
    calls: usize,
    at: Instant,
}

/// Is there nothing drawn between the title bar and the tab bar of this screenshot? Counts neighbouring points that
/// differ, so a colour or a gradient is plain, and a line of text is not.
fn plain_picture(png: &[u8]) -> bool {
    let Ok(img) = image::load_from_memory(png).map(|i| i.to_rgb8()) else { return false };
    let (w, h) = img.dimensions();
    let (mut points, mut edges) = (0u32, 0u32);
    for y in (h * 14 / 100..h * 92 / 100).step_by(4) {
        for x in (4..w).step_by(4) {
            let (a, b) = (img.get_pixel(x - 4, y), img.get_pixel(x, y));
            points += 1;
            edges += u32::from((0..3).any(|i| a[i].abs_diff(b[i]) > 24));
        }
    }
    points > 0 && edges * 2000 < points
}

/// Whether the app is still there after a step.
#[derive(PartialEq, Clone, Copy)]
enum AppState {
    Open,
    /// Another app or the home screen is in front, as a step may intend.
    Away,
    /// It crashed or closed.
    Dead,
}

/// The finding for an app that closed, until its crash report is found.
const CLOSED: &str = "App closed unexpectedly";

/// How long after a crash iOS may take to write its report.
const CRASH_REPORT_MS: u64 = 60_000;

/// How long an error message (checks.error_patterns) must stay on screen before a wait for an element gives up
/// early. Long enough for a toast that the app replaces with a retry, short next to a 15-45 s timeout.
const ERROR_SHOWN: Duration = Duration::from_millis(2000);

/// Everything that changes while a screen is still moving: which elements, their text and where they are.
/// A ticking timer or clock ("Offer ends in 28:24") must not keep the screen "unsettled": digits are left out, and
/// for text with digits only the position counts, since its width changes with every tick.
/// What an element is and where, as a number: digits that tick (a countdown on a button) left out.
fn place(e: &Element) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let label: String = e.label().chars().filter(|c| !c.is_ascii_digit()).collect();
    (&e.class, &e.id, label, e.bounds.x1, e.bounds.y1, e.bounds.x2, e.bounds.y2).hash(&mut h);
    h.finish()
}

/// Is some text between `area` (top, bottom) before a swipe still there after it, so that no row was skipped?
fn rows_in_common(before: &[Element], after: &[Element], area: (i32, i32)) -> bool {
    let rows = |els: &[Element]| -> std::collections::HashSet<String> {
        els.iter().filter(|e| e.bounds.y1 >= area.0 && e.bounds.y2 <= area.1).map(|e| e.label()).filter(|l| !l.is_empty()).collect()
    };
    !rows(before).is_disjoint(&rows(after))
}

/// The lists that are only a part of the screen and can be scrolled for themselves, the largest one last.
fn lists_in(els: &[Element], screen: (i32, i32), vertical: bool) -> Vec<Element> {
    // (Where a swipe over the screen begins and ends: a list that is there has been scrolled by it.)
    let (w, h) = screen;
    let ends = if vertical { [(w / 2, h * 22 / 100), (w / 2, h * 82 / 100)] } else { [(w * 2 / 10, h / 2), (w * 8 / 10, h / 2)] };
    let part = |b: &Rect| b.w() > 40 && b.h() > 40 && !ends.iter().all(|(x, y)| (b.x1..b.x2).contains(x) && (b.y1..b.y2).contains(y));
    let mut lists: Vec<Element> = els.iter().filter(|e| e.scrollable && part(&e.bounds)).cloned().collect();
    lists.sort_by_key(|e| e.bounds.area());
    lists.drain(..lists.len().saturating_sub(5));
    lists
}

/// What is in view, to tell whether a swipe moved it. (A web page lists what is further down as well.)
fn in_sight(els: &[Element], screen: (i32, i32)) -> String {
    let shown: Vec<Element> = els.iter().filter(|e| ui::in_view(e, screen)).cloned().collect();
    ui::signature(&shown) + &texts(&shown)
}

/// How long a list that was scrolled to its end gets to show more, when nothing says that more is coming.
const MORE: Duration = Duration::from_millis(1200);

/// How long a screen stays the same, at the least, before the app is asked whether it is done.
const BRIEFLY: Duration = Duration::from_millis(100);

/// How long a text that cannot be pressed, and only contains the name of what to press, is passed over.
const HEADING: Duration = Duration::from_secs(5);

/// The top of the on-screen keyboard, when one is shown.
fn keyboard_top(els: &[Element]) -> Option<i32> {
    let keys: Vec<&Element> = els.iter().filter(|e| e.class == "Key" && e.bounds.h() > 0).collect();
    (keys.len() >= 10).then(|| keys.iter().map(|e| e.bounds.y1).min().unwrap_or(0))
}

/// A script other than Latin in what a field shows, when ASCII was typed into it: its name.
fn foreign_script(shown: &str) -> Option<&'static str> {
    shown
        .chars()
        .find(|c| c.is_alphanumeric() && *c as u32 >= 0x0370)
        .map(|c| match c as u32 {
            0x0900..=0x097F => "Devanagari",
            0x0980..=0x09FF => "Bengali",
            0x0B80..=0x0BFF => "Tamil",
            0x0C00..=0x0C7F => "Telugu",
            0x0600..=0x06FF => "Arabic",
            0x0400..=0x04FF => "Cyrillic",
            0x3040..=0x30FF | 0x4E00..=0x9FFF => "Japanese or Chinese",
            0xAC00..=0xD7AF => "Korean",
            _ => "non-Latin",
        })
        .filter(|_| shown.chars().filter(|c| c.is_alphanumeric()).all(|c| c as u32 >= 0x0370))
}

/// What a screen looks like for telling whether it is still: its layout, as a number.
fn still_sig(els: &[Element]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    layout(els).hash(&mut h);
    h.finish()
}

fn layout(els: &[Element]) -> String {
    let mut out = ui::signature(els);
    for e in els {
        let r = e.bounds;
        let text: String = e.text.chars().filter(|c| !c.is_ascii_digit()).collect();
        if text.len() == e.text.len() {
            out.push_str(&format!("|{},{},{},{}:{text}", r.x1, r.y1, r.x2, r.y2));
        } else {
            out.push_str(&format!("|{},{}:{text}", r.x1, r.y1));
        }
    }
    out
}

/// Some element sticks out past the left or right edge of the screen: a push or swipe transition still in
/// progress (or a carousel, which only costs the longer wait).
fn off_side_edge(els: &[Element], width: i32) -> bool {
    width > 0
        && els.iter().any(|e| {
            let r = e.bounds;
            r.x2 > r.x1 && ((r.x1 < -2 && r.x2 > 0) || (r.x1 < width && r.x2 > width + 2))
        })
}

fn texts(els: &[Element]) -> String {
    els.iter().filter(|e| !e.text.is_empty()).map(|e| e.text.as_str()).collect::<Vec<_>>().join("\u{1}")
}

/// What a step is called: its label, or what it does. A text that must not be shown is in neither.
fn named(label: &Option<String>, shown: &Action, action: &Action) -> String {
    match (label, action) {
        (Some(l), Action::Input { text, .. }) if !text.is_empty() => shown.hides(text).map_or(l.clone(), |h| l.replace(text.as_str(), &h)),
        (Some(l), _) => l.clone(),
        (None, _) => shown.describe(),
    }
}

/// Is what was touched at `place` still there on the screen that followed?
fn still_there(els: &[Element], place: Rect, touched: Option<&Element>) -> bool {
    els.iter().any(|e| e.bounds == place && touched.is_none_or(|t| t.class == e.class && (e.editable || t.label() == e.label())))
}

/// Each once, in the order first seen, with how many there are when more than one: one button per row of a list
/// (`"Remove" (100x19pt) ×3`) is not three names.
fn same_counted<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen: Vec<(&str, usize)> = vec![];
    for it in items {
        match seen.iter_mut().find(|(s, _)| *s == it) {
            Some((_, n)) => *n += 1,
            None => seen.push((it, 1)),
        }
    }
    seen.into_iter().map(|(s, n)| if n > 1 { format!("{s} ×{n}") } else { s.to_string() }).collect()
}

/// Is each key of `keys` still where it was?
fn same_keys(before: &std::collections::HashMap<char, (i32, i32)>, now: &std::collections::HashMap<char, (i32, i32)>, keys: &str) -> bool {
    keys.chars().all(|c| matches!((before.get(&c), now.get(&c)), (Some(a), Some(b)) if (a.0 - b.0).abs() <= 8 && (a.1 - b.1).abs() <= 8))
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_read_slowly_count_when_they_are_still_there() {
        let at = |y: i32| std::collections::HashMap::from([('1', (60, y)), ('2', (180, y)), ('3', (300, y))]);
        assert!(super::same_keys(&at(500), &at(503), "121"));
        assert!(!super::same_keys(&at(500), &at(560), "121"), "the pad has moved");
        assert!(!super::same_keys(&at(500), &Default::default(), "121"), "it is gone");
    }

    #[test]
    fn the_same_small_target_in_every_row_is_named_once_with_a_count() {
        let names = ["\"Back\" (9x16pt)", "\"Pay\" (100x19pt)", "\"Pay\" (100x19pt)", "\"Pay\" (100x19pt)"];
        assert_eq!(super::same_counted(names.into_iter()), vec!["\"Back\" (9x16pt)", "\"Pay\" (100x19pt) ×3"]);
    }

    #[test]
    fn tells_text_typed_in_another_script() {
        assert_eq!(super::foreign_script("१०"), Some("Devanagari"));
        assert_eq!(super::foreign_script("10"), None);
        assert_eq!(super::foreign_script("Café 10"), None);
        // An app showing a mix (a label with a local name) is not the keyboard's doing.
        assert_eq!(super::foreign_script("₹ 10 राशि"), None);
    }

    #[test]
    fn the_box_is_left_out_on_the_screen_that_came_after() {
        use super::{Element, Rect, still_there};
        let el = |class: &str, text: &str, y: i32| Element {
            class: class.into(),
            text: text.into(),
            bounds: Rect { x1: 0, y1: y, x2: 100, y2: y + 40 },
            ..Default::default()
        };
        let tapped = el("Button", "Continue", 200);
        assert!(still_there(&[el("Button", "Help", 0), tapped.clone()], tapped.bounds, Some(&tapped)), "the same screen");
        assert!(!still_there(&[el("Button", "Pay", 200)], tapped.bounds, Some(&tapped)), "another button in its place");
        assert!(!still_there(&[el("Button", "Continue", 500)], tapped.bounds, Some(&tapped)), "it has moved");
        // A field has another text once it is typed in.
        let field = Element { editable: true, ..el("TextField", "", 200) };
        let typed = Element { editable: true, ..el("TextField", "hello", 200) };
        assert!(still_there(&[typed], field.bounds, Some(&field)));
    }

    #[test]
    fn a_plain_picture_has_nothing_drawn_on_it() {
        let png = |draw: &dyn Fn(u32, u32) -> u8| {
            let img = image::GrayImage::from_fn(200, 400, |x, y| image::Luma([draw(x, y)]));
            let mut out = std::io::Cursor::new(vec![]);
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        assert!(super::plain_picture(&png(&|_, _| 255)));
        assert!(super::plain_picture(&png(&|_, y| (y / 2) as u8)), "a gradient");
        assert!(super::plain_picture(&png(&|x, y| if y < 40 && x % 8 < 4 { 0 } else { 255 })), "only a title");
        assert!(!super::plain_picture(&png(&|x, y| if (200..216).contains(&y) && x % 8 < 4 { 0 } else { 255 })), "a line of text");
    }

    #[test]
    fn a_tab_is_one_of_a_row() {
        use crate::device::{Element, Rect};
        let b = |x1: i32, y1: i32| Element {
            class: "Button".into(),
            clickable: true,
            bounds: Rect { x1, y1, x2: x1 + 80, y2: y1 + 44 },
            ..Default::default()
        };
        let els = [b(0, 800), b(100, 800), b(200, 800), b(0, 400)];
        assert!(super::in_a_row(&els[0], &els));
        assert!(!super::in_a_row(&els[3], &els));
        // One that says another is on, one of a list's equal buttons and an icon beside named buttons are no tabs.
        let named = |e: &Element, text: &str| Element { text: text.into(), ..e.clone() };
        let tabs = [named(&els[0], "Home"), named(&els[1], "Cart"), Element { selected: true, ..named(&els[2], "Me") }];
        assert!(super::in_a_row(&tabs[2], &tabs));
        assert!(!super::in_a_row(&tabs[0], &tabs));
        let cards = [named(&els[0], "Add"), named(&els[1], "Add"), named(&els[2], "Add")];
        assert!(!super::in_a_row(&cards[0], &cards));
        let wide = Element { bounds: Rect { x1: 200, y1: 800, x2: 340, y2: 844 }, ..named(&els[2], "Share with a friend") };
        let tools = [named(&els[0], "Like"), named(&els[1], "Save"), wide];
        assert!(!super::in_a_row(&tools[0], &tools));
        let mixed = [named(&els[0], "Add"), named(&els[1], "Reviews"), els[2].clone()];
        assert!(!super::in_a_row(&mixed[2], &mixed));
    }

    #[test]
    fn crash_titles() {
        let d = "FATAL EXCEPTION: main\nProcess: com.x, PID: 1\njava.lang.NullPointerException: boom\n\tat com.x.home.HomeViewModel.onClick(HomeViewModel.kt:42)";
        assert_eq!(
            super::crash_title("java.lang.NullPointerException: boom", d, "com.x"),
            "Crash: NullPointerException in HomeViewModel.onClick"
        );
    }

    #[test]
    fn layout_sees_movement_but_not_ticking_timers() {
        use crate::device::{Element, Rect};
        let el = |text: &str, x1: i32, x2: i32| Element {
            text: text.into(),
            class: "StaticText".into(),
            bounds: Rect { x1, y1: 300, x2, y2: 320 },
            ..Default::default()
        };
        let base = super::layout(&[el("Order summary", 30, 120), el("Offer ends in 15:32", 32, 118)]);
        // A countdown tick changes the digits and the width: still the same screen.
        assert_eq!(base, super::layout(&[el("Order summary", 30, 120), el("Offer ends in 15:31", 32, 116)]));
        // A screen sliding (same elements, new positions) is not settled.
        assert_ne!(base, super::layout(&[el("Order summary", -80, 10), el("Offer ends in 15:32", -78, 8)]));
    }

    #[test]
    fn sees_screens_mid_transition() {
        use crate::device::{Element, Rect};
        let el = |x1: i32, x2: i32| Element { bounds: Rect { x1, y1: 300, x2, y2: 320 }, ..Default::default() };
        assert!(!super::off_side_edge(&[el(0, 390), el(16, 120)], 390), "a screen at rest");
        assert!(super::off_side_edge(&[el(-130, 260)], 390), "the old screen at its parallax offset");
        assert!(super::off_side_edge(&[el(200, 590)], 390), "the new screen sliding in");
        assert!(!super::off_side_edge(&[el(-500, -110)], 390), "fully off screen");
    }
}
