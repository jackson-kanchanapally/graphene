//! MCP server over stdio (JSON-RPC 2.0, newline-delimited). Works with any
//! MCP-capable harness: Claude Code, Codex, OpenCode, Gemini CLI /
//! Antigravity, Cursor, Windsurf, VS Code, Zed…
//!
//! The harness's own model acts as the tester: it reads the screen, drives
//! actions, judges what it sees and reports issues, while graphene handles
//! evidence, crash/API/UI detection, triage, findings files and PDFs.
//!
//! Several agents (subagents of one harness share its server) can test at once, each on its own device: every
//! `graphene_start` opens a session with an id, the other tools take that id, and each call runs on its own thread,
//! so one session's calls never wait for another's. Devices, proxy ports and the Mac's proxy are shared out through
//! claims every graphene process respects, so it works the same when each agent has a server of its own.

use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::config::Config;
use crate::device::{self, Key, Platform};
use crate::flow::{self, Action, Dir};
use crate::runner;
use crate::scenario;
use crate::session::{Session, StartOptions};
use crate::ui::Selector;

const INSTRUCTIONS: &str = "graphene tests Android and iOS apps on a real device or emulator/simulator, and web apps in an installed browser. \
Fastest: prepare the test cases first, run them all in one call (graphene_run_flow with paths, or graphene_run_suite across devices) without stepping in, then graphene_finish and evaluate each test case's result file with graphene_results {flow}; drive by hand only what no flow covers yet. \
Typical use: graphene_start → (graphene_test_scenario for a described scenario | graphene_run_flow for YAML flows | graphene_explore for testing without test cases | graphene_screen + graphene_act + graphene_assert to drive manually) → graphene_finish (returns the analysis of the run, adds it to the results workbook graphene-results.xlsx, optional PDF). graphene_results gives a past run's analysis or one finding's details and fix prompt. \
Testing a feature means every flow of it, unless the user names one: list them from the code and the screens (its states too: empty, active, paused, failed), keep the list in .graphene/features/<feature>.yaml, write a test for each, run them all, and name the ones that are not tested with the reason (graphene_coverage). \
The app's code says what the app does, not what is right. Take expected results from requirements, designs or the user, and ask for them when there are none; keep them as `rules:` in the feature's list and name them in each test (`checks: [R1]`). A rule you know only from the code gets `source: code` and stays not confirmed: never confirm or approve one yourself, and say in your answer what is not confirmed. Code that contradicts a rule is a bug to report, not a reason to change the rule or the test. \
While driving manually, read the element lists critically and call graphene_report_issue for defects graphene cannot detect itself. Screenshots come back only when a step fails or graphene finds a serious issue (layout findings such as small touch targets come as text); ask for one (screenshot: true) when you need to see the layout. \
Elements are referenced by the numbers shown in the latest screen listing. \
graphene_finish says what changed since the last run of the same test (new and fixed issues, steps that broke, screens and API responses that changed, slower launches and calls): lead with regressions when you report. \
Beyond the UI it checks for PINs, passwords, tokens and card numbers in the app's logs and URLs, plain-HTTP calls, unprotected PIN screens (Android) and memory growth. \
graphene_act also takes `network` (offline, slow, 2g, online, fail:/path:503) and `device` (dark, large-text, landscape, default) to test bad networks and device settings; both are restored when the session ends. \
Several agents can test at once on different devices: each calls graphene_start (with its own `device`, or graphene picks a free one) and passes the `session` it returns to every later call. \
After a fix, graphene_verify replays the steps behind a finding and marks it verified or still present. graphene_publish files issues on GitHub or Jira or posts to Slack: only when the user asks.";

pub struct Server {
    cfg: Config,
    /// Active sessions, at most one per device.
    slots: Mutex<Vec<Arc<Slot>>>,
    next_id: AtomicUsize,
}

/// One session. Its device is claimed (claim.rs) like any graphene run's, so sessions of this server, of other
/// servers (other harnesses, other agents) and CLI runs all keep to their own devices.
struct Slot {
    id: String,
    /// Opened by a call that came before `graphene_start`: the first `graphene_start` takes its place.
    implicit: bool,
    /// Device id and name (empty while it starts).
    device: Mutex<(String, String)>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// None once finished (or while starting failed).
    session: Option<Session>,
    seen_findings: usize,
}

/// The answer to a call that panicked: an internal error, with what the panic said.
fn panicked(msg: &Value, p: &(dyn std::any::Any + Send)) -> Value {
    let what = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
    json!({"jsonrpc": "2.0", "id": msg.get("id").cloned().unwrap_or(Value::Null),
        "error": {"code": -32603, "message": format!("graphene failed inside this call ({what}); the other sessions go on")}})
}

/// A poisoned lock (a call that panicked) still holds usable data: keep serving the other calls.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const FINISHED: &str = "this session was finished: call graphene_start for a new one";

/// Tools that act on a session (and take `session`).
const SESSION_TOOLS: [&str; 9] = [
    "graphene_screen",
    "graphene_act",
    "graphene_assert",
    "graphene_report_issue",
    "graphene_network",
    "graphene_test_scenario",
    "graphene_run_flow",
    "graphene_explore",
    "graphene_finish",
];

fn session_prop() -> Value {
    json!({"type": "string", "description": "The session id graphene_start returned. Needed only while several sessions are active (several agents testing on different devices)."})
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    let mut props = props;
    if SESSION_TOOLS.contains(&name) {
        props["session"] = session_prop();
    }
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": props, "required": required}
    })
}

fn tools() -> Value {
    json!([
        tool(
            "graphene_devices",
            "List connected Android devices/emulators, booted iOS simulators/devices and installed browsers for web apps (`chrome`, and `chrome-phone` for a phone-sized window). A device a graphene run is testing on (from any harness or terminal) has `in_use_by`.",
            json!({}),
            &[]
        ),
        tool(
            "graphene_start",
            "Start a test session (run folder, evidence, crash watch, API capture) and launch the app. Returns the session id and the first screen. Agents testing in parallel each start their own session on their own device and pass its id as `session` to every later call.",
            json!({
                "name": {"type": "string", "description": "Run name, e.g. 'Checkout regression'"},
                "feature": {"type": "string", "description": "Feature under test (used for findings and the PDF)"},
                "platform": {"type": "string", "enum": ["android", "ios", "web"]},
                "device": {"type": "string", "description": "Device serial/UDID or name. Left out while other sessions are active, a free booted device is picked. A device another session is using is refused."},
                "app": {"type": "string", "description": "Package name / bundle id / address of a web app such as http://localhost:3000 (default from graphene.yaml)"},
                "launch": {"type": "boolean", "description": "Launch the app (default true)"},
                "screenshots": {"type": "string", "enum": ["on_issue", "every_step", "off"], "description": "Which steps get a screenshot in the run folder and reports. Default on_issue (failed steps and steps with findings). Use every_step only when the user asks for screenshots of the flow."},
                "clear_state": {"type": "boolean", "description": "Clear app data before launch (Android, web)"}
            }),
            &[]
        ),
        tool(
            "graphene_screen",
            "Describe the current screen: numbered element list (use the numbers with graphene_act) and any new automatic findings. Add screenshot: true to see the screen when the list is not enough (layout, images, visual bugs).",
            json!({
                "screenshot": {"type": "boolean", "description": "Include a screenshot (default false)"}
            }),
            &[]
        ),
        tool(
            "graphene_act",
            "Perform one action as a recorded test step (crash/UI/API checks; screenshot evidence when the step fails or finds an issue). Returns the result and the new screen's element list, with a screenshot only when something went wrong. For a PIN or password use `keypad` (on-screen PIN pads, also ones hidden from accessibility) or `type` with `text: \"${VAR}\"`: graphene reads the value from its environment and masks it everywhere, so never ask the user to paste a PIN into the chat.",
            json!({
                "action": {"type": "string", "enum": ["tap", "long_press", "hover", "type", "keypad", "scroll", "scroll_to", "swipe", "back", "home", "enter", "wait", "launch", "stop", "open_link", "network", "device"]},
                "element": {"type": "integer", "description": "Element number from the latest screen listing"},
                "target": {"type": "string", "description": "Alternative to element: visible text, content description or resource id"},
                "text": {"type": "string", "description": "Text to type, keys for keypad, URL for open_link (on the web also a path like /cart), milliseconds for wait; for network: offline, online, slow, 2g or fail:/path:503; for device: dark, light, large-text, larger-text, small-text, landscape, portrait or default. `${VAR}` is replaced from graphene's environment (e.g. \"${APP_PIN}\")"},
                "secret": {"type": "boolean", "description": "type: mask the text in step names and reports (automatic for keypad and for variables named like PIN, PASSWORD, OTP, TOKEN)"},
                "direction": {"type": "string", "enum": ["up", "down", "left", "right"], "description": "scroll: content direction to reveal (down = further down). swipe: finger direction."},
                "clear": {"type": "boolean", "description": "type: clear the field first (default true when element/target given)"},
                "submit": {"type": "boolean", "description": "keypad: then tap the pad's submit key, the labelled key right of 0 (DONE, CHECK, PAY…), also when it is hidden from accessibility"},
                "screenshot": {"type": "boolean", "description": "Return a screenshot of the resulting screen (default: only when the step failed or found an issue)"}
            }),
            &["action"]
        ),
        tool(
            "graphene_assert",
            "Verify an expected outcome; recorded as a test step. Fails (and records a finding) if not met.",
            json!({
                "visible": {"type": "boolean", "description": "true = must be visible (default), false = must not be visible"},
                "target": {"type": "string", "description": "Text, description or id to look for"},
                "element": {"type": "integer"},
                "timeout_ms": {"type": "integer"},
                "api_url_contains": {"type": "string", "description": "Instead of UI: assert an API call matching this was made"},
                "api_status": {"type": "integer"}
            }),
            &[]
        ),
        tool(
            "graphene_report_issue",
            "Record a defect you observed (visual glitch, wrong copy/data, broken flow, UX problem). Client issues get a fix prompt; backend issues get the latest failing request/response attached.",
            json!({
                "title": {"type": "string"},
                "description": {"type": "string", "description": "What is wrong, what was expected, and how you saw it"},
                "severity": {"type": "string", "enum": ["critical", "high", "medium", "low"]},
                "category": {"type": "string", "enum": ["functional", "ui", "accessibility", "api", "performance", "crash"]},
                "owner": {"type": "string", "enum": ["client", "backend", "unknown"]}
            }),
            &["title", "description", "severity", "category", "owner"]
        ),
        tool(
            "graphene_network",
            "Recent API calls captured during the session, with why each failed one failed (the server's message and code, and what the request sent for the fields involved).",
            json!({
                "failed_only": {"type": "boolean", "description": "Only failed calls: no response, 4xx/5xx, or a success status whose body reports a failure (default true). Each comes with graphene's diagnosis from the bodies."},
                "limit": {"type": "integer"}
            }),
            &[]
        ),
        tool(
            "graphene_test_scenario",
            "Test a scenario described in plain English. Clear steps run immediately (no AI needed). If some steps need interpretation, the clear steps before the first of them run straight away and the rest comes back as a plan for YOU to drive with graphene_screen/graphene_act/graphene_assert (or set use_builtin_ai to let graphene's own agent do it).",
            json!({
                "scenario": {"type": "string", "description": "e.g. 'Open the app, tap Sign in, enter \"qa@x.com\" into Email, enter \"secret\" into Password, tap Continue and verify \"Welcome\" is shown'"},
                "name": {"type": "string"},
                "feature": {"type": "string"},
                "use_builtin_ai": {"type": "boolean", "description": "Use graphene's built-in agent (needs ai config / ANTHROPIC_API_KEY)"}
            }),
            &["scenario"]
        ),
        tool(
            "graphene_run_flow",
            "Run YAML flow(s) (test cases) from a file/folder path or inline YAML: a whole folder in one call is the fast way. No AI needed: steps whose element changed are healed (found by their other attributes or a close text match) and updated in the file. A flow with `setup: <name>` starts from the app state its setup flow leaves (run once, then restored). A step that cannot be found does not stop the run: it is listed with the elements on screen, to repair after.",
            json!({
                "path": {"type": "string"},
                "paths": {"type": "array", "items": {"type": "string"}, "description": "Several flow files or folders, run one after another in this call"},
                "yaml": {"type": "string", "description": "Inline flow YAML (name, feature, steps)"},
                "from_step": {"type": "integer", "description": "Start at this step (1-based), e.g. to continue after redoing a step by hand"}
            }),
            &[]
        ),
        tool(
            "graphene_run_suite",
            "Run a folder of flows with no AI and no session, split between every booted device (or the ones named) and run in parallel: the fastest way to run many flows. Returns the status and the analysis of the run, which holds everything to analyse afterwards. Finish any active session first. It can take minutes for a big suite.",
            json!({
                "path": {"type": "string", "description": "Folder or file of flows (default: the recorded flows in .graphene/flows)"},
                "devices": {"type": "string", "description": "Comma-separated device names or ids, or `all` (default: all booted devices for the app)"},
                "platform": {"type": "string", "enum": ["android", "ios", "web"]},
                "feature": {"type": "string"},
                "pdf": {"type": "boolean"}
            }),
            &[]
        ),
        tool(
            "graphene_explore",
            "Explore the app autonomously without test cases (taps through screens, fills inputs, finds crashes/UI/API issues). Also updates the screen map (.graphene/map.md: each screen, its elements and how to reach it), from which flows can be written without driving the app.",
            json!({
                "max_actions": {"type": "integer"},
                "focus": {"type": "array", "items": {"type": "string"}, "description": "Keywords to prioritise, e.g. the feature name"},
                "minutes": {"type": "integer"}
            }),
            &[]
        ),
        tool(
            "graphene_finish",
            "Finish the session: record the findings, fix prompts and backend logs, add the run to the results workbook (graphene-results.xlsx), and return the analysis (findings grouped by root cause, new vs known, flows to repair); optionally build the PDF report. The steps you drove are saved as a replayable flow (.graphene/flows/<feature>.yaml) when every step passed and none exists yet.",
            json!({
                "pdf": {"type": "boolean", "description": "Build the PDF report (format from graphene.yaml report.pdf)"},
                "feature": {"type": "string", "description": "Limit the PDF to this feature"},
                "save_flow": {"type": "boolean", "description": "Save the steps of this session as a replayable flow in .graphene/flows (default true; only when every step passed; never overwrites an existing flow)"}
            }),
            &[]
        ),
        tool(
            "graphene_results",
            "Results of a finished run: its analysis (findings grouped by root cause, new vs known, flows to repair, what to re-run, and the result file of each test case), with `flow` one test case's result file (status, what went wrong, every step, its issues with evidence, its API calls, steps to repair), or with `finding` everything about one issue: description, steps to reproduce, evidence paths, the API call and why it failed, and the fix prompt. Use it for `/graphene findings`, to evaluate a run test case by test case, and before fixing an issue.",
            json!({
                "finding": {"type": "string", "description": "Finding id, e.g. GF-003 (default: the whole run)"},
                "flow": {"type": "string", "description": "A test case: its number in the run, its Test Case ID or part of its name"},
                "run_dir": {"type": "string", "description": "Run folder (default: the newest run)"}
            }),
            &[]
        ),
        tool(
            "graphene_coverage",
            "What of a feature is tested and what is not (no device, no session): its flows with their last result, controls that were on screen and no test used, and buttons in the app's code no test ever reached. Call it before and after testing a feature: testing a feature means all of its flows.",
            json!({
                "feature": {"type": "string", "description": "The feature, as its tests call it (default: the whole app)"}
            }),
            &[]
        ),
        tool(
            "graphene_verify",
            "After fixing an issue (and rebuilding/reinstalling the app): replay the flow that found the finding and record whether it is gone. Marks the finding verified, still_present or not_reached in its run and the results workbook. Needs no active session (finish it first).",
            json!({
                "finding": {"type": "string", "description": "Finding id, e.g. GF-003"},
                "run_dir": {"type": "string", "description": "Run folder of the finding (default: the newest run)"},
                "device": {"type": "string"}
            }),
            &["finding"]
        ),
        tool(
            "graphene_publish",
            "Send a finished run where the team works: findings as GitHub issues (via the gh CLI) or Jira issues, a summary to Slack. A finding seen again gets a comment on its open issue instead of a duplicate. Only when the user asks; use dry_run to show what would be sent.",
            json!({
                "targets": {"type": "array", "items": {"type": "string", "enum": ["github", "jira", "slack"]}},
                "run_dir": {"type": "string", "description": "Run folder (default: the newest run)"},
                "min_severity": {"type": "string", "enum": ["critical", "high", "medium", "low"]},
                "dry_run": {"type": "boolean"}
            }),
            &["targets"]
        ),
        tool(
            "graphene_report",
            "Build a PDF from a finished run: the test report, or a document such as release notes, a QA sign-off or a test summary. For a document, write it in Markdown (`# Title`, then `## Section` blocks) from the run's findings and pass it as `doc`; the PDF adds the run's test status and known issues after it.",
            json!({
                "run_dir": {"type": "string", "description": "Run folder (default: the newest run; with feature, the newest that tested it)"},
                "feature": {"type": "string", "description": "Limit the PDF to this feature"},
                "doc": {"type": "string", "description": "Markdown document to render, e.g. release notes"},
                "title": {"type": "string", "description": "PDF title (overrides the doc's # Title)"},
                "sections": {"type": "array", "items": {"type": "string"}, "description": "Sections in order: cover, summary, environment, custom (the doc), flows (one part per test), test_steps, findings, backend_issues, fix_prompts, screenshots, sign_off. Default with a doc: cover, custom, summary, findings"},
                "out": {"type": "string"}
            }),
            &[]
        )
    ])
}

fn prompts() -> Value {
    json!([
        {"name": "test_feature", "description": "Test a feature or scenario end-to-end with evidence and a findings report", "arguments": [
            {"name": "scenario", "description": "What to test, in plain English", "required": true},
            {"name": "pdf", "description": "yes to produce the PDF report", "required": false}
        ]},
        {"name": "explore_app", "description": "Explore the whole app without test cases and report issues", "arguments": [
            {"name": "focus", "description": "Optional area to focus on", "required": false}
        ]}
    ])
}

fn prompt_text(name: &str, args: &Value) -> Option<String> {
    let a = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match name {
        "test_feature" => Some(format!(
            "Use the graphene MCP tools to test this on the connected device:\n\n{}\n\n\
             1. graphene_start with a short name and the feature.\n\
             2. graphene_test_scenario with the scenario. If it returns a plan, drive each step with graphene_screen / graphene_act and verify outcomes with graphene_assert.\n\
             3. Check each result critically (screenshots come with failures and findings); report anything wrong with graphene_report_issue (owner=backend only when an API failure explains it).\n\
             4. graphene_finish{}.\n\
             5. Summarise: pass/fail, issues by severity, which are backend (with log paths) and which have fix prompts.",
            a("scenario"),
            if a("pdf").starts_with('y') { " with pdf=true" } else { "" }
        )),
        "explore_app" => Some(format!(
            "Use graphene to test the app without test cases{}. Call graphene_start, then graphene_explore{}, then walk the key screens yourself with graphene_screen/graphene_act looking for visual and functional defects and report them with graphene_report_issue. Finish with graphene_finish and summarise the findings.",
            if a("focus").is_empty() { String::new() } else { format!(", focusing on {}", a("focus")) },
            if a("focus").is_empty() { String::new() } else { format!(" (focus: [\"{}\"])", a("focus")) }
        )),
        _ => None,
    }
}

impl Server {
    pub fn new(cfg: Config) -> Server {
        Server { cfg, slots: Mutex::new(vec![]), next_id: AtomicUsize::new(0) }
    }

    fn active(slots: &[Arc<Slot>]) -> String {
        slots
            .iter()
            .map(|s| {
                let d = lock(&s.device);
                if d.1.is_empty() { format!("{} (starting)", s.id) } else { format!("{} on {}", s.id, d.1) }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The session a call is for: the one named by `session`, else the only active one. With none active, a call
    /// that needs one starts one (as before sessions had ids).
    fn slot(&self, args: &Value, start_if_none: bool) -> Result<Arc<Slot>> {
        {
            let slots = lock(&self.slots);
            if let Some(id) = args.get("session").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                return slots.iter().find(|s| s.id == id).cloned().with_context(|| {
                    format!(
                        "session {id} is not active: it was finished (or never started). {}",
                        if slots.is_empty() {
                            "No session is active: call graphene_start.".to_string()
                        } else {
                            format!("Active: {}.", Self::active(&slots))
                        }
                    )
                });
            }
            match slots.len() {
                1 => return Ok(slots[0].clone()),
                0 if start_if_none => {}
                0 => bail!("no active session"),
                _ => bail!(
                    "{} sessions are active ({}): pass `session` to say which one this call is for",
                    slots.len(),
                    Self::active(&slots)
                ),
            }
        }
        Ok(self.start(&json!({"name": "mcp session", "implicit": true}))?.0)
    }

    /// End the session that a call before `graphene_start` opened by itself: two would be active, and every later call
    /// would have to say which it is for. What was done in it is kept as a run.
    fn end_implicit(&self) -> Option<String> {
        let slot = {
            let mut slots = lock(&self.slots);
            let i = slots.iter().position(|s| s.implicit)?;
            slots.remove(i)
        };
        let mut s = lock(&slot.state).session.take()?;
        if s.steps.len() <= 1 && s.findings.items.iter().all(|f| f.source != "agent") {
            s.discard();
            return None;
        }
        let data = s.finish().ok()?;
        Some(format!("Note: the session that was opened before graphene_start ({}) is finished: {}\n", slot.id, data.meta.dir))
    }

    /// Start a session on a device no other session is using. Returns it and the message for the agent.
    fn start(&self, args: &Value) -> Result<(Arc<Slot>, String)> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        let platform = s("platform").map(|p| p.parse::<Platform>()).transpose()?;
        let mut cfg = self.cfg.clone();
        if let Some(m) = args.get("screenshots").filter(|v| !v.is_null()) {
            cfg.evidence.screenshots = serde_json::from_value(m.clone()).context("screenshots must be every_step, on_issue or off")?;
        }
        let wanted = s("device");
        let slot = {
            let mut slots = lock(&self.slots);
            // A device this server's own session has: say which session, so the agent can finish it.
            if let Some(w) = wanted.as_deref().map(str::to_lowercase) {
                let held = slots.iter().find(|x| {
                    let d = lock(&x.device);
                    !d.0.is_empty() && (d.0.to_lowercase() == w || d.1.to_lowercase() == w || d.1.to_lowercase().contains(&w))
                });
                if let Some(x) = held {
                    bail!(
                        "{} is in use by session {}. Finish it first (graphene_finish with session \"{}\") or start on another device.",
                        lock(&x.device).1,
                        x.id,
                        x.id
                    );
                }
            }
            let slot = Arc::new(Slot {
                implicit: args.get("implicit").and_then(Value::as_bool).unwrap_or(false),
                id: format!("s{}", self.next_id.fetch_add(1, Ordering::SeqCst) + 1),
                device: Mutex::new(Default::default()),
                state: Mutex::new(State::default()),
            });
            slots.push(slot.clone());
            slot
        };
        let mut st = lock(&slot.state);
        // Without a device, the first one no graphene run has claimed is taken (claims are atomic, so two sessions
        // starting together get different devices). Proxy ports and the Mac's proxy are shared out the same way.
        let started = Session::start(
            cfg,
            StartOptions {
                name: s("name").unwrap_or_else(|| "mcp session".into()),
                feature: s("feature"),
                platform,
                device: wanted,
                app: s("app"),
                mode: "agent (mcp)".into(),
                install: false,
                no_network: false,
            },
        );
        let mut sess = match started {
            Ok(x) => x,
            Err(e) => {
                drop(st);
                lock(&self.slots).retain(|x| !Arc::ptr_eq(x, &slot));
                return Err(e);
            }
        };
        *lock(&slot.device) = (sess.meta.device_id.clone(), sess.meta.device.clone());
        sess.quiet = true;
        let others = {
            let slots = lock(&self.slots);
            let o: Vec<Arc<Slot>> = slots.iter().filter(|x| !Arc::ptr_eq(x, &slot)).cloned().collect();
            Self::active(&o)
        };
        let mut msg = format!(
            "Session started: {}\nSession id: {}{}\nDevice: {} ({}, {})\nApp: {}\nAPI capture: {}\n",
            sess.dir.display(),
            slot.id,
            if others.is_empty() {
                String::new()
            } else {
                format!(" (other sessions are active: {others}. Pass session: \"{}\" to every call of this test.)", slot.id)
            },
            sess.meta.device,
            sess.meta.os_version,
            sess.meta.platform,
            sess.app,
            sess.net.mode
        );
        for n in sess.meta.notes.iter().chain(&sess.cfg.unknown) {
            msg.push_str(&format!("Note: {n}\n"));
        }
        // Saved test cases for what is being tested: replaying them takes seconds, driving step by step minutes.
        let what = format!("{} {}", s("name").unwrap_or_default(), s("feature").unwrap_or_default());
        let saved = crate::flow::matching(&sess.cfg.resolve(&sess.cfg.flows.dir), &what);
        if !saved.is_empty() {
            msg.push_str("Saved test cases that may cover this. Replaying them takes seconds and needs no AI between steps:\n");
            let mut paths = vec![];
            for (p, title) in saved.iter().take(8) {
                let shown = p.strip_prefix(&sess.cfg.root).unwrap_or(p).display().to_string();
                msg.push_str(&format!("- {shown}{}\n", if title.is_empty() { String::new() } else { format!(": {title}") }));
                paths.push(shown);
            }
            msg.push_str(&format!(
                "Run the ones that fit in one call, e.g. graphene_run_flow {}, then graphene_finish and evaluate each test case's result file. Drive by hand only what they do not cover.\n",
                json!({ "paths": paths })
            ));
        }
        if args.get("launch").and_then(Value::as_bool).unwrap_or(true) {
            let out = sess.perform(&Action::Launch { clear_state: args.get("clear_state").and_then(Value::as_bool).unwrap_or(false) });
            if let Some(e) = out.error {
                // (Kept, the session would hold the device, and nobody would know that there is one to finish.)
                if sess.unreachable.is_some() {
                    sess.discard();
                    drop(st);
                    lock(&self.slots).retain(|x| !Arc::ptr_eq(x, &slot));
                    bail!("{e}\nNo session was started, and the device is free. Put that right, then call graphene_start again.");
                }
                msg.push_str(&format!("Launch failed: {e}\n"));
            }
        }
        st.session = Some(sess);
        st.seen_findings = 0;
        drop(st);
        Ok((slot, msg))
    }

    fn new_findings_text(st: &mut State) -> String {
        let State { session, seen_findings } = st;
        let Some(s) = session else { return String::new() };
        let items = &s.findings.items[(*seen_findings).min(s.findings.items.len())..];
        *seen_findings = s.findings.items.len();
        if items.is_empty() {
            return String::new();
        }
        let mut t = String::from("\nNew findings:\n");
        for f in items {
            t.push_str(&format!("- {} [{}|{}|{}] {}\n", f.id, f.severity.as_str(), f.category.as_str(), f.owner.as_str(), f.title));
        }
        t
    }

    fn screen_content(st: &mut State, with_shot: bool) -> Result<Vec<Value>> {
        let s = st.session.as_mut().context(FINISHED)?;
        let text = s.describe_screen()?;
        let mut content = vec![json!({"type": "text", "text": text})];
        if with_shot {
            if let Ok(png) = s.screenshot_png() {
                if let Ok(small) = crate::evidence::jpeg_for_llm(&png) {
                    content.push(
                        json!({"type": "image", "mimeType": "image/jpeg", "data": base64::engine::general_purpose::STANDARD.encode(small)}),
                    );
                }
            }
        }
        let nf = Self::new_findings_text(st);
        if !nf.is_empty() {
            content.push(json!({"type": "text", "text": nf}));
        }
        Ok(content)
    }

    fn selector(args: &Value) -> Option<Selector> {
        if let Some(n) = args.get("element").and_then(Value::as_i64).filter(|n| *n >= 0) {
            return Some(Selector { element: Some(n as usize), ..Default::default() });
        }
        args.get("target").and_then(Value::as_str).filter(|t| !t.is_empty()).map(Selector::any)
    }

    fn summary(s: &Session) -> String {
        let mut t = format!(
            "Run folder: {}\nStatus so far: {} steps, {} failed, {} findings\n",
            s.dir.display(),
            s.steps.len(),
            s.steps.iter().filter(|x| x.status == crate::session::StepStatus::Failed).count(),
            s.findings.items.len()
        );
        for f in s.findings.sorted() {
            t.push_str(&format!("- {} [{}|{}|{}] {}\n", f.id, f.severity.as_str(), f.category.as_str(), f.owner.as_str(), f.title));
        }
        t
    }

    fn call(&self, name: &str, args: &Value) -> Result<Vec<Value>> {
        let text = |t: String| Ok(vec![json!({"type": "text", "text": t})]);
        let s_arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        if SESSION_TOOLS.contains(&name) {
            let slot = self.slot(args, name != "graphene_finish")?;
            let mut st = lock(&slot.state);
            return self.session_call(&slot, &mut st, name, args);
        }
        match name {
            "graphene_devices" => {
                let d = device::list_devices();
                let slots = lock(&self.slots);
                text(if d.is_empty() {
                    "No devices found. Start an emulator or boot a simulator.".into()
                } else if slots.is_empty() {
                    serde_json::to_string_pretty(&crate::claim::with_holders(&d))?
                } else {
                    format!(
                        "{}\nSessions of this server: {}",
                        serde_json::to_string_pretty(&crate::claim::with_holders(&d))?,
                        Self::active(&slots)
                    )
                })
            }
            "graphene_start" => {
                let ended = self.end_implicit().unwrap_or_default();
                let (slot, msg) = self.start(args)?;
                let msg = msg + &ended;
                let mut c = vec![json!({"type": "text", "text": msg})];
                c.extend(Self::screen_content(&mut lock(&slot.state), false)?);
                Ok(c)
            }
            "graphene_report" => {
                let feature = args.get("feature").and_then(Value::as_str);
                let dir = match s_arg("run_dir") {
                    Some(d) => PathBuf::from(d),
                    None => crate::report::latest_run(&self.cfg, feature)?,
                };
                let data = crate::session::RunData::load(&dir)?;
                let out = s_arg("out").map(PathBuf::from);
                let sections = args
                    .get("sections")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
                let cfg = crate::report::with_doc(
                    &self.cfg,
                    &crate::report::DocOptions {
                        markdown: args.get("doc").and_then(Value::as_str),
                        title: args.get("title").and_then(Value::as_str),
                        sections,
                    },
                );
                let p = crate::report::build(&cfg, crate::report::ReportInput { data: &data, run_dir: &dir, feature }, out.as_deref())?;
                text(format!("PDF written: {}", p.display()))
            }
            "graphene_run_suite" => {
                if !lock(&self.slots).is_empty() {
                    bail!("a session is active: call graphene_finish first, then graphene_run_suite");
                }
                let path = s_arg("path").unwrap_or_else(|| self.cfg.flows.dir.clone());
                let mut cmd = std::process::Command::new(std::env::current_exe()?);
                cmd.current_dir(&self.cfg.root).args(["run", &path, "--split", "--json"]);
                for (flag, key) in [("-d", "devices"), ("-p", "platform"), ("--feature", "feature")] {
                    if let Some(v) = s_arg(key) {
                        cmd.args([flag, &v]);
                    }
                }
                if args.get("pdf").and_then(Value::as_bool).unwrap_or(false) {
                    cmd.arg("--pdf");
                }
                let out = cmd.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).output()?;
                let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) else {
                    let err = String::from_utf8_lossy(&out.stderr);
                    bail!("the suite did not finish: {}", crate::util::short(err.trim().lines().last().unwrap_or("no output"), 400));
                };
                let g = |k: &str| v.get(k).map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).unwrap_or_default();
                let mut msg = format!("Suite {}: {}\nRun folder: {}\n", path, g("status").to_uppercase(), g("run_dir"));
                if let Some(devs) = v.get("devices").and_then(Value::as_array) {
                    for d in devs {
                        msg.push_str(&format!(
                            "  {} ({}): {}, {} findings\n",
                            d["device"].as_str().unwrap_or(""),
                            d["platform"].as_str().unwrap_or(""),
                            d["status"].as_str().unwrap_or(""),
                            d["findings"]
                        ));
                    }
                } else if let Some(fs) = v.get("findings").and_then(Value::as_array) {
                    msg.push_str(&format!("{} findings\n", fs.len()));
                }
                if let Some(st) = v.get("stuck").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                    msg.push_str(&format!(
                        "{} flow step(s) could not find their element (listed in the analysis below with what was on screen)\n",
                        st.len()
                    ));
                }
                if let Some(p) = v.get("pdf").and_then(Value::as_str) {
                    msg.push_str(&format!("PDF: {p}\n"));
                }
                if let Some(b) = v.get("workbook").and_then(Value::as_str) {
                    msg.push_str(&format!("Results workbook: {b}\n"));
                }
                if let Some(a) = v.get("analysis").and_then(Value::as_str) {
                    msg.push_str(&format!("\n{a}"));
                }
                text(msg)
            }
            "graphene_results" => {
                let dir = match s_arg("run_dir") {
                    Some(d) => PathBuf::from(d),
                    None => crate::report::latest_run(&self.cfg, None)?,
                };
                crate::flowreport::ensure(&self.cfg, &dir);
                text(match (s_arg("finding"), s_arg("flow")) {
                    (_, Some(which)) => std::fs::read_to_string(crate::flowreport::find(&dir, &which)?.0)?,
                    (Some(id), None) => crate::analysis::finding_text(&dir, &id)?,
                    (None, None) => crate::analysis::run_text(&dir)?,
                })
            }
            "graphene_coverage" => text(crate::coverage::of(&self.cfg, s_arg("feature").as_deref())?.markdown()),
            "graphene_verify" => {
                if !lock(&self.slots).is_empty() {
                    bail!("a session is active: call graphene_finish first, then graphene_verify");
                }
                let id = s_arg("finding").context("finding is required")?;
                let dir = match s_arg("run_dir") {
                    Some(d) => PathBuf::from(d),
                    None => crate::report::latest_run(&self.cfg, None)?,
                };
                let o = crate::verify::verify(&self.cfg, &dir, &id, StartOptions { device: s_arg("device"), ..Default::default() })?;
                text(format!("{}\nStatus: {}\nVerification run: {}", o.message, o.status, o.run_dir.display()))
            }
            "graphene_publish" => {
                let targets: Vec<String> = args
                    .get("targets")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();
                if targets.is_empty() {
                    bail!("targets is required (github, jira, slack)");
                }
                let dir = match s_arg("run_dir") {
                    Some(d) => PathBuf::from(d),
                    None => crate::report::latest_run(&self.cfg, None)?,
                };
                let dry = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
                text(crate::publish::publish(&self.cfg, &targets, &dir, s_arg("min_severity").as_deref(), dry)?)
            }
            o => bail!("unknown tool {o}"),
        }
    }

    fn session_call(&self, slot: &Arc<Slot>, st: &mut State, name: &str, args: &Value) -> Result<Vec<Value>> {
        let text = |t: String| Ok(vec![json!({"type": "text", "text": t})]);
        let s_arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        match name {
            "graphene_screen" => Self::screen_content(st, args.get("screenshot").and_then(Value::as_bool).unwrap_or(false)),
            "graphene_act" => {
                let act = s_arg("action").context("action is required")?;
                let raw = s_arg("text").unwrap_or_default();
                // Stop before recording a step: a missing PIN is a setup problem, not an app issue.
                if let Some(name) = crate::util::missing_vars(&raw, &Default::default()).first() {
                    bail!("{}", crate::util::missing_var_help(name));
                }
                // `${VAR}` comes from graphene's environment, so secrets never pass through the conversation.
                let secret = args.get("secret").and_then(Value::as_bool).unwrap_or(false) || crate::util::mentions_secret_var(&raw);
                let txt = crate::util::expand_vars(&raw, &Default::default());
                let sel = Self::selector(args);
                let dir = s_arg("direction").unwrap_or_else(|| "down".into());
                let need = |sel: Option<Selector>| sel.context("element or target is required for this action");
                let action = match act.as_str() {
                    "tap" => Action::Tap(need(sel)?),
                    "long_press" => Action::LongPress(need(sel)?),
                    "hover" => Action::Hover(need(sel)?),
                    "type" => Action::Input {
                        clear: args.get("clear").and_then(Value::as_bool).unwrap_or(sel.is_some()),
                        target: sel,
                        text: txt,
                        enter: false,
                        secret,
                        given: Some(raw.clone()).filter(|t| t.contains("${")),
                    },
                    "keypad" => Action::Keypad { keys: txt, submit: args.get("submit").and_then(Value::as_bool).unwrap_or(false) },
                    "scroll" => Action::Swipe(match dir.as_str() {
                        "up" => Dir::Down,
                        "left" => Dir::Right,
                        "right" => Dir::Left,
                        _ => Dir::Up,
                    }),
                    "swipe" => Action::Swipe(Dir::parse(&dir)?),
                    "scroll_to" => Action::ScrollTo {
                        target: sel.or_else(|| (!txt.is_empty()).then(|| Selector::any(&txt))).context("target required")?,
                        dir: if dir == "up" { Dir::Down } else { Dir::Up },
                        max: crate::flow::SCROLLS,
                    },
                    "back" => Action::Press(Key::Back),
                    "home" => Action::Press(Key::Home),
                    "enter" => Action::Press(Key::Enter),
                    "wait" => Action::Wait(txt.parse().unwrap_or(1000)),
                    "launch" => Action::Launch { clear_state: false },
                    "stop" => Action::Stop,
                    "open_link" => Action::OpenLink(txt),
                    "network" => Action::Network(match txt.strip_prefix("fail:") {
                        Some(rest) => {
                            let (part, status) = rest.rsplit_once(':').filter(|(_, s)| s.parse::<u16>().is_ok()).unwrap_or((rest, "500"));
                            crate::network::Condition::Fail(crate::network::Answer {
                                url_contains: part.into(),
                                status: status.parse().unwrap_or(500),
                                body: None,
                            })
                        }
                        None => crate::flow::parse_condition(&serde_yaml::Value::String(txt.clone()), std::path::Path::new(""))?,
                    }),
                    "device" => Action::Device(crate::flow::preset(&txt)?),
                    o => bail!("unknown action {o}"),
                };
                let s = st.session.as_mut().context(FINISHED)?;
                let label = match (&sel_label(s, args), &action) {
                    (Some(l), Action::Tap(_)) => Some(format!("Tap \"{l}\"")),
                    (Some(l), Action::LongPress(_)) => Some(format!("Long-press \"{l}\"")),
                    (Some(l), Action::Input { text, secret, .. }) => {
                        let shown = if *secret { crate::flow::MASK.to_string() } else { crate::util::truncate(text, 40) };
                        Some(format!("Type \"{shown}\" into \"{l}\""))
                    }
                    _ => None,
                };
                if !raw.is_empty() {
                    s.record_text = Some(raw.clone());
                }
                s.by_hand = true;
                let out = s.perform_labeled(&action, label);
                s.by_hand = false;
                let healed = if out.ok && matches!(action, Action::Tap(_) | Action::LongPress(_) | Action::Input { target: Some(_), .. }) {
                    s.apply_pending_heal()
                } else {
                    None
                };
                // A picture only when something went wrong, or when asked for. The layout checks (small targets,
                // cut-off text) flag most new screens: sending a picture each time would make every turn slower,
                // so those come back as text, and the agent asks for a screenshot when it wants to judge one.
                let serious = out.new_findings.iter().any(|id| {
                    s.findings.items.iter().any(|f| {
                        &f.id == id
                            && (f.severity <= crate::findings::Severity::High
                                || !matches!(f.category, crate::findings::Category::Ui | crate::findings::Category::Accessibility))
                    })
                });
                let shot = args.get("screenshot").and_then(Value::as_bool).unwrap_or(!out.ok || serious);
                let mut c = vec![
                    json!({"type": "text", "text": format!("Step {}: {} → {}{}{}", out.index, out.action, if out.ok { "ok" } else { "FAILED" }, out.error.map(|e| format!("\n{e}{}", if out.new_findings.is_empty() { "\n(Not recorded as an issue. If the app should have it, report it with graphene_report_issue.)" } else { "" })).unwrap_or_default(), healed.map(|h| format!("\n{h}. Continue the flow with graphene_run_flow and from_step set to the next step.")).unwrap_or_default())}),
                ];
                c.extend(Self::screen_content(st, shot)?);
                Ok(c)
            }
            "graphene_assert" => {
                let action = if let Some(u) = s_arg("api_url_contains") {
                    Action::ExpectApi {
                        url_contains: u,
                        method: None,
                        status: args.get("api_status").and_then(Value::as_u64).map(|x| x as u16),
                        timeout: args.get("timeout_ms").and_then(Value::as_u64),
                    }
                } else {
                    let target = Self::selector(args).context("target or element required")?;
                    let timeout = args.get("timeout_ms").and_then(Value::as_u64);
                    if args.get("visible").and_then(Value::as_bool).unwrap_or(true) {
                        Action::AssertVisible { target, timeout: timeout.or(Some(5000)) }
                    } else {
                        Action::AssertNotVisible { target, timeout: timeout.or(Some(3000)) }
                    }
                };
                let s = st.session.as_mut().context(FINISHED)?;
                let out = s.perform(&action);
                let nf = Self::new_findings_text(st);
                text(format!(
                    "{} → {}{}{}",
                    out.action,
                    if out.ok { "PASSED" } else { "FAILED" },
                    out.error.map(|e| format!("\n{e}")).unwrap_or_default(),
                    nf
                ))
            }
            "graphene_report_issue" => {
                let s = st.session.as_mut().context(FINISHED)?;
                let id = s.report_issue(
                    &s_arg("title").unwrap_or_default(),
                    &s_arg("description").unwrap_or_default(),
                    &s_arg("severity").unwrap_or_else(|| "medium".into()),
                    &s_arg("category").unwrap_or_else(|| "functional".into()),
                    &s_arg("owner").unwrap_or_else(|| "client".into()),
                );
                let detail = id.as_ref().and_then(|id| s.findings.items.iter().find(|f| &f.id == id)).map(|f| {
                    if let Some(b) = &f.backend {
                        format!("Backend logs attached: {} / {}", b.request_file, b.response_file)
                    } else if f.fix_prompt.is_some() {
                        format!("Fix prompt ready: graphene_results {{finding: \"{}\"}}", f.id)
                    } else {
                        String::new()
                    }
                });
                st.seen_findings = st.session.as_ref().map_or(0, |s| s.findings.items.len());
                text(match id {
                    Some(id) => format!("Recorded {id}. {}", detail.unwrap_or_default()),
                    None => "Already recorded (duplicate).".into(),
                })
            }
            "graphene_network" => {
                let failed_only = args.get("failed_only").and_then(Value::as_bool).unwrap_or(true);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let s = st.session.as_mut().context(FINISHED)?;
                let all = s.net.all();
                let mut lines: Vec<String> = all
                    .iter()
                    .rev()
                    .filter(|e| !failed_only || e.status == 0 || e.status >= 400 || crate::network::diagnose::diagnose(e).body_error)
                    .take(limit)
                    .map(|e| {
                        let e = crate::network::redact::clean(e, &s.cfg.network);
                        let why = crate::network::diagnose::diagnose(&e).explain();
                        format!(
                            "{} {} → {} ({} ms){}{}",
                            e.method,
                            e.url,
                            if e.status == 0 { "no response".to_string() } else { e.status.to_string() },
                            e.duration_ms,
                            e.error.as_ref().map(|x| format!(" {x}")).unwrap_or_default(),
                            if why.is_empty() { String::new() } else { format!("\n    {}", why.replace('\n', "\n    ")) }
                        )
                    })
                    .collect();
                lines.reverse();
                text(format!("API capture: {} — {} calls captured\n{}", s.net.mode, all.len(), lines.join("\n")))
            }
            "graphene_test_scenario" => {
                let scen = s_arg("scenario").context("scenario is required")?;
                let name =
                    s_arg("name").unwrap_or_else(|| crate::util::short(scenario::masked(&scen).lines().next().unwrap_or("scenario"), 48));
                let feature = s_arg("feature");
                let builtin = args.get("use_builtin_ai").and_then(Value::as_bool).unwrap_or(false);
                let compiled = scenario::compile(&scen);
                let s = st.session.as_mut().context(FINISHED)?;
                if compiled.complete() || builtin {
                    let r = runner::run_scenario(s, &name, feature, &scen, false)?;
                    let sum = Self::summary(s);
                    let mut c = vec![
                        json!({"type": "text", "text": format!("Scenario \"{}\" {} ({} mode, {} steps){}\n\n{sum}", r.name, if r.passed { "PASSED" } else { "FAILED" }, r.mode, r.steps, r.failed_step.map(|f| format!("\nFailed at: {f}")).unwrap_or_default())}),
                    ];
                    c.extend(Self::screen_content(st, !r.passed)?);
                    return Ok(c);
                }
                // Run the clear steps before the first one that needs interpretation now: the AI only drives the rest.
                let lead: Vec<Action> = compiled.clauses.iter().map_while(|c| c.action.clone()).collect();
                if lead.is_empty() {
                    s.set_flow(Some(name.clone()), feature);
                    return text(format!(
                        "This scenario needs interpretation, so drive it yourself (you are the tester):\n\n{}\n\nFor each step: call graphene_screen, choose the element number, call graphene_act; verify expected results with graphene_assert; report defects with graphene_report_issue. Call graphene_finish when done.",
                        compiled.plan()
                    ));
                }
                let mut steps = runner::with_values(s, lead.clone())?;
                if !matches!(steps.first(), Some(Action::Launch { .. })) {
                    steps.insert(0, Action::Launch { clear_state: false });
                }
                let r = runner::run_flow(s, &flow::Flow { name: name.clone(), feature, steps, ..Default::default() });
                let rest: Vec<String> = compiled.plan().lines().skip(lead.len()).map(str::to_string).collect();
                let msg = if r.passed {
                    format!(
                        "Ran steps 1-{} without AI (passed). Drive the rest yourself (you are the tester), starting from the screen below:\n\n{}\n\nFor each step: choose the element number, call graphene_act; verify expected results with graphene_assert; report defects with graphene_report_issue. Call graphene_finish when done.",
                        lead.len(),
                        rest.join("\n")
                    )
                } else {
                    format!(
                        "Ran the clear steps first and one failed: {}. Look at the screen below: report it if it is a bug, or redo the step with graphene_act. Then drive the rest:\n\n{}",
                        r.failed_step.unwrap_or_default(),
                        rest.join("\n")
                    )
                };
                let mut c = vec![json!({"type": "text", "text": msg})];
                c.extend(Self::screen_content(st, !r.passed)?);
                Ok(c)
            }
            "graphene_run_flow" => {
                let s = st.session.as_mut().context(FINISHED)?;
                let from = args.get("from_step").and_then(Value::as_u64).unwrap_or(1).max(1) as usize - 1;
                let healed_before = s.heals.len();
                let stuck_before = s.meta.stuck.len();
                s.pending_heal = None;
                let mut results = vec![];
                if let Some(y) = s_arg("yaml") {
                    let f = flow::parse_flow(&y, None)?;
                    results.push(runner::run_flow_from(s, &f, from));
                } else {
                    let mut paths: Vec<PathBuf> = s_arg("path").map(PathBuf::from).into_iter().collect();
                    if let Some(list) = args.get("paths").and_then(Value::as_array) {
                        paths.extend(list.iter().filter_map(Value::as_str).map(PathBuf::from));
                    }
                    if paths.is_empty() {
                        bail!("path, paths or yaml required");
                    }
                    // Relative to the project when graphene was started somewhere else.
                    let paths: Vec<PathBuf> =
                        paths.into_iter().map(|p| if p.exists() { p } else { s.cfg.resolve(&p.to_string_lossy()) }).collect();
                    let files = flow::collect_files(&paths);
                    flow::check_files(&files)?;
                    if from > 0 && files.len() > 1 {
                        bail!("from_step continues one flow: give the path of that flow only");
                    }
                    for file in files {
                        results.push(runner::run_file_from(s, &file, false, from)?);
                    }
                }
                let lines: Vec<String> = results
                    .iter()
                    .map(|r| {
                        format!(
                            "{} {} ({} steps){}",
                            if r.passed { "✓" } else { "✗" },
                            r.name,
                            r.steps,
                            r.failed_step.as_ref().map(|f| format!(" — failed at: {f}")).unwrap_or_default()
                        )
                    })
                    .collect();
                let sum = Self::summary(s);
                let mut extra = String::new();
                for h in &s.heals[healed_before..] {
                    extra.push_str(&format!("\n↻ {h}"));
                }
                let stuck = &s.meta.stuck[stuck_before.min(s.meta.stuck.len())..];
                if stuck.len() > 1 {
                    extra.push_str(&format!(
                        "\n\n{} steps could not find their element; the other flows still ran. Repair them in one go after this call: each is listed in the analysis graphene_finish returns, with the elements that were on screen, so edit the step in its file, then run just those files again.",
                        stuck.len()
                    ));
                    for st in stuck {
                        extra.push_str(&format!("\n  ✗ {} step {}: {} (screen \"{}\")", st.file, st.step, st.action, st.screen));
                    }
                }
                if let Some((path, idx, desc, _)) = &s.pending_heal {
                    extra.push_str(&format!(
                        "\n\nStep {} of {} ({desc}) could not be found, even by a close match. If the app changed (a renamed or moved control), do that step yourself with graphene_act on the right element: graphene then updates the flow file with it. Then continue with graphene_run_flow {{path: \"{}\", from_step: {}}}. If the control is really missing, it is a bug: leave the flow as it is.",
                        idx + 1,
                        path.display(),
                        path.display(),
                        idx + 2
                    ));
                }
                text(format!("{}{extra}\n\n{sum}", lines.join("\n")))
            }
            "graphene_explore" => {
                let s = st.session.as_mut().context(FINISHED)?;
                let focus: Vec<String> = args
                    .get("focus")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let r = crate::explore::explore(
                    s,
                    crate::explore::ExploreOptions {
                        max_actions: args
                            .get("max_actions")
                            .and_then(Value::as_u64)
                            .map(|x| x as usize)
                            .unwrap_or(s.cfg.explore.max_actions),
                        max_depth: s.cfg.explore.max_depth,
                        max_minutes: args.get("minutes").and_then(Value::as_u64).unwrap_or(s.cfg.explore.max_minutes),
                        focus,
                    },
                );
                let sum = Self::summary(s);
                let map = r.map_file.as_ref().map(|p| format!("\nScreen map: {p}")).unwrap_or_default();
                text(format!("Explored {} screens with {} actions ({}).{map}\n\n{sum}", r.screens, r.actions, r.stopped_because))
            }
            "graphene_finish" => {
                let mut s = st.session.take().context(FINISHED)?;
                if args.get("save_flow").and_then(Value::as_bool) == Some(false) {
                    s.record = false;
                    s.cfg.flows.record = false;
                }
                let data = s.finish();
                // The device is free again once its settings are put back.
                lock(&self.slots).retain(|x| !Arc::ptr_eq(x, slot));
                let data = data?;
                let mut msg = format!("Finished: {}\nStatus: {}\nFindings: {}\n", data.meta.dir, data.meta.status, data.findings.len());
                for f in s.findings.sorted() {
                    msg.push_str(&format!(
                        "- {} [{}|{}] {}{}{}\n",
                        f.id,
                        f.severity.as_str(),
                        f.owner.as_str(),
                        f.title,
                        if f.regression { " (REGRESSION: this step passed in the previous run)" } else { "" },
                        f.backend
                            .as_ref()
                            .filter(|_| f.owner == crate::findings::Owner::Backend)
                            .map(|b| format!(" (logs: {})", b.request_file))
                            .or(f.fix_prompt.as_ref().map(|_| " (fix prompt: graphene_results {finding})".to_string()))
                            .unwrap_or_default()
                    ));
                }
                if let Some(c) = crate::compare::load(&s.dir) {
                    msg.push_str(&format!("\n{}\n", c.headline()));
                }
                if !data.meta.stuck.is_empty() {
                    msg.push_str(&format!(
                        "\n{} flow step(s) could not find their element: repair them from the analysis below.\n",
                        data.meta.stuck.len()
                    ));
                }
                if let Some(b) = crate::workbook::path(&self.cfg) {
                    msg.push_str(&format!("\nResults workbook (every run, for people): {}\n", b.display()));
                }
                if !data.findings.is_empty() || !data.meta.stuck.is_empty() {
                    msg.push_str(&format!("\n{}", crate::analysis::render(&data, crate::compare::load(&s.dir).as_ref())));
                }
                msg.push_str(&crate::analysis::timings(&data, &crate::compare::load_api(&s.dir)));
                msg.push_str(&crate::analysis::files_section(&s.dir));
                if args.get("pdf").and_then(Value::as_bool).unwrap_or(false) {
                    let p = crate::report::build(
                        &self.cfg,
                        crate::report::ReportInput { data: &data, run_dir: &s.dir, feature: args.get("feature").and_then(Value::as_str) },
                        None,
                    )?;
                    msg.push_str(&format!("PDF: {}\n", p.display()));
                }
                if let Some(f) = &s.saved_flow {
                    msg.push_str(&format!(
                        "\nSaved this session as a replayable flow: {}\nNext time run it with graphene_run_flow {{path: \"{}\"}} (no AI needed; graphene heals steps whose element changed).\n",
                        f.display(),
                        f.display()
                    ));
                } else if let Some(n) = data.meta.notes.iter().find(|n| n.contains("recorded-flow.yaml")) {
                    msg.push_str(&format!("\n{n}\n"));
                }
                text(msg)
            }
            o => bail!("unknown tool {o}"),
        }
    }

    fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result: Result<Value, (i64, String)> = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
                "capabilities": {"tools": {"listChanged": false}, "prompts": {"listChanged": false}},
                "serverInfo": {"name": "graphene", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "prompts/list" => Ok(json!({"prompts": prompts()})),
            "prompts/get" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                match prompt_text(name, params.get("arguments").unwrap_or(&Value::Null)) {
                    Some(t) => Ok(json!({"messages": [{"role": "user", "content": {"type": "text", "text": t}}]})),
                    None => Err((-32602, format!("unknown prompt {name}"))),
                }
            }
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match self.call(&name, &args) {
                    Ok(content) => Ok(json!({"content": content, "isError": false})),
                    Err(e) => Ok(json!({"content": [{"type": "text", "text": format!("Error: {e:#}")}], "isError": true})),
                }
            }
            m if m.starts_with("notifications/") => return None,
            m => Err((-32601, format!("method not found: {m}"))),
        };
        let id = id?;
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        })
    }
}

fn sel_label(s: &Session, args: &Value) -> Option<String> {
    if let Some(n) = args.get("element").and_then(Value::as_i64).filter(|n| *n >= 0) {
        return s.listing.get(n as usize).map(|e| crate::util::short(&e.label(), 40));
    }
    None
}

pub fn serve(cfg: Config) -> Result<()> {
    let server = Arc::new(Server::new(cfg));
    let stdout = Arc::new(Mutex::new(std::io::stdout()));
    let write = |out: &Mutex<std::io::Stdout>, v: &Value| {
        let mut o = lock(out);
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    };
    let mut calls = vec![];
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                write(&stdout, &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}}));
                continue;
            }
        };
        // Tool calls run on their own threads, so agents driving different sessions do not wait for each other
        // (calls to one session still run one at a time). Replies go out as each finishes, matched by id.
        if msg.get("method").and_then(Value::as_str) == Some("tools/call") {
            let (server, stdout) = (server.clone(), stdout.clone());
            calls.push(std::thread::spawn(move || {
                // (A call that panics answers with an error, and the other sessions go on: see `lock`.)
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| server.handle(&msg)))
                    .unwrap_or_else(|p| Some(panicked(&msg, p.as_ref())));
                if let Some(r) = r {
                    write(&stdout, &r);
                }
            }));
            calls.retain(|h| !h.is_finished());
            continue;
        }
        // Batches are allowed by older protocol revisions.
        let replies: Vec<Value> = match &msg {
            Value::Array(items) => items.iter().filter_map(|m| server.handle(m)).collect(),
            m => server.handle(m).into_iter().collect(),
        };
        for r in replies {
            write(&stdout, &r);
        }
    }
    for h in calls {
        let _ = h.join();
    }
    let slots = std::mem::take(&mut *lock(&server.slots));
    for slot in slots {
        if let Some(mut s) = lock(&slot.state).session.take() {
            let _ = s.finish();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_call_that_panics_is_answered_with_an_error() {
        let msg = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call"});
        let caught = std::panic::catch_unwind(|| panic!("index out of bounds")).unwrap_err();
        let r = panicked(&msg, caught.as_ref());
        assert_eq!((r["id"].clone(), r["error"]["code"].clone()), (json!(7), json!(-32603)));
        assert!(r["error"]["message"].as_str().unwrap().contains("index out of bounds"), "{r}");
        let owned = std::panic::catch_unwind(|| panic!("{} left", 3)).unwrap_err();
        assert!(panicked(&msg, owned.as_ref())["error"]["message"].as_str().unwrap().contains("3 left"));
    }
    use super::*;

    fn with_slots(ids: &[(&str, &str)]) -> Server {
        let server = Server::new(Config::default());
        for (i, (id, dev)) in ids.iter().enumerate() {
            lock(&server.slots).push(Arc::new(Slot {
                implicit: false,
                id: id.to_string(),
                device: Mutex::new((format!("udid-{i}"), dev.to_string())),
                state: Mutex::new(State::default()),
            }));
        }
        server
    }

    #[test]
    fn a_call_goes_to_the_session_it_names_or_the_only_one() {
        let one = with_slots(&[("s1", "iPhone Air")]);
        assert_eq!(one.slot(&json!({}), false).unwrap().id, "s1");

        let two = with_slots(&[("s1", "iPhone Air"), ("s2", "iPhone 17e")]);
        assert_eq!(two.slot(&json!({"session": "s2"}), false).unwrap().id, "s2");
        let e = two.slot(&json!({}), true).err().unwrap().to_string();
        assert!(e.contains("2 sessions are active (s1 on iPhone Air, s2 on iPhone 17e)"), "{e}");
        // A finished session is never restarted behind the agent's back.
        let e = two.slot(&json!({"session": "s3"}), true).err().unwrap().to_string();
        assert!(e.contains("session s3 is not active") && e.contains("Active: s1 on iPhone Air"), "{e}");
    }

    #[test]
    fn session_tools_take_a_session_id() {
        let tools = tools();
        for t in tools.as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            assert_eq!(t["inputSchema"]["properties"].get("session").is_some(), SESSION_TOOLS.contains(&name), "{name}");
        }
    }

    /// What an agent reads and does, on a phone made of data: the server's own words for it, and what was tapped.
    #[test]
    fn an_agent_reads_taps_checks_and_finishes() {
        use crate::session::fake::{Then, session};
        let shop: &[(&str, &[&str])] = &[
            ("shop", &["Corner shop", "[Tea]", "(Pay)", "<Password>", "12 items"]),
            ("cart", &["Your cart", "Total $15.50", "[Order]"]),
            ("home", &["Phone"]),
        ];
        let server = with_slots(&[("s1", "One"), ("s2", "Two")]);
        let mut phones = vec![];
        let mut folders = vec![];
        for (i, slot) in lock(&server.slots).iter().enumerate() {
            let (s, phone) = session(&format!("mcp-{i}"), shop, &[("Tea", Then::Show("cart", 20)), ("Order", Then::Crash(true))]);
            folders.push(s.cfg.root.clone());
            lock(&slot.state).session = Some(s);
            phones.push(phone);
        }
        let call = |session: &str, tool: &str, mut args: Value| -> (String, bool) {
            args["session"] = json!(session);
            let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
            let r = server.handle(&msg).unwrap();
            let parts = r["result"]["content"].as_array().unwrap_or_else(|| panic!("{r}")).clone();
            (parts.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"), r["result"]["isError"] == true)
        };
        let (screen, _) = call("s1", "graphene_screen", json!({}));
        assert!(["Tea", "Pay", "12 items"].iter().all(|t| screen.contains(t)), "{screen}");
        // By the number in the list, on the phone of its own session.
        let number: usize = screen
            .lines()
            .find(|l| l.contains("Tea"))
            .unwrap()
            .chars()
            .filter(char::is_ascii_digit)
            .take(1)
            .collect::<String>()
            .parse()
            .unwrap();
        let (said, _) = call("s1", "graphene_act", json!({"action": "tap", "element": number}));
        assert!(said.contains("→ ok") && said.contains("Total $15.50"), "{said}");
        assert_eq!((lock(&phones[0]).did.clone(), lock(&phones[1]).did.clone()), (vec!["tap Tea".to_string()], vec![]));
        for (target, visible, passed) in
            [("Total $15.50", true, true), ("Total $15", true, false), ("Tea", false, true), ("Order", false, false), ("5.50", true, false)]
        {
            let (said, _) = call("s1", "graphene_assert", json!({"target": target, "visible": visible, "timeout_ms": 200}));
            assert_eq!(said.contains("→ PASSED"), passed, "{target}, visible: {visible}: {said}");
            assert_ne!(said.contains("→ FAILED"), passed, "{said}");
        }
        // A crash is told in the answer to the step that made it.
        let (said, _) = call("s1", "graphene_act", json!({"action": "tap", "target": "Order"}));
        assert!(said.contains("FAILED") && said.contains("IllegalStateException"), "{said}");
        // The other session: what cannot be done is not done, and a password is not repeated.
        let (said, _) = call("s2", "graphene_act", json!({"action": "tap", "target": "Pay"}));
        assert!(said.contains("FAILED") && said.contains("disabled"), "{said}");
        let (said, _) = call("s2", "graphene_act", json!({"action": "type", "target": "Password", "text": "Tr0ub4dor"}));
        assert!(said.contains("→ ok") && !said.contains("Tr0ub4dor"), "{said}");
        assert!(lock(&phones[1]).did.contains(&"type Tr0ub4dor".to_string()));
        let (said, wrong) = call("s2", "graphene_act", json!({"action": "tap"}));
        assert!(wrong && said.contains("element or target is required"), "{said}");
        for f in folders {
            let _ = std::fs::remove_dir_all(f);
        }
    }

    #[test]
    fn a_call_on_a_finished_session_says_so() {
        let server = with_slots(&[("s1", "iPhone Air")]);
        let reply = server.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "graphene_screen", "arguments": {"session": "s1"}}}));
        let text = reply.unwrap()["result"]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("this session was finished"), "{text}");
    }
}
