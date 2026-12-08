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
use crate::record;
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
    /// The last screenshot and the layout it shows, until something changes the screen: reused instead of
    /// taking another while the screen still has that layout.
    shot: Option<(Instant, String, Vec<u8>)>,
    /// The step being checked and the element it acted on, for screenshots taken when it gets a finding.
    step_mark: Option<(usize, Rect)>,
    /// This session's steps as a replayable flow (see record.rs).
    recorded: Vec<(serde_yaml::Value, bool)>,
    /// Record steps (off while exploring or smoke testing; steps replayed from a flow file are never recorded).
    pub record: bool,
    /// The text of the next step exactly as given (`${APP_PIN}`): recorded instead of its value.
    pub record_text: Option<String>,
    /// The flow file (if any) and step being run, for healing.
    pub replaying: Option<(Option<PathBuf>, usize)>,
    /// The element the current action found, and a selector that finds it again.
    last_target: Option<(Element, Selector)>,
    /// The current action may be healed (taps, long presses, typing into a field).
    healable: bool,
    /// A flow step that could not be found or healed: the driving AI redoes it with graphene_act and the step
    /// is updated from what it did. (file, 0-based flow step, step description, index of the failed run step)
    pub pending_heal: Option<(PathBuf, usize, String, usize)>,
    /// Steps healed in this session, for the summary.
    pub heals: Vec<String>,
    /// Where this session was saved as a flow.
    pub saved_flow: Option<PathBuf>,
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
                "no app configured for {platform}: set app.{}.{} in graphene.yaml or pass --app",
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
            unsafe { std::env::set_var("GRAPHENE_MACOS_NETWORK_SERVICE", &cfg.network.macos_network_service) };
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
        // Get text recognition ready while the test runs; it is only slow the first time on a machine.
        if std::env::var("GRAPHENE_OCR").map_or(true, |v| v != "0") {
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
            shot: None,
            step_mark: None,
            recorded: vec![],
            record: true,
            record_text: None,
            replaying: None,
            last_target: None,
            healable: false,
            pending_heal: None,
            heals: vec![],
            saved_flow: None,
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

    /// Current hierarchy. Reads are cached until an action changes the screen (or for 2 s), so a step does not
    /// re-read what the previous step just settled on; lookups that miss re-read before giving up.
    pub fn hierarchy(&mut self) -> Result<Vec<Element>> {
        if let Some((t, els)) = &self.cache {
            if t.elapsed() < Duration::from_millis(2000) {
                return Ok(els.clone());
            }
        }
        let els = self.device.hierarchy()?;
        self.cache = Some((Instant::now(), els.clone()));
        Ok(els)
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
    /// nothing sticks out, 30% of that is enough (150 ms by default: three equal reads).
    pub fn settle(&mut self, before: Option<String>) -> Result<Vec<Element>> {
        self.invalidate();
        let width = self.screen_size().map(|s| s.0).unwrap_or(0);
        let t = &self.cfg.timeouts;
        let (poll, stable) = (Duration::from_millis(t.poll_ms), Duration::from_millis(t.stable_ms));
        let deadline = Instant::now() + Duration::from_millis(t.settle_ms);
        std::thread::sleep(poll.min(Duration::from_millis(300)));
        let mut read_at = Instant::now();
        let mut last = self.device.hierarchy()?;
        let mut state = layout(&last);
        let mut changed = before.is_some_and(|b| b != state);
        let mut since = read_at;
        while Instant::now() < deadline {
            // Reads start at most every poll_ms; a slow read (idb CLI ~250 ms) already counts as the wait.
            std::thread::sleep(poll.saturating_sub(read_at.elapsed()));
            read_at = Instant::now();
            let Ok(next) = self.device.hierarchy() else { continue };
            let next_state = layout(&next);
            if next_state != state {
                since = read_at;
                state = next_state;
                changed = true;
            }
            last = next;
            let needed = if changed && !off_side_edge(&last, width) { stable * 3 / 10 } else { stable };
            if read_at.duration_since(since) >= needed {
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
            let listing = self.listing.clone();
            self.last_target = Some((el.clone(), record::stable_selector(&el, &listing, screen)));
            return Ok((Some(el.clone()), el.bounds.center()));
        }
        if let Some(p) = sel.resolve_point(screen) {
            return Ok((None, p));
        }
        let started = Instant::now();
        let deadline = started + Duration::from_millis(timeout_ms);
        let mut read_text = sel.text.is_some() || sel.any.is_some() || sel.contains.is_some();
        // A replayed step whose element is gone: after a short wait, try healing before waiting it out.
        let mut may_heal = self.healable && self.replaying.is_some() && self.cfg.flows.heal;
        loop {
            let els = self.hierarchy()?;
            if let Some(e) = ui::find(&els, sel, screen) {
                self.last_target = Some((e.clone(), record::stable_selector(e, &els, screen)));
                return Ok((Some(e.clone()), e.bounds.center()));
            }
            // Not in the accessibility tree: look for the text in a screenshot, once, before waiting it out.
            if std::mem::take(&mut read_text) {
                if let Ok(r) = self.recognized_elements() {
                    if let Some(e) = ui::find(&r, sel, screen) {
                        self.last_target = Some((e.clone(), record::stable_selector(e, &r, screen)));
                        return Ok((Some(e.clone()), e.bounds.center()));
                    }
                }
            }
            if may_heal && started.elapsed() >= Duration::from_millis(timeout_ms.min(2500)) {
                may_heal = false;
                if let Some(e) = record::heal(&els, sel, screen) {
                    let new_sel = record::stable_selector(&e, &els, screen);
                    self.note_heal(sel, &new_sel, "graphene");
                    self.last_target = Some((e.clone(), new_sel));
                    return Ok((Some(e.clone()), e.bounds.center()));
                }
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
                Ok(()) => msg.push_str(&format!(" and updated {}", path.display())),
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
            Action::Input { target: Some(s), text, clear, enter, secret } => {
                Action::Input { target: Some(retarget(s)), text: text.clone(), clear: *clear, enter: *enter, secret: *secret }
            }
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
        if let Some(step) = record::step_value(&action, raw.as_deref()) {
            self.recorded.push((step, action.mutates()));
        }
    }

    /// Save the recording as a flow file when the session did something worth replaying.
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
        let path = dir.join(format!("{}.yaml", util::slug(&name)));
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
        for var in [record::PIN_PLACEHOLDER, record::SECRET_PLACEHOLDER] {
            if body.contains(var) {
                header.push_str(&format!("\nSet {} before replaying (environment, or the macOS Keychain: security add-generic-password -U -s graphene -a {} -w).", var.trim_start_matches("${").trim_end_matches('}'), var.trim_start_matches("${").trim_end_matches('}')));
            }
        }
        let text = record::flow_file(&name, self.meta.feature.as_deref().or(self.feature.as_deref()), &header, &steps);
        let _ = std::fs::write(self.dir.join("recorded-flow.yaml"), &text);
        if path.exists() {
            self.meta.notes.push(format!(
                "This session was recorded as {} (not saved to {}, which already exists).",
                self.dir.join("recorded-flow.yaml").display(),
                shown.display()
            ));
            return;
        }
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &text)).is_ok() {
            self.meta.notes.push(format!(
                "Saved this session as a replayable flow: {} (graphene run {})",
                shown.display(),
                shown.display()
            ));
            self.saved_flow = Some(path);
        }
    }

    /// Text found in a screenshot by text recognition, as elements in device coordinates. For UI the
    /// accessibility tree does not expose. Off with `GRAPHENE_OCR=0`.
    fn recognized_elements(&mut self) -> Result<Vec<Element>> {
        if std::env::var("GRAPHENE_OCR").is_ok_and(|v| v == "0") {
            bail!("text recognition is off (GRAPHENE_OCR=0)");
        }
        let png = self.device.screenshot()?;
        let scale = self.device.screenshot_scale().max(0.01);
        Ok(device::ocr::read_text(&png)?
            .into_iter()
            .map(|(text, r)| Element {
                text,
                class: "RecognizedText".into(),
                bounds: r.scale(1.0 / scale),
                clickable: true,
                enabled: true,
                ..Default::default()
            })
            .collect())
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
            Action::Keypad(keys) => {
                if keys.is_empty() {
                    bail!(
                        "no keys to enter: the variable is empty or not set for graphene. Set it in graphene's environment, or \
                         on macOS store it in the Keychain: `security add-generic-password -U -s {} -a <NAME> -w`",
                        crate::util::KEYCHAIN_SERVICE
                    );
                }
                let pos = self.keypad_keys(keys)?;
                let n = keys.chars().count();
                for (i, c) in keys.chars().enumerate() {
                    // Never name the key itself: it is usually part of a PIN.
                    let &(x, y) = pos.get(&c).with_context(|| {
                        format!("key {} of {n} is not on the screen (checked accessibility and text recognition)", i + 1)
                    })?;
                    self.device.tap(x, y)?;
                    std::thread::sleep(Duration::from_millis(120));
                }
                Ok(None)
            }
            Action::Input { target, text, clear, enter, .. } => {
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
                    let after = self.settle(Some(layout(&els)))?;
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
        // What the screen looked like before, if it was read recently: tells settle() whether the action did anything.
        let before = self.cache.as_ref().filter(|(t, _)| t.elapsed() < Duration::from_millis(2000)).map(|(_, els)| layout(els));
        if action.mutates() {
            self.invalidate();
        }
        self.last_target = None;
        self.healable = matches!(action, Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. });
        let res = self.exec(action);
        self.healable = false;
        self.record_step(action, res.is_ok());
        if action.mutates() {
            self.invalidate();
        }
        let mut new_findings = vec![];

        // Observe the resulting screen.
        let els = if action.mutates() { self.settle(before) } else { self.hierarchy() }.unwrap_or_default();
        let screen_name = ui::screen_name(&els);
        let failed = res.is_err();
        let mark = res.as_ref().ok().cloned().flatten();
        let want_shot = match self.cfg.evidence.screenshots {
            ScreenshotMode::EveryStep => true,
            ScreenshotMode::OnIssue => failed,
            ScreenshotMode::Off => false,
        } || matches!(action, Action::Screenshot(_));
        let shot_name = match action {
            Action::Screenshot(Some(n)) => format!("{index:03}-{}", util::slug(n)),
            _ => format!("{index:03}-{}", util::slug(&desc)),
        };
        let screenshot = if want_shot { self.capture(&shot_name, mark) } else { None };
        // A finding on this step takes the screenshot then, with the same box around the element acted on.
        self.step_mark = mark.map(|m| (index, m));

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
                        "{}\n\n{} {} → {} in {} ms.{}",
                        v.reason,
                        ex.method,
                        ex.url,
                        if ex.status == 0 { "no response".to_string() } else { ex.status.to_string() },
                        ex.duration_ms,
                        match v.diagnosis.explain() {
                            why if why.is_empty() => String::new(),
                            why => format!("\n\nWhy it failed:\n{why}"),
                        }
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

    pub fn finish(&mut self) -> Result<RunData> {
        if self.finished {
            return self.data();
        }
        self.poll_network(None);
        self.net.stop(self.device.as_mut());
        self.evidence.flush();
        self.save_recording();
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

/// Everything that changes while a screen is still moving: which elements, their text and where they are.
/// A ticking timer or clock ("Offer ends in 28:24") must not keep the screen "unsettled": digits are left out, and
/// for text with digits only the position counts, since its width changes with every tick.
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
