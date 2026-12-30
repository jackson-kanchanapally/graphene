//! What went wrong and whose it is: crashes, calls, the checks of a screen, failed steps.

use super::*;

/// "Crash: NullPointerException in HomeViewModel.onCrashClicked"
pub(super) fn crash_title(summary: &str, details: &str, app: &str) -> String {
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

/// Whether the app is still there after a step.
#[derive(PartialEq, Clone, Copy)]
pub(super) enum AppState {
    Open,
    /// Another app or the home screen is in front, as a step may intend.
    Away,
    /// It crashed or closed.
    Dead,
}

/// The finding for an app that closed, until its crash report is found.
pub(super) const CLOSED: &str = "App closed unexpectedly";

/// How long after a crash iOS may take to write its report.
pub(super) const CRASH_REPORT_MS: u64 = 60_000;

impl Session {
    pub(super) fn repro(&self, upto: usize) -> Vec<String> {
        let from = self.flow_step_start.max(upto.saturating_sub(60));
        self.steps
            .iter()
            .filter(|s| s.index > from && s.index <= upto && s.status != StepStatus::Skipped)
            .map(|s| s.action.clone())
            .collect()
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

    pub(super) fn attach_fix_prompt(&mut self, id: &str) {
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

    pub(super) fn poll_network(&mut self, step: Option<usize>) -> Vec<String> {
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

    pub(super) fn is_crash(&self, id: &str) -> bool {
        self.findings.items.iter().any(|f| f.id == id && f.category == Category::Crash)
    }

    /// Record the crash reports that have appeared. One can come long after the crash (iOS writes it up to a minute
    /// later): it goes to the step that was running when it happened, and completes the "App closed unexpectedly"
    /// recorded there. Returns the new findings, and whether one of them is about `step`.
    pub(super) fn record_crashes(&mut self, step: usize) -> (Vec<String>, bool) {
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
    pub(super) fn step_at(&self, ms: u64) -> Option<usize> {
        self.steps.iter().rev().find(|s| s.started_ms <= ms).map(|s| s.index)
    }

    /// Record something found about an API call after the test, with the step and test case that made the call.
    pub(super) fn record_for_call(&mut self, mut f: Finding, ex: &Exchange) {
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
    pub(super) fn await_crash_report(&mut self) {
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

    pub(super) fn check_crashes(&mut self, step: usize, may_leave: bool) -> (Vec<String>, AppState) {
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
    pub(super) fn looks_blank(&mut self, screen: (i32, i32)) -> bool {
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

    pub(super) fn run_ui_checks(&mut self, els: &[Element], step: usize, force: bool) -> Vec<String> {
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

    pub(super) fn functional_failure(&mut self, step: usize, desc: &str, err: &str) -> Vec<String> {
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

    /// Checks tied to one step: a slow screen, a PIN or password screen that screenshots and the app switcher can
    /// see (Android: no FLAG_SECURE).
    pub(super) fn step_checks(&mut self, action: &Action, els: &[Element], step: usize, ms: u64) -> Vec<String> {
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

    /// Remember servers the app talks to directly, so that a run says which calls it could not see.
    pub(super) fn note_uncaptured(&mut self) {
        if let Some(port) = self.net.proxy_port() {
            let app = self.app.clone();
            self.uncaptured.extend(self.device.uncaptured_peers(&app, port));
        }
    }

    /// Say at the end of the run which API traffic was not captured: without it, no API finding means nothing.
    pub(super) fn report_uncaptured(&mut self) {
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
    pub(super) fn final_checks(&mut self) {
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
}
