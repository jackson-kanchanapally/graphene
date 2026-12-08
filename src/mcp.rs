//! MCP server over stdio (JSON-RPC 2.0, newline-delimited). Works with any
//! MCP-capable harness: Claude Code, Codex, OpenCode, Gemini CLI /
//! Antigravity, Cursor, Windsurf, VS Code, Zed…
//!
//! The harness's own model acts as the tester: it reads the screen, drives
//! actions, judges what it sees and reports issues, while graphine handles
//! evidence, crash/API/UI detection, triage, findings files and PDFs.

use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

use crate::config::Config;
use crate::device::{self, Key, Platform};
use crate::flow::{self, Action, Dir};
use crate::runner;
use crate::scenario;
use crate::session::{Session, StartOptions};
use crate::ui::Selector;

const INSTRUCTIONS: &str = "graphine tests Android/iOS apps on a real device or emulator/simulator. \
Typical use: graphine_start → (graphine_test_scenario for a described scenario | graphine_run_flow for YAML flows | graphine_explore for testing without test cases | graphine_screen + graphine_act + graphine_assert to drive manually) → graphine_finish (writes findings.md, fix prompts, backend logs, optional PDF). \
While driving manually, look at every screenshot critically and call graphine_report_issue for visual or functional defects graphine cannot detect itself. \
Elements are referenced by the numbers shown in the latest screen listing.";

pub struct Server {
    cfg: Config,
    session: Option<Session>,
    seen_findings: usize,
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": props, "required": required}
    })
}

fn tools() -> Value {
    json!([
        tool("graphine_devices", "List connected Android devices/emulators and booted iOS simulators/devices.", json!({}), &[]),
        tool(
            "graphine_start",
            "Start a test session (run folder, evidence, crash watch, API capture) and launch the app. Returns the first screen.",
            json!({
                "name": {"type": "string", "description": "Run name, e.g. 'Checkout regression'"},
                "feature": {"type": "string", "description": "Feature under test (used for findings and the PDF)"},
                "platform": {"type": "string", "enum": ["android", "ios"]},
                "device": {"type": "string", "description": "Device serial/UDID or name"},
                "app": {"type": "string", "description": "Package name / bundle id (default from graphine.yaml)"},
                "launch": {"type": "boolean", "description": "Launch the app (default true)"},
                "clear_state": {"type": "boolean", "description": "Clear app data before launch (Android)"}
            }),
            &[]
        ),
        tool(
            "graphine_screen",
            "Describe the current screen: numbered element list (use the numbers with graphine_act) plus a screenshot, and any new automatic findings.",
            json!({
                "screenshot": {"type": "boolean", "description": "Include a screenshot (default true)"}
            }),
            &[]
        ),
        tool(
            "graphine_act",
            "Perform one action as a recorded test step (screenshot evidence, crash/UI/API checks). Returns the result and the new screen.",
            json!({
                "action": {"type": "string", "enum": ["tap", "long_press", "type", "scroll", "scroll_to", "swipe", "back", "home", "enter", "wait", "launch", "stop", "open_link"]},
                "element": {"type": "integer", "description": "Element number from the latest screen listing"},
                "target": {"type": "string", "description": "Alternative to element: visible text, content description or resource id"},
                "text": {"type": "string", "description": "Text to type, URL for open_link, or milliseconds for wait"},
                "direction": {"type": "string", "enum": ["up", "down", "left", "right"], "description": "scroll: content direction to reveal (down = further down). swipe: finger direction."},
                "clear": {"type": "boolean", "description": "type: clear the field first (default true when element/target given)"},
                "screenshot": {"type": "boolean", "description": "Return a screenshot of the resulting screen (default true)"}
            }),
            &["action"]
        ),
        tool(
            "graphine_assert",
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
            "graphine_report_issue",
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
            "graphine_network",
            "Recent API calls captured during the session.",
            json!({
                "failed_only": {"type": "boolean", "description": "Only status 0/4xx/5xx (default true)"},
                "limit": {"type": "integer"}
            }),
            &[]
        ),
        tool(
            "graphine_test_scenario",
            "Test a scenario described in plain English. Clear steps run immediately (no AI needed). If some steps need interpretation, returns a plan so YOU drive them with graphine_screen/graphine_act/graphine_assert (or set use_builtin_ai to let graphine's own agent do it).",
            json!({
                "scenario": {"type": "string", "description": "e.g. 'Open the app, tap Sign in, enter \"qa@x.com\" into Email, enter \"secret\" into Password, tap Continue and verify \"Welcome\" is shown'"},
                "name": {"type": "string"},
                "feature": {"type": "string"},
                "use_builtin_ai": {"type": "boolean", "description": "Use graphine's built-in agent (needs ai config / ANTHROPIC_API_KEY)"}
            }),
            &["scenario"]
        ),
        tool(
            "graphine_run_flow",
            "Run YAML flow(s) (test cases) from a file/folder path or inline YAML.",
            json!({
                "path": {"type": "string"},
                "yaml": {"type": "string", "description": "Inline flow YAML (name, feature, steps)"}
            }),
            &[]
        ),
        tool(
            "graphine_explore",
            "Explore the app autonomously without test cases (taps through screens, fills inputs, finds crashes/UI/API issues).",
            json!({
                "max_actions": {"type": "integer"},
                "focus": {"type": "array", "items": {"type": "string"}, "description": "Keywords to prioritise, e.g. the feature name"},
                "minutes": {"type": "integer"}
            }),
            &[]
        ),
        tool(
            "graphine_finish",
            "Finish the session: write findings.md/json, fix prompts and backend logs; optionally build the PDF report.",
            json!({
                "pdf": {"type": "boolean", "description": "Build the PDF report (format from graphine.yaml report.pdf)"},
                "feature": {"type": "string", "description": "Limit the PDF to this feature"}
            }),
            &[]
        ),
        tool(
            "graphine_report",
            "Build a PDF report for an existing run folder.",
            json!({
                "run_dir": {"type": "string"},
                "feature": {"type": "string"},
                "out": {"type": "string"}
            }),
            &["run_dir"]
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
            "Use the graphine MCP tools to test this on the connected device:\n\n{}\n\n\
             1. graphine_start with a short name and the feature.\n\
             2. graphine_test_scenario with the scenario. If it returns a plan, drive each step with graphine_screen / graphine_act and verify outcomes with graphine_assert.\n\
             3. Inspect every screenshot critically; report anything wrong with graphine_report_issue (owner=backend only when an API failure explains it).\n\
             4. graphine_finish{}.\n\
             5. Summarise: pass/fail, issues by severity, which are backend (with log paths) and which have fix prompts.",
            a("scenario"),
            if a("pdf").starts_with('y') { " with pdf=true" } else { "" }
        )),
        "explore_app" => Some(format!(
            "Use graphine to test the app without test cases{}. Call graphine_start, then graphine_explore{}, then walk the key screens yourself with graphine_screen/graphine_act looking for visual and functional defects and report them with graphine_report_issue. Finish with graphine_finish and summarise the findings.",
            if a("focus").is_empty() { String::new() } else { format!(", focusing on {}", a("focus")) },
            if a("focus").is_empty() { String::new() } else { format!(" (focus: [\"{}\"])", a("focus")) }
        )),
        _ => None,
    }
}

impl Server {
    pub fn new(cfg: Config) -> Server {
        Server { cfg, session: None, seen_findings: 0 }
    }

    fn session(&mut self) -> Result<&mut Session> {
        if self.session.is_none() {
            self.start(&json!({"name": "mcp session"}))?;
        }
        Ok(self.session.as_mut().unwrap())
    }

    fn start(&mut self, args: &Value) -> Result<String> {
        if let Some(mut old) = self.session.take() {
            let _ = old.finish();
        }
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        let platform = s("platform").map(|p| p.parse::<Platform>()).transpose()?;
        let mut sess = Session::start(
            self.cfg.clone(),
            StartOptions {
                name: s("name").unwrap_or_else(|| "mcp session".into()),
                feature: s("feature"),
                platform,
                device: s("device"),
                app: s("app"),
                mode: "agent (mcp)".into(),
                install: false,
                no_network: false,
            },
        )?;
        sess.quiet = true;
        self.seen_findings = 0;
        let mut msg = format!(
            "Session started: {}\nDevice: {} ({}, {})\nApp: {}\nAPI capture: {}\n",
            sess.dir.display(),
            sess.meta.device,
            sess.meta.os_version,
            sess.meta.platform,
            sess.app,
            sess.net.mode
        );
        for n in &sess.meta.notes {
            msg.push_str(&format!("Note: {n}\n"));
        }
        if args.get("launch").and_then(Value::as_bool).unwrap_or(true) {
            let out = sess.perform(&Action::Launch { clear_state: args.get("clear_state").and_then(Value::as_bool).unwrap_or(false) });
            if let Some(e) = out.error {
                msg.push_str(&format!("Launch failed: {e}\n"));
            }
        }
        self.session = Some(sess);
        Ok(msg)
    }

    fn new_findings_text(&mut self) -> String {
        let Some(s) = &self.session else { return String::new() };
        let items = &s.findings.items[self.seen_findings.min(s.findings.items.len())..];
        self.seen_findings = s.findings.items.len();
        if items.is_empty() {
            return String::new();
        }
        let mut t = String::from("\nNew findings:\n");
        for f in items {
            t.push_str(&format!("- {} [{}|{}|{}] {}\n", f.id, f.severity.as_str(), f.category.as_str(), f.owner.as_str(), f.title));
        }
        t
    }

    fn screen_content(&mut self, with_shot: bool) -> Result<Vec<Value>> {
        let s = self.session()?;
        let text = s.describe_screen()?;
        let mut content = vec![json!({"type": "text", "text": text})];
        if with_shot {
            if let Ok(png) = s.screenshot_png() {
                if let Ok(small) = crate::evidence::png_for_llm(&png, 1280) {
                    content.push(
                        json!({"type": "image", "mimeType": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(small)}),
                    );
                }
            }
        }
        let nf = self.new_findings_text();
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

    fn call(&mut self, name: &str, args: &Value) -> Result<Vec<Value>> {
        let text = |t: String| Ok(vec![json!({"type": "text", "text": t})]);
        let s_arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        match name {
            "graphine_devices" => {
                let d = device::list_devices();
                text(if d.is_empty() {
                    "No devices found. Start an emulator or boot a simulator.".into()
                } else {
                    serde_json::to_string_pretty(&d)?
                })
            }
            "graphine_start" => {
                let msg = self.start(args)?;
                let mut c = vec![json!({"type": "text", "text": msg})];
                c.extend(self.screen_content(true)?);
                Ok(c)
            }
            "graphine_screen" => self.screen_content(args.get("screenshot").and_then(Value::as_bool).unwrap_or(true)),
            "graphine_act" => {
                let act = s_arg("action").context("action is required")?;
                let txt = s_arg("text").unwrap_or_default();
                let sel = Self::selector(args);
                let dir = s_arg("direction").unwrap_or_else(|| "down".into());
                let need = |sel: Option<Selector>| sel.context("element or target is required for this action");
                let action = match act.as_str() {
                    "tap" => Action::Tap(need(sel)?),
                    "long_press" => Action::LongPress(need(sel)?),
                    "type" => Action::Input {
                        clear: args.get("clear").and_then(Value::as_bool).unwrap_or(sel.is_some()),
                        target: sel,
                        text: txt,
                        enter: false,
                    },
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
                        max: 10,
                    },
                    "back" => Action::Press(Key::Back),
                    "home" => Action::Press(Key::Home),
                    "enter" => Action::Press(Key::Enter),
                    "wait" => Action::Wait(txt.parse().unwrap_or(1000)),
                    "launch" => Action::Launch { clear_state: false },
                    "stop" => Action::Stop,
                    "open_link" => Action::OpenLink(txt),
                    o => bail!("unknown action {o}"),
                };
                let s = self.session()?;
                let label = match (&sel_label(s, args), &action) {
                    (Some(l), Action::Tap(_)) => Some(format!("Tap \"{l}\"")),
                    (Some(l), Action::LongPress(_)) => Some(format!("Long-press \"{l}\"")),
                    (Some(l), Action::Input { text, .. }) => Some(format!("Type \"{}\" into \"{l}\"", crate::util::truncate(text, 40))),
                    _ => None,
                };
                let out = s.perform_labeled(&action, label);
                let mut c = vec![
                    json!({"type": "text", "text": format!("Step {}: {} → {}{}", out.index, out.action, if out.ok { "ok" } else { "FAILED" }, out.error.map(|e| format!("\n{e}")).unwrap_or_default())}),
                ];
                c.extend(self.screen_content(args.get("screenshot").and_then(Value::as_bool).unwrap_or(true))?);
                Ok(c)
            }
            "graphine_assert" => {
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
                let s = self.session()?;
                let out = s.perform(&action);
                let nf = self.new_findings_text();
                text(format!(
                    "{} → {}{}{}",
                    out.action,
                    if out.ok { "PASSED" } else { "FAILED" },
                    out.error.map(|e| format!("\n{e}")).unwrap_or_default(),
                    nf
                ))
            }
            "graphine_report_issue" => {
                let s = self.session()?;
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
                    } else if let Some(p) = &f.fix_prompt_file {
                        format!("Fix prompt written: {p}")
                    } else {
                        String::new()
                    }
                });
                self.seen_findings = self.session()?.findings.items.len();
                text(match id {
                    Some(id) => format!("Recorded {id}. {}", detail.unwrap_or_default()),
                    None => "Already recorded (duplicate).".into(),
                })
            }
            "graphine_network" => {
                let failed_only = args.get("failed_only").and_then(Value::as_bool).unwrap_or(true);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let s = self.session()?;
                let all = s.net.all();
                let mut lines: Vec<String> = all
                    .iter()
                    .rev()
                    .filter(|e| !failed_only || e.status == 0 || e.status >= 400)
                    .take(limit)
                    .map(|e| {
                        format!(
                            "{} {} → {} ({} ms){}",
                            e.method,
                            e.url,
                            if e.status == 0 { "no response".to_string() } else { e.status.to_string() },
                            e.duration_ms,
                            e.error.as_ref().map(|x| format!(" {x}")).unwrap_or_default()
                        )
                    })
                    .collect();
                lines.reverse();
                text(format!("API capture: {} — {} calls captured\n{}", s.net.mode, all.len(), lines.join("\n")))
            }
            "graphine_test_scenario" => {
                let scen = s_arg("scenario").context("scenario is required")?;
                let name = s_arg("name").unwrap_or_else(|| crate::util::short(scen.lines().next().unwrap_or("scenario"), 48));
                let feature = s_arg("feature");
                let builtin = args.get("use_builtin_ai").and_then(Value::as_bool).unwrap_or(false);
                let compiled = scenario::compile(&scen);
                let s = self.session()?;
                if compiled.complete() || builtin {
                    let r = runner::run_scenario(s, &name, feature, &scen, false)?;
                    let sum = Self::summary(s);
                    let mut c = vec![
                        json!({"type": "text", "text": format!("Scenario \"{}\" {} ({} mode, {} steps){}\n\n{sum}", r.name, if r.passed { "PASSED" } else { "FAILED" }, r.mode, r.steps, r.failed_step.map(|f| format!("\nFailed at: {f}")).unwrap_or_default())}),
                    ];
                    c.extend(self.screen_content(true)?);
                    return Ok(c);
                }
                s.set_flow(Some(name.clone()), feature);
                text(format!(
                    "This scenario needs interpretation, so drive it yourself (you are the tester):\n\n{}\n\nFor each step: call graphine_screen, choose the element number, call graphine_act; verify expected results with graphine_assert; report defects with graphine_report_issue. Call graphine_finish when done.",
                    compiled.plan()
                ))
            }
            "graphine_run_flow" => {
                let s = self.session()?;
                let mut results = vec![];
                if let Some(y) = s_arg("yaml") {
                    let f = flow::parse_flow(&y, None)?;
                    results.push(runner::run_flow(s, &f));
                } else {
                    let p = s_arg("path").context("path or yaml required")?;
                    for file in flow::collect_files(&[PathBuf::from(&p)]) {
                        results.push(runner::run_file(s, &file, false)?);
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
                text(format!("{}\n\n{sum}", lines.join("\n")))
            }
            "graphine_explore" => {
                let s = self.session()?;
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
                text(format!("Explored {} screens with {} actions ({}).\n\n{sum}", r.screens, r.actions, r.stopped_because))
            }
            "graphine_finish" => {
                let mut s = self.session.take().context("no active session")?;
                let data = s.finish()?;
                let mut msg = format!(
                    "Finished: {}\nStatus: {}\nFindings: {}\n  {}/findings.md\n",
                    data.meta.dir,
                    data.meta.status,
                    data.findings.len(),
                    data.meta.dir
                );
                for f in s.findings.sorted() {
                    msg.push_str(&format!(
                        "- {} [{}|{}] {}{}\n",
                        f.id,
                        f.severity.as_str(),
                        f.owner.as_str(),
                        f.title,
                        f.backend
                            .as_ref()
                            .filter(|_| f.owner == crate::findings::Owner::Backend)
                            .map(|b| format!(" (logs: {})", b.request_file))
                            .or(f.fix_prompt_file.as_ref().map(|p| format!(" (fix prompt: {p})")))
                            .unwrap_or_default()
                    ));
                }
                if args.get("pdf").and_then(Value::as_bool).unwrap_or(false) {
                    let p = crate::report::build(
                        &self.cfg,
                        crate::report::ReportInput { data: &data, run_dir: &s.dir, feature: args.get("feature").and_then(Value::as_str) },
                        None,
                    )?;
                    msg.push_str(&format!("PDF: {}\n", p.display()));
                }
                text(msg)
            }
            "graphine_report" => {
                let dir = PathBuf::from(s_arg("run_dir").context("run_dir required")?);
                let data = crate::session::RunData::load(&dir)?;
                let out = s_arg("out").map(PathBuf::from);
                let p = crate::report::build(
                    &self.cfg,
                    crate::report::ReportInput { data: &data, run_dir: &dir, feature: args.get("feature").and_then(Value::as_str) },
                    out.as_deref(),
                )?;
                text(format!("PDF written: {}", p.display()))
            }
            o => bail!("unknown tool {o}"),
        }
    }

    fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result: Result<Value, (i64, String)> = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
                "capabilities": {"tools": {"listChanged": false}, "prompts": {"listChanged": false}},
                "serverInfo": {"name": "graphine", "version": env!("CARGO_PKG_VERSION")},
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
    let mut server = Server::new(cfg);
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}});
                writeln!(stdout, "{err}")?;
                stdout.flush()?;
                continue;
            }
        };
        // Batches are allowed by older protocol revisions.
        let replies: Vec<Value> = match &msg {
            Value::Array(items) => items.iter().filter_map(|m| server.handle(m)).collect(),
            m => server.handle(m).into_iter().collect(),
        };
        for r in replies {
            writeln!(stdout, "{r}")?;
            stdout.flush()?;
        }
    }
    if let Some(mut s) = server.session.take() {
        let _ = s.finish();
    }
    Ok(())
}
