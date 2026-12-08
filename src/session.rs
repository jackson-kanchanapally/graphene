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
use crate::config::{Config, ScreenshotMode};
use crate::device::{self, Device, Element, Key, Platform, Rect};
use crate::evidence::Evidence;
use crate::findings::{self, Category, Finding, FindingStore, Owner, PromptContext, Severity};
use crate::flow::{Action, Dir};
use crate::network::{self, Exchange, NetworkCapture};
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
    pub tool_version: String,
    pub dir: String,
}

/// Persisted as `run.json`; everything reports are built from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunData {
    pub meta: RunMeta,
    pub steps: Vec<StepRecord>,
    pub findings: Vec<Finding>,
}

impl RunData {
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
    checked_screens: HashSet<String>,
    flow_step_start: usize,
    started: Instant,
    screen: Option<(i32, i32)>,
    finished: bool,
    pub quiet: bool,
}

impl Session {
    pub fn start(cfg: Config, opts: StartOptions) -> Result<Session> {
        let mut device = device::connect(&cfg, opts.platform, opts.device.as_deref())?;
        let platform = device.platform();
        let app = opts.app.clone().or_else(|| cfg.app_id(platform)).with_context(|| {
            format!(
                "no app configured for {platform}: set app.{}.{} in graphine.yaml or pass --app",
                platform,
                if platform == Platform::Android { "package" } else { "bundle_id" }
            )
        })?;

        let name = if opts.name.trim().is_empty() { opts.feature.clone().unwrap_or_else(|| "run".into()) } else { opts.name.clone() };
        let run_id = format!("{}-{}", util::run_stamp(), util::slug(&name));
        let dir = cfg.output_root().join(&run_id);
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
            }
        }

        let _ = device.begin_crash_watch(&app);
        if platform == Platform::Ios {
            // SAFETY: set before any worker threads are spawned by this session.
            unsafe { std::env::set_var("GRAPHINE_MACOS_NETWORK_SERVICE", &cfg.network.macos_network_service) };
        }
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
            ..Default::default()
        };
        let checker = Checker::new(&cfg.checks);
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
            checked_screens: HashSet::new(),
            flow_step_start: 0,
            started: Instant::now(),
            screen: None,
            finished: false,
            quiet: false,
        })
    }

    pub fn set_flow(&mut self, name: Option<String>, feature: Option<String>) {
        if let Some(n) = &name {
            if !self.meta.flows.contains(n) {
                self.meta.flows.push(n.clone());
            }
        }
        self.flow = name;
        if feature.is_some() {
            self.feature = feature;
        }
        self.flow_step_start = self.steps.len();
    }

    fn log(&self, msg: &str) {
        if !self.quiet {
            eprintln!("{msg}");
        }
    }

    pub fn screen_size(&mut self) -> Result<(i32, i32)> {
        if let Some(s) = self.screen {
            return Ok(s);
        }
        let s = self.device.screen_size()?;
        self.screen = Some(s);
        Ok(s)
    }

    /// Current hierarchy (served from a short-lived cache between non-mutating steps).
    pub fn hierarchy(&mut self) -> Result<Vec<Element>> {
        if let Some((t, els)) = &self.cache {
            if t.elapsed() < Duration::from_millis(400) {
                return Ok(els.clone());
            }
        }
        let els = self.device.hierarchy()?;
        self.cache = Some((Instant::now(), els.clone()));
        Ok(els)
    }

    fn invalidate(&mut self) {
        self.cache = None;
    }

    /// Wait until two consecutive hierarchies match (or settle timeout).
    pub fn settle(&mut self) -> Result<Vec<Element>> {
        self.invalidate();
        let deadline = Instant::now() + Duration::from_millis(self.cfg.timeouts.settle_ms);
        std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms.min(300)));
        let mut last = self.device.hierarchy()?;
        let mut sig = ui::signature(&last);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
            let next = match self.device.hierarchy() {
                Ok(n) => n,
                Err(_) => continue,
            };
            let nsig = ui::signature(&next);
            let same = nsig == sig && texts(&next) == texts(&last);
            last = next;
            sig = nsig;
            if same {
                break;
            }
        }
        self.cache = Some((Instant::now(), last.clone()));
        Ok(last)
    }

    fn resolve(&mut self, sel: &Selector, timeout_ms: u64) -> Result<(Option<Element>, (i32, i32))> {
        let screen = self.screen_size()?;
        if let Some(n) = sel.element {
            let el =
                self.listing.get(n).cloned().with_context(|| format!("no element #{n} in the last screen listing (call screen first)"))?;
            return Ok((Some(el.clone()), el.bounds.center()));
        }
        if let Some(p) = sel.resolve_point(screen) {
            return Ok((None, p));
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let els = self.hierarchy()?;
            if let Some(e) = ui::find(&els, sel, screen) {
                return Ok((Some(e.clone()), e.bounds.center()));
            }
            if Instant::now() >= deadline {
                let visible: Vec<String> =
                    ui::interesting(&els, screen).iter().take(20).map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect();
                bail!("{} not found within {} ms. Visible: {}", sel.describe(), timeout_ms, visible.join(", "));
            }
            self.invalidate();
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
        }
    }

    fn swipe_dir(&mut self, d: Dir) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let (from, to) = match d {
            Dir::Up => ((w / 2, h * 7 / 10), (w / 2, h * 3 / 10)),
            Dir::Down => ((w / 2, h * 3 / 10), (w / 2, h * 7 / 10)),
            Dir::Left => ((w * 8 / 10, h / 2), (w * 2 / 10, h / 2)),
            Dir::Right => ((w * 2 / 10, h / 2), (w * 8 / 10, h / 2)),
        };
        self.device.swipe(from, to, 300)
    }

    /// Execute the action itself. Returns the rect acted on (for annotation).
    fn exec(&mut self, a: &Action) -> Result<Option<Rect>> {
        let el_timeout = self.cfg.timeouts.element_ms;
        match a {
            Action::Launch { clear_state } => {
                let app = self.app.clone();
                let t0 = Instant::now();
                self.device.launch(&app, *clear_state)?;
                // Wait for first meaningful, stable screen.
                let deadline = t0 + Duration::from_millis(self.cfg.timeouts.launch_ms);
                loop {
                    std::thread::sleep(Duration::from_millis(250));
                    let els = self.device.hierarchy().unwrap_or_default();
                    if els.iter().filter(|e| e.clickable || !e.text.is_empty()).count() >= 2 || Instant::now() > deadline {
                        break;
                    }
                }
                let ms = t0.elapsed().as_millis() as u64;
                if ms > 5000 {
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
                let (el, (x, y)) = self.resolve(sel, el_timeout)?;
                if let Some(e) = &el {
                    if !e.enabled {
                        bail!("{} is disabled", sel.describe());
                    }
                }
                self.device.tap(x, y)?;
                Ok(Some(el.map(|e| e.bounds).unwrap_or(Rect { x1: x - 20, y1: y - 20, x2: x + 20, y2: y + 20 })))
            }
            Action::LongPress(sel) => {
                let (el, (x, y)) = self.resolve(sel, el_timeout)?;
                self.device.long_press(x, y, 1000)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::Input { target, text, clear, enter } => {
                let mut rect = None;
                if let Some(t) = target {
                    let (el, (x, y)) = self.resolve(t, el_timeout)?;
                    self.device.tap(x, y)?;
                    std::thread::sleep(Duration::from_millis(200));
                    if *clear {
                        let n = el.as_ref().map(|e| e.text.chars().count()).unwrap_or(0);
                        if n > 0 {
                            self.device.clear_text(n + 2)?;
                        }
                    }
                    rect = el.map(|e| e.bounds);
                }
                self.device.input_text(text)?;
                if *enter {
                    self.device.press(Key::Enter)?;
                }
                Ok(rect)
            }
            Action::Swipe(d) => self.swipe_dir(*d).map(|_| None),
            Action::SwipePoints { from, to, ms } => {
                let s = self.screen_size()?;
                let f = from.resolve_point(s).context("bad `from` point")?;
                let t = to.resolve_point(s).context("bad `to` point")?;
                self.device.swipe(f, t, *ms).map(|_| None)
            }
            Action::ScrollTo { target, dir, max } => {
                let screen = self.screen_size()?;
                let mut unchanged = 0;
                for _ in 0..=*max {
                    let els = self.hierarchy()?;
                    if let Some(e) = ui::find(&els, target, screen) {
                        // Bring it fully on screen if it is clipped at the bottom.
                        if e.bounds.y2 <= screen.1 * 9 / 10 {
                            return Ok(Some(e.bounds));
                        }
                    }
                    let before = ui::signature(&els) + &texts(&els);
                    self.swipe_dir(*dir)?;
                    let after = self.settle()?;
                    if ui::signature(&after) + &texts(&after) == before {
                        unchanged += 1;
                        if unchanged >= 2 {
                            break;
                        }
                    }
                }
                let els = self.hierarchy()?;
                if let Some(e) = ui::find(&els, target, screen) {
                    return Ok(Some(e.bounds));
                }
                bail!("scrolled but {} never appeared", target.describe())
            }
            Action::Press(k) => self.device.press(*k).map(|_| None),
            Action::Wait(ms) => {
                std::thread::sleep(Duration::from_millis(*ms));
                self.invalidate();
                Ok(None)
            }
            Action::WaitFor { target, timeout } | Action::AssertVisible { target, timeout } => {
                let (el, _) = self.resolve(target, timeout.unwrap_or(el_timeout))?;
                Ok(el.map(|e| e.bounds))
            }
            Action::AssertNotVisible { target, timeout } => {
                let screen = self.screen_size()?;
                let deadline = Instant::now() + Duration::from_millis(timeout.unwrap_or(el_timeout));
                loop {
                    self.invalidate();
                    let els = self.hierarchy()?;
                    match ui::find(&els, target, screen) {
                        None => return Ok(None),
                        Some(e) if Instant::now() >= deadline => {
                            let r = e.bounds;
                            bail!("{} is still visible (at [{},{}][{},{}])", target.describe(), r.x1, r.y1, r.x2, r.y2)
                        }
                        Some(_) => std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms)),
                    }
                }
            }
            Action::Screenshot(_) | Action::CheckUi | Action::Note(_) => Ok(None),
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
                                bail!("{} {} returned {} (expected {s})", e.method, e.url, e.status);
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

    pub fn perform_labeled(&mut self, action: &Action, label: Option<String>) -> StepOutcome {
        let index = self.steps.len() + 1;
        let desc = label.unwrap_or_else(|| action.describe());
        let started_ms = util::now_ms();
        let t0 = Instant::now();
        self.log(&format!("  {index:>3}. {desc}"));
        if action.mutates() {
            self.invalidate();
        }
        let res = self.exec(action);
        if action.mutates() {
            self.invalidate();
        }
        let mut new_findings = vec![];

        // Observe the resulting screen.
        let els = if action.mutates() { self.settle() } else { self.hierarchy() }.unwrap_or_default();
        let screen_name = ui::screen_name(&els);
        let failed = res.is_err();
        let mark = res.as_ref().ok().cloned().flatten();
        let want_shot = match self.cfg.evidence.screenshots {
            ScreenshotMode::EveryStep => true,
            ScreenshotMode::OnFailure => failed,
            ScreenshotMode::Off => false,
        } || matches!(action, Action::Screenshot(_));
        let shot_name = match action {
            Action::Screenshot(Some(n)) => format!("{index:03}-{}", util::slug(n)),
            _ => format!("{index:03}-{}", util::slug(&desc)),
        };
        let screenshot = if want_shot { self.capture(&shot_name, mark) } else { None };

        self.steps.push(StepRecord {
            index,
            flow: self.flow.clone(),
            feature: self.feature.clone(),
            action: desc.clone(),
            status: if failed { StepStatus::Failed } else { StepStatus::Passed },
            duration_ms: 0,
            screenshot: screenshot.clone(),
            screen: Some(screen_name.clone()),
            error: res.as_ref().err().map(|e| format!("{e:#}")),
            findings: vec![],
            started_ms,
        });

        // Network triage for calls made during this step.
        new_findings.extend(self.poll_network(Some(index)));
        // Crashes / ANRs.
        if action.mutates() && !matches!(action, Action::Stop) {
            // Back/Home/links may legitimately leave the app: only real crash reports count then.
            let may_leave = matches!(action, Action::Press(Key::Back) | Action::Press(Key::Home) | Action::OpenLink(_));
            new_findings.extend(self.check_crashes(index, may_leave));
        }
        // UI heuristics once per distinct screen (or when asked).
        if !els.is_empty() {
            let sig = ui::signature(&els) + &texts(&els);
            if matches!(action, Action::CheckUi) || self.checked_screens.insert(sig) {
                new_findings.extend(self.run_ui_checks(&els, index, matches!(action, Action::CheckUi)));
            }
        }
        // Functional failure, attributed to the backend when an API failure explains it.
        if let Err(e) = &res {
            new_findings.extend(self.functional_failure(index, &desc, &format!("{e:#}")));
        }

        if let Some(s) = self.steps.last_mut() {
            s.duration_ms = t0.elapsed().as_millis() as u64;
            s.findings = new_findings.clone();
        }
        if failed {
            self.log(&format!("       ✗ {}", res.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default()));
        }
        for id in &new_findings {
            if let Some(f) = self.findings.items.iter().find(|f| &f.id == id) {
                self.log(&format!("       ⚑ {} [{}|{}] {}", f.id, f.severity.as_str(), f.owner.as_str(), f.title));
            }
        }
        StepOutcome { index, ok: !failed, action: desc, error: res.err().map(|e| format!("{e:#}")), screenshot, new_findings }
    }

    /// Record a skipped step (flow aborted earlier).
    pub fn skip(&mut self, action: &Action) {
        self.steps.push(StepRecord {
            index: self.steps.len() + 1,
            flow: self.flow.clone(),
            feature: self.feature.clone(),
            action: action.describe(),
            status: StepStatus::Skipped,
            duration_ms: 0,
            screenshot: None,
            screen: None,
            error: None,
            findings: vec![],
            started_ms: util::now_ms(),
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
        let scale = self.device.screenshot_scale();
        let mark = if self.cfg.evidence.annotate { mark.map(|r| r.scale(scale)) } else { None };
        let rel = format!("screenshots/{name}.jpg");
        self.evidence.save(png, self.dir.join(&rel), mark);
        Some(rel)
    }

    pub fn screenshot_png(&mut self) -> Result<Vec<u8>> {
        self.device.screenshot()
    }

    fn repro(&self, upto: usize) -> Vec<String> {
        let from = self.flow_step_start.max(upto.saturating_sub(12));
        self.steps
            .iter()
            .filter(|s| s.index > from && s.index <= upto && s.status != StepStatus::Skipped)
            .map(|s| s.action.clone())
            .collect()
    }

    fn step_screenshot(&mut self, step: Option<usize>) -> Option<String> {
        if let Some(i) = step {
            if let Some(s) = self.steps.get(i - 1).and_then(|s| s.screenshot.clone()) {
                return Some(s);
            }
            let shot = self.capture(&format!("{i:03}-evidence"), None);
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
        f.feature = f.feature.or_else(|| self.feature.clone());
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
        let mut needles = vec![];
        if let Some(st) = &f.stack_trace {
            needles.extend(findings::stack_needles(st, &self.app));
        }
        if let Some(el) = &f.element {
            if let Some(idpart) = el.split(" id=").nth(1).and_then(|s| s.split_whitespace().next()) {
                needles.push(idpart.to_string());
            }
            if let Some(q) = el.split('"').nth(1) {
                if q.len() >= 4 && q.len() <= 40 {
                    needles.push(q.to_string());
                }
            }
        }
        if let Some(b) = &f.backend {
            if let Some(seg) = b.url.split('?').next().and_then(|u| u.rsplit('/').find(|s| s.len() >= 4)) {
                needles.push(format!("/{seg}"));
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
        if f.owner == Owner::Unknown {
            prompt.push_str("\nNote: ownership is unclear. First confirm the problem is in the client; if the server response is wrong, report it to the backend team instead.\n");
        }
        let rel = format!("fix-prompts/{id}.md");
        let _ = std::fs::create_dir_all(self.dir.join("fix-prompts"));
        let _ = std::fs::write(self.dir.join(&rel), &prompt);
        if let Some(f) = self.findings.get_mut(id) {
            f.fix_prompt = Some(prompt);
            f.fix_prompt_file = Some(rel);
        }
    }

    fn poll_network(&mut self, step: Option<usize>) -> Vec<String> {
        let new = self.net.poll(self.device.as_mut());
        let mut ids = vec![];
        for ex in new {
            if let Some(v) = network::classify(&ex, &self.cfg.network) {
                let mut f = Finding::new(
                    v.title.clone(),
                    v.severity,
                    v.category,
                    v.owner,
                    format!(
                        "{}\n\n{} {} → {} in {} ms.",
                        v.reason,
                        ex.method,
                        ex.url,
                        if ex.status == 0 { "no response".to_string() } else { ex.status.to_string() },
                        ex.duration_ms
                    ),
                );
                // Same endpoint + status counts once.
                f.key = format!("api|{}|{}|{}", ex.method, ex.url.split('?').next().unwrap_or(""), ex.status);
                if let Some(id) = self.record_finding(f, step, Some(&ex)) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    fn check_crashes(&mut self, step: usize, may_leave: bool) -> Vec<String> {
        let app = self.app.clone();
        let mut ids = vec![];
        let crashes = self.device.collect_crashes(&app).unwrap_or_default();
        for c in &crashes {
            let (cat, sev, title) = if c.kind == "anr" {
                (Category::Anr, Severity::High, format!("ANR: {}", util::short(&c.summary, 90)))
            } else {
                (Category::Crash, Severity::Critical, crash_title(&c.summary, &c.details, &app))
            };
            let mut f = Finding::new(
                title,
                sev,
                cat,
                Owner::Client,
                format!("The app {} during this step.\n\n{}", if c.kind == "anr" { "stopped responding" } else { "crashed" }, c.summary),
            );
            f.stack_trace = Some(c.details.clone());
            f.key = format!("crash|{}", c.summary);
            if let Some(id) = self.record_finding(f, Some(step), None) {
                ids.push(id);
            }
        }
        if crashes.is_empty() && may_leave {
            return ids;
        }
        if crashes.is_empty() && !self.device.is_running(&app).unwrap_or(true) {
            let mut f = Finding::new(
                "App closed unexpectedly",
                Severity::Critical,
                Category::Crash,
                Owner::Client,
                "The app process is no longer running after this step and no crash report was captured (native crash, OOM kill, or an explicit exit/finish()).",
            );
            f.key = format!("gone|{}", self.steps.get(step - 1).map(|s| s.action.clone()).unwrap_or_default());
            if let Some(id) = self.record_finding(f, Some(step), None) {
                ids.push(id);
            }
        } else if crashes.is_empty() && self.device.in_foreground(&app).ok().flatten() == Some(false) {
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
        }
        ids
    }

    fn run_ui_checks(&mut self, els: &[Element], step: usize, force: bool) -> Vec<String> {
        let screen = match self.screen_size() {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let density = self.device.density();
        let issues = self.checker.analyze(els, screen, density, self.device.platform(), &self.app);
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

    fn functional_failure(&mut self, step: usize, desc: &str, err: &str) -> Vec<String> {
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
        let owner = if backend.is_some() {
            Owner::Backend
        } else if let Some(c) = culprits.first() {
            c.owner
        } else {
            Owner::Client
        };
        let mut description = format!("Step \"{desc}\" failed: {err}");
        if let Some(b) = backend {
            description.push_str(&format!("\n\nLikely caused by backend failure {} ({}).", b.id, b.title));
        } else if let Some(c) = culprits.first() {
            description.push_str(&format!("\n\nRelated API problem: {} ({}).", c.id, c.title));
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
    pub fn describe_screen(&mut self) -> Result<String> {
        self.invalidate();
        let els = self.hierarchy()?;
        let screen = self.screen_size()?;
        let list: Vec<Element> = ui::interesting(&els, screen).into_iter().cloned().collect();
        let refs: Vec<&Element> = list.iter().collect();
        let text =
            format!("Screen \"{}\" ({}x{}), {} elements:\n{}", ui::screen_name(&els), screen.0, screen.1, list.len(), ui::listing(&refs));
        self.listing = list;
        Ok(text)
    }

    pub fn finish(&mut self) -> Result<RunData> {
        if self.finished {
            return self.data();
        }
        self.poll_network(None);
        self.net.stop(self.device.as_mut());
        self.evidence.flush();
        self.finished = true;
        self.meta.finished_at = Some(util::now_rfc3339());
        self.meta.duration_ms = self.started.elapsed().as_millis() as u64;
        let failed_steps = self.steps.iter().any(|s| s.status == StepStatus::Failed);
        let serious = self.findings.items.iter().any(|f| f.severity <= Severity::High);
        self.meta.status = if !self.meta.errors.is_empty() {
            "error".into()
        } else if failed_steps || serious {
            "failed".into()
        } else if self.findings.items.iter().any(|f| f.severity <= Severity::Low) {
            "passed_with_issues".into()
        } else {
            "passed".into()
        };
        let data = self.data()?;
        std::fs::write(self.dir.join("run.json"), serde_json::to_vec_pretty(&data)?)?;
        let mut meta_json = serde_json::to_value(&self.meta)?;
        meta_json["feature"] = serde_json::Value::String(self.meta.feature.clone().unwrap_or_else(|| "-".into()));
        meta_json["device"] =
            serde_json::Value::String(format!("{} ({}, {})", self.meta.device, self.meta.os_version, self.meta.device_id));
        findings::write_files(&self.dir, &meta_json, &self.findings)?;
        Ok(data)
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

fn texts(els: &[Element]) -> String {
    els.iter().filter(|e| !e.text.is_empty()).map(|e| e.text.as_str()).collect::<Vec<_>>().join("\u{1}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn crash_titles() {
        let d = "FATAL EXCEPTION: main\nProcess: com.x, PID: 1\njava.lang.NullPointerException: boom\n\tat com.x.home.HomeViewModel.onClick(HomeViewModel.kt:42)";
        assert_eq!(
            super::crash_title("java.lang.NullPointerException: boom", d, "com.x"),
            "Crash: NullPointerException in HomeViewModel.onClick"
        );
    }
}
