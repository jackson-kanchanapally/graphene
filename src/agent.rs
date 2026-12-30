//! Built-in AI test agent for scenarios the rule compiler can't map.
//!
//! Each turn it sends the scenario, progress so far, graphene's own findings
//! and the current screen (numbered elements + optional screenshot) to an
//! LLM, and gets back one action as schema-constrained JSON. Elements are
//! addressed by number, so no pixel-coordinate guessing is involved.
//!
//! Providers: Anthropic (default, `claude-opus-5-5`) or any OpenAI-compatible
//! endpoint (`ai.provider: openai`, `ai.base_url`) such as a local model.
//! When graphene runs under an AI harness over MCP, the harness's own model
//! plays this role instead and no API key is needed.

use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};

use crate::config::AiConfig;
use crate::flow::{Action, Dir};
use crate::session::Session;
use crate::ui::Selector;

const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
const ANTHROPIC_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

const SYSTEM: &str = "You are a meticulous QA engineer driving a real device or browser through the graphene test tool. \
Execute the test scenario faithfully, one action per turn, and verify every expected outcome it states. \
While doing so, watch for defects: wrong or missing text, broken layout, overlapping or cut-off elements, \
unexpected errors, wrong navigation, stuck loading, data that looks wrong. Report each distinct defect once with \
action=report_issue (owner=backend only when the evidence points to the server, e.g. a failing API call listed in \
graphene findings; otherwise client). Prefer element numbers from the listing for tap/type. \
Use assert_visible / assert_not_visible to check outcomes so they are recorded as evidence. \
If an action fails or has no effect, try a reasonable alternative once; if the scenario cannot proceed, finish with \
verdict=blocked. Finish with action=done and verdict pass or fail as soon as the scenario is complete. \
Never perform destructive actions (deleting accounts, purchases, logging out) unless the scenario asks for them.";

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "reasoning": {"type": "string", "description": "One or two sentences: what you see and why this action."},
            "action": {"type": "string", "enum": ["tap", "long_press", "hover", "type", "scroll", "scroll_to", "back", "home", "enter", "wait", "launch", "open_link", "assert_visible", "assert_not_visible", "report_issue", "done"]},
            "element": {"type": "integer", "description": "Element number from the listing, or -1."},
            "text": {"type": "string", "description": "Text to type, text to find (scroll_to/asserts), URL, or wait ms. Empty if unused."},
            "direction": {"type": "string", "enum": ["up", "down", "left", "right", "none"], "description": "For scroll: which way the content should move to reveal more (down = see content further down)."},
            "issue": {
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "description": {"type": "string"},
                    "severity": {"type": "string", "enum": ["critical", "high", "medium", "low"]},
                    "category": {"type": "string", "enum": ["functional", "ui", "accessibility", "api", "performance", "crash"]},
                    "owner": {"type": "string", "enum": ["client", "backend", "unknown"]}
                },
                "required": ["title", "description", "severity", "category", "owner"],
                "additionalProperties": false
            },
            "verdict": {"type": "string", "enum": ["in_progress", "pass", "fail", "blocked"]}
        },
        "required": ["reasoning", "action", "element", "text", "direction", "issue", "verdict"],
        "additionalProperties": false
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentResult {
    pub verdict: String,
    pub summary: String,
    pub steps: usize,
    pub issues_reported: Vec<String>,
}

pub fn configured(cfg: &AiConfig) -> bool {
    api_key(cfg).is_some() || (cfg.provider == "openai" && cfg.base_url.is_some())
}

fn api_key(cfg: &AiConfig) -> Option<(String, bool)> {
    // (credential, is_bearer)
    if let Some(var) = &cfg.api_key_env {
        return std::env::var(var).ok().filter(|v| !v.is_empty()).map(|v| (v, cfg.provider != "anthropic"));
    }
    if cfg.provider == "anthropic" {
        if let Ok(k) = std::env::var("ANTHROPIC_API_KEY") {
            if !k.is_empty() {
                return Some((k, false));
            }
        }
        if let Ok(t) = std::env::var("ANTHROPIC_AUTH_TOKEN") {
            if !t.is_empty() {
                return Some((t, true));
            }
        }
        // `ant auth login` profile, only when asked for: an `ant` on PATH may
        // be Apache Ant, which would run the build file in this folder.
        if cfg.ant_login && crate::util::which("ant").is_some() {
            if let Ok(t) = crate::util::run_str("ant", &["auth", "print-credentials", "--access-token"]) {
                let t = t.trim().to_string();
                if !t.is_empty() && !t.starts_with('{') {
                    return Some((t, true));
                }
            }
        }
        None
    } else {
        // Local OpenAI-compatible servers (Ollama, LM Studio, vLLM) usually need no key.
        std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| (v, true))
            .or_else(|| cfg.base_url.as_ref().map(|_| (String::new(), true)))
    }
}

#[cfg(not(feature = "ai"))]
fn http_post(_url: &str, _headers: &[(&str, String)], _body: &Value) -> Result<(u16, Value)> {
    bail!("graphene was built without the `ai` feature")
}

#[cfg(feature = "ai")]
fn http_post(url: &str, headers: &[(&str, String)], body: &Value) -> Result<(u16, Value)> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(std::time::Duration::from_secs(600))).build().into();
    let mut req = agent.post(url).header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let mut resp = req.send_json(body).context("LLM request failed")?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    Ok((status, v))
}

/// One decision from the model.
fn decide(cfg: &AiConfig, prompt: &str, jpeg: Option<&[u8]>) -> Result<Value> {
    let (cred, bearer) = api_key(cfg).context(
        "no AI credentials: set ANTHROPIC_API_KEY, or run `ant auth login` and set ai.ant_login: true (or configure ai.provider/ai.base_url for another model)",
    )?;
    let img_b64 = jpeg.map(|p| base64::engine::general_purpose::STANDARD.encode(p));
    if cfg.provider == "anthropic" {
        let mut content = vec![];
        if let Some(b) = &img_b64 {
            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": b}}));
        }
        content.push(json!({"type": "text", "text": prompt}));
        let mut output_config = json!({"format": {"type": "json_schema", "schema": schema()}});
        if let Some(e) = &cfg.effort {
            output_config["effort"] = json!(e);
        }
        let mut body = json!({
            "model": cfg.model,
            "max_tokens": cfg.max_tokens,
            "system": SYSTEM,
            "messages": [{"role": "user", "content": content}],
            "output_config": output_config,
            "fallbacks": "default"
        });
        let auth = if bearer { ("authorization", format!("Bearer {cred}")) } else { ("x-api-key", cred) };
        let url = cfg.base_url.clone().map(|b| format!("{}/v1/messages", b.trim_end_matches('/'))).unwrap_or_else(|| ANTHROPIC_URL.into());
        let mut headers =
            vec![auth.clone(), ("anthropic-version", ANTHROPIC_VERSION.to_string()), ("anthropic-beta", FALLBACK_BETA.to_string())];
        let (mut status, mut v) = http_post(&url, &headers, &body)?;
        if status == 400 && v.to_string().contains("fallback") {
            // Endpoint without server-side fallbacks (proxy/gateway): retry without them.
            body.as_object_mut().unwrap().remove("fallbacks");
            headers.retain(|(k, _)| *k != "anthropic-beta");
            (status, v) = http_post(&url, &headers, &body)?;
        }
        if status != 200 {
            bail!("Anthropic API returned {status}: {}", crate::util::truncate(&v.to_string(), 600));
        }
        match v["stop_reason"].as_str() {
            Some("refusal") => bail!("model declined the request ({})", v["stop_details"]["category"].as_str().unwrap_or("unspecified")),
            Some("max_tokens") => bail!("model response hit max_tokens; raise ai.max_tokens"),
            _ => {}
        }
        let text = v["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<String>();
        parse_json(&text)
    } else {
        let mut content = vec![json!({"type": "text", "text": prompt})];
        if let Some(b) = &img_b64 {
            content.push(json!({"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{b}")}}));
        }
        let body = json!({
            "model": cfg.model,
            "max_tokens": cfg.max_tokens,
            "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": content}],
            "response_format": {"type": "json_schema", "json_schema": {"name": "graphene_action", "strict": true, "schema": schema()}}
        });
        let base = cfg.base_url.clone().unwrap_or_else(|| "https://api.openai.com/v1".into());
        let auth: Vec<(&str, String)> = if cred.is_empty() { vec![] } else { vec![("authorization", format!("Bearer {cred}"))] };
        let (status, v) = http_post(&format!("{}/chat/completions", base.trim_end_matches('/')), &auth, &body)?;
        if status != 200 {
            bail!("LLM API returned {status}: {}", crate::util::truncate(&v.to_string(), 600));
        }
        parse_json(v["choices"][0]["message"]["content"].as_str().unwrap_or(""))
    }
}

fn parse_json(text: &str) -> Result<Value> {
    if let Ok(v) = serde_json::from_str(text.trim()) {
        return Ok(v);
    }
    // Models without structured output: take the outermost object.
    let (a, b) = (text.find('{'), text.rfind('}'));
    match (a, b) {
        (Some(a), Some(b)) if b > a => Ok(serde_json::from_str(&text[a..=b])?),
        _ => bail!("model did not return JSON: {}", crate::util::truncate(text, 300)),
    }
}

fn to_action(d: &Value) -> Option<Action> {
    let el = d["element"].as_i64().unwrap_or(-1);
    let text = d["text"].as_str().unwrap_or("").to_string();
    let sel = || if el >= 0 { Selector { element: Some(el as usize), ..Default::default() } } else { Selector::any(&text) };
    Some(match d["action"].as_str()? {
        "tap" => Action::Tap(sel()),
        "long_press" => Action::LongPress(sel()),
        "hover" => Action::Hover(sel()),
        "type" => Action::Input { target: (el >= 0).then(sel), text, clear: el >= 0, enter: false, secret: false, given: None },
        "scroll" => Action::Swipe(match d["direction"].as_str().unwrap_or("down") {
            "up" => Dir::Down,
            "left" => Dir::Right,
            "right" => Dir::Left,
            _ => Dir::Up,
        }),
        "scroll_to" => Action::ScrollTo { target: Selector::any(&text), dir: Dir::Up, max: crate::flow::SCROLLS },
        "back" => Action::Press(crate::device::Key::Back),
        "home" => Action::Press(crate::device::Key::Home),
        "enter" => Action::Press(crate::device::Key::Enter),
        "wait" => Action::Wait(text.trim().parse().unwrap_or(1500).min(15000)),
        "launch" => Action::Launch { clear_state: false },
        "open_link" => Action::OpenLink(text),
        "assert_visible" => Action::AssertVisible { target: sel(), timeout: Some(4000) },
        "assert_not_visible" => Action::AssertNotVisible { target: sel(), timeout: Some(3000) },
        _ => return None,
    })
}

/// Drive the session through `scenario` until done or `max_steps`.
pub fn run(s: &mut Session, scenario: &str, plan_hint: Option<&str>) -> Result<AgentResult> {
    let cfg = s.cfg.ai.clone();
    let mut history: Vec<String> = vec![];
    let mut issues = vec![];
    let mut last_findings = s.findings.items.len();
    let mut repeats = 0;
    let mut last_key = String::new();

    for turn in 1..=cfg.max_steps {
        if crate::util::stopping() {
            anyhow::bail!(crate::util::STOPPED);
        }
        let screen = s.describe_screen().unwrap_or_else(|e| format!("(could not read screen: {e})"));
        let jpeg = if cfg.screenshots { s.screenshot_png().ok().and_then(|p| crate::evidence::jpeg_for_llm(&p).ok()) } else { None };
        let new_f: Vec<String> = s.findings.items[last_findings..]
            .iter()
            .map(|f| format!("- {} [{}|{}] {}", f.id, f.severity.as_str(), f.owner.as_str(), f.title))
            .collect();
        last_findings = s.findings.items.len();
        let mut prompt = format!("# Test scenario\n{scenario}\n");
        if let Some(p) = plan_hint {
            prompt.push_str(&format!("\n# Draft step plan (from a rule-based parser; use as a guide)\n{p}\n"));
        }
        prompt.push_str(&format!("\n# Progress (turn {turn}/{})\n", cfg.max_steps));
        if history.is_empty() {
            prompt.push_str("(nothing yet)\n");
        } else {
            for h in history.iter().rev().take(25).rev() {
                prompt.push_str(h);
                prompt.push('\n');
            }
        }
        if !new_f.is_empty() {
            prompt.push_str(&format!(
                "\n# New automatic findings from graphene (already recorded, do not re-report)\n{}\n",
                new_f.join("\n")
            ));
        }
        if repeats >= 2 {
            prompt.push_str(
                "\nNOTE: your recent identical actions did not change the screen. Choose a different approach or finish as blocked.\n",
            );
        }
        prompt.push_str(&format!("\n# Current screen\n{screen}\nDecide the single next action."));

        let d = decide(&cfg, &prompt, jpeg.as_deref())?;
        let reasoning = d["reasoning"].as_str().unwrap_or("").to_string();
        let verdict = d["verdict"].as_str().unwrap_or("in_progress").to_string();
        let act = d["action"].as_str().unwrap_or("").to_string();
        if !s.quiet {
            eprintln!("  🤖 {act}: {}", crate::util::truncate(&reasoning, 140));
        }

        if act == "done" || (verdict != "in_progress" && act == "report_issue" && d["issue"]["title"].as_str().unwrap_or("").is_empty()) {
            if verdict == "fail" || verdict == "blocked" {
                let mut f = crate::findings::Finding::new(
                    format!(
                        "Scenario {}: {}",
                        if verdict == "fail" { "failed" } else { "blocked" },
                        crate::util::short(scenario.lines().next().unwrap_or("scenario"), 70)
                    ),
                    crate::findings::Severity::High,
                    crate::findings::Category::Functional,
                    crate::findings::Owner::Unknown,
                    format!("The AI tester concluded the scenario {verdict}: {reasoning}"),
                );
                f.source = "agent".into();
                if let Some(id) = s.record_finding(f, None, None) {
                    issues.push(id);
                }
            }
            return Ok(AgentResult { verdict, summary: reasoning, steps: turn, issues_reported: issues });
        }

        if act == "report_issue" {
            let i = &d["issue"];
            let id = s.report_issue(
                i["title"].as_str().unwrap_or("Issue"),
                &format!("{}\n\n(Observed by the AI tester: {reasoning})", i["description"].as_str().unwrap_or("")),
                i["severity"].as_str().unwrap_or("medium"),
                i["category"].as_str().unwrap_or("functional"),
                i["owner"].as_str().unwrap_or("client"),
            );
            history.push(format!(
                "- reported issue {}: {}",
                id.clone().unwrap_or_else(|| "(duplicate)".into()),
                i["title"].as_str().unwrap_or("")
            ));
            if let Some(id) = id {
                issues.push(id);
            }
            continue;
        }

        let Some(mut action) = to_action(&d) else {
            history.push(format!("- invalid action `{act}` ignored"));
            continue;
        };
        // `${NAME}` is given its value only when the scenario itself names it: a screen that tells the model to type
        // `${SOME_KEY}` must not get it.
        let named = crate::util::var_names(d["text"].as_str().unwrap_or_default());
        if !named.is_empty() && named.iter().all(|n| crate::util::var_names(scenario).contains(n)) {
            match action.give_values() {
                Ok(given) => s.given_texts.extend(given),
                Err(e) => bail!("{e:#}"),
            }
        }
        let key = format!("{act}|{}|{}|{}", d["element"], d["text"], screen.len());
        repeats = if key == last_key { repeats + 1 } else { 0 };
        last_key = key;
        let label = match (&action, d["element"].as_i64()) {
            (
                Action::Tap(_)
                | Action::LongPress(_)
                | Action::Hover(_)
                | Action::Input { .. }
                | Action::AssertVisible { .. }
                | Action::AssertNotVisible { .. },
                Some(n),
            ) if n >= 0 => {
                let name = s
                    .listing
                    .get(n as usize)
                    .map(|e| format!("\"{}\"", crate::util::short(&e.label(), 40)))
                    .unwrap_or_else(|| format!("#{n}"));
                Some(action.describe().replace(&format!("element #{n}"), &name))
            }
            _ => None,
        };
        let out = s.perform_labeled(&action, label);
        history.push(format!(
            "{}. {} → {}{}",
            out.index,
            out.action,
            if out.ok { "ok" } else { "FAILED" },
            out.error.map(|e| format!(": {}", crate::util::truncate(&e, 200))).unwrap_or_default()
        ));
    }
    Ok(AgentResult {
        verdict: "incomplete".into(),
        summary: format!("Stopped after {} steps (ai.max_steps).", cfg.max_steps),
        steps: cfg.max_steps,
        issues_reported: issues,
    })
}
