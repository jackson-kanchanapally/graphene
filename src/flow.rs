//! Flow (test case) format. A flow is YAML:
//!
//! ```yaml
//! name: Login happy path
//! feature: Authentication
//! env: { EMAIL: qa@example.com }
//! steps:
//!   - launch: { clear_state: true }
//!   - tap: "Sign in"
//!   - input: { into: { id: email }, text: "${EMAIL}" }
//!   - assert_visible: "Welcome"
//! ```

use anyhow::{Context, Result, bail};
use serde_yaml::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::device::Key;
use crate::ui::Selector;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    pub fn parse(s: &str) -> Result<Dir> {
        Ok(match s.trim().to_ascii_lowercase().as_str() {
            "up" => Dir::Up,
            "down" => Dir::Down,
            "left" => Dir::Left,
            "right" => Dir::Right,
            o => bail!("unknown direction `{o}` (up|down|left|right)"),
        })
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    Launch {
        clear_state: bool,
    },
    Stop,
    Install(String),
    Tap(Selector),
    LongPress(Selector),
    Input {
        target: Option<Selector>,
        text: String,
        clear: bool,
        enter: bool,
        /// Masked in step names, reports and logs (passwords, OTPs).
        secret: bool,
    },
    /// Tap each character on an on-screen keypad (PIN pads, calculators), found through accessibility or,
    /// when the keypad hides its keys from it, text recognition. Always masked: it is usually a PIN.
    /// Keys to tap on an on-screen keypad (a PIN pad); with `submit`, then its submit key (the labelled key
    /// right of "0": DONE, CHECK, PAY…).
    Keypad {
        keys: String,
        submit: bool,
    },
    /// Finger direction: `Up` scrolls content down.
    Swipe(Dir),
    SwipePoints {
        from: Selector,
        to: Selector,
        ms: u64,
    },
    ScrollTo {
        target: Selector,
        dir: Dir,
        max: usize,
    },
    Press(Key),
    Wait(u64),
    WaitFor {
        target: Selector,
        timeout: Option<u64>,
    },
    AssertVisible {
        target: Selector,
        timeout: Option<u64>,
    },
    AssertNotVisible {
        target: Selector,
        timeout: Option<u64>,
    },
    Screenshot(Option<String>),
    OpenLink(String),
    ExpectApi {
        url_contains: String,
        method: Option<String>,
        status: Option<u16>,
        timeout: Option<u64>,
    },
    CheckUi,
    Note(String),
    /// Simulate a network condition for the rest of the test (offline, slow, failing endpoints).
    Network(crate::network::Condition),
    /// Change device settings for the rest of the test (dark mode, text size, orientation); restored at the end.
    Device(Vec<(crate::device::Setting, String)>),
}

/// What secret text is shown as.
pub const MASK: &str = "••••••";

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::Launch { clear_state } => {
                if *clear_state {
                    "Launch app (fresh state)".into()
                } else {
                    "Launch app".into()
                }
            }
            Action::Stop => "Stop app".into(),
            Action::Install(p) => format!("Install {p}"),
            Action::Tap(s) => format!("Tap {}", s.describe()),
            Action::LongPress(s) => format!("Long-press {}", s.describe()),
            Action::Input { target, text, secret, .. } => {
                let shown = if *secret {
                    MASK.to_string()
                } else if text.chars().count() > 40 {
                    format!("{}…", text.chars().take(40).collect::<String>())
                } else {
                    text.clone()
                };
                match target {
                    Some(t) => format!("Type \"{shown}\" into {}", t.describe()),
                    None => format!("Type \"{shown}\""),
                }
            }
            Action::Keypad { keys, submit } => {
                format!("Enter {} keys on the keypad{}", keys.chars().count(), if *submit { " and submit" } else { "" })
            }
            Action::Swipe(d) => format!("Swipe {d:?}").to_lowercase().replacen("swipe", "Swipe", 1),
            Action::SwipePoints { from, to, .. } => format!("Swipe {} → {}", from.describe(), to.describe()),
            Action::ScrollTo { target, .. } => format!("Scroll to {}", target.describe()),
            Action::Press(k) => format!("Press {k:?}"),
            Action::Wait(ms) => format!("Wait {ms} ms"),
            Action::WaitFor { target, .. } => format!("Wait for {}", target.describe()),
            Action::AssertVisible { target, .. } => format!("Verify {} is visible", target.describe()),
            Action::AssertNotVisible { target, .. } => format!("Verify {} is not visible", target.describe()),
            Action::Screenshot(n) => format!("Screenshot{}", n.as_ref().map(|n| format!(" \"{n}\"")).unwrap_or_default()),
            Action::OpenLink(u) => format!("Open link {u}"),
            Action::ExpectApi { url_contains, method, status, .. } => format!(
                "Expect API {}{}{}",
                method.as_ref().map(|m| format!("{m} ")).unwrap_or_default(),
                url_contains,
                status.map(|s| format!(" → {s}")).unwrap_or_default()
            ),
            Action::CheckUi => "Run UI checks".into(),
            Action::Note(n) => n.clone(),
            Action::Network(c) => c.describe(),
            Action::Device(changes) => {
                format!("Set {}", changes.iter().map(|(s, v)| format!("{} to {v}", s.name())).collect::<Vec<_>>().join(", "))
            }
        }
    }

    /// Does this action change device state (so the screen must settle)?
    pub fn mutates(&self) -> bool {
        !matches!(
            self,
            Action::Wait(_)
                | Action::WaitFor { .. }
                | Action::AssertVisible { .. }
                | Action::AssertNotVisible { .. }
                | Action::Screenshot(_)
                | Action::ExpectApi { .. }
                | Action::CheckUi
                | Action::Note(_)
        )
    }
}

/// How a flow reads as a test case in the results workbook. Every field is optional; graphene fills in the rest
/// (an id, the steps, the expected results from the flow's checks).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TestCase {
    /// e.g. `CB_001`. Without one, graphene numbers test cases per module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What the test case checks, in a sentence (the flow's `description`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precondition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
}

impl TestCase {
    pub fn is_empty(&self) -> bool {
        *self == TestCase::default()
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)] // description/tags/source are parsed for tooling and future filters
pub struct Flow {
    pub name: String,
    pub feature: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub steps: Vec<Action>,
    pub continue_on_failure: bool,
    pub source: Option<PathBuf>,
    /// A setup flow to start from (`setup: logged-in`): run once per test run, its app state saved and put back
    /// before each flow that names it, instead of repeating the same login or onboarding steps in every flow.
    pub setup: Option<String>,
    /// Test-case fields for the results workbook: `id`, `precondition`, `expected`, `priority`.
    pub case: TestCase,
}

/// A text field that may also be written as a list (one item per line).
fn get_text(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match get(v, k)? {
        Value::Sequence(items) => {
            let lines: Vec<String> = items.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).collect();
            (!lines.is_empty()).then(|| lines.join("\n"))
        }
        Value::Number(n) => Some(n.to_string()),
        x => x.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
    })
}

pub fn parse_ms(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Value::String(s) => {
            let s = s.trim();
            if let Some(x) = s.strip_suffix("ms") {
                x.trim().parse().ok()
            } else if let Some(x) = s.strip_suffix('s') {
                x.trim().parse::<f64>().ok().map(|f| (f * 1000.0) as u64)
            } else {
                s.parse().ok()
            }
        }
        _ => None,
    }
}

fn get<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.as_mapping().and_then(|m| m.get(Value::String(k.into())))
}

fn get_str(v: &Value, k: &str) -> Option<String> {
    get(v, k).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    })
}

fn get_bool(v: &Value, k: &str) -> Option<bool> {
    get(v, k).and_then(Value::as_bool)
}

fn target_of(v: &Value) -> Result<Selector> {
    // Either the value itself is a selector, or it nests one under target/into/element.
    for k in ["target", "into", "element", "on"] {
        if let Some(t) = get(v, k) {
            return Selector::from_yaml(t);
        }
    }
    Selector::from_yaml(v)
}

/// Expand `${VAR}` in every string of a YAML value.
fn expand(v: &Value, vars: &HashMap<String, String>) -> Value {
    match v {
        Value::String(s) => Value::String(crate::util::expand_vars(s, vars)),
        Value::Sequence(seq) => Value::Sequence(seq.iter().map(|x| expand(x, vars)).collect()),
        Value::Mapping(m) => Value::Mapping(m.iter().map(|(k, x)| (k.clone(), expand(x, vars))).collect()),
        o => o.clone(),
    }
}

pub fn parse_step(step: &Value) -> Result<Action> {
    let (key, val) = match step {
        Value::String(s) => (s.trim().to_string(), Value::Null),
        Value::Mapping(m) if !m.is_empty() => {
            let (k, v) = m.iter().next().unwrap();
            (k.as_str().context("step key must be a string")?.to_string(), v.clone())
        }
        o => bail!("invalid step: {o:?}"),
    };
    let key = key.to_ascii_lowercase().replace([' ', '-'], "_");
    let timeout = get(&val, "timeout").and_then(parse_ms);
    Ok(match key.as_str() {
        "launch" | "launch_app" | "open_app" | "start" => {
            Action::Launch { clear_state: get_bool(&val, "clear_state").or(val.as_bool()).unwrap_or(false) }
        }
        "stop" | "stop_app" | "kill" | "close_app" => Action::Stop,
        "install" => Action::Install(val.as_str().context("install needs a path")?.into()),
        "tap" | "click" | "press_on" => Action::Tap(target_of(&val)?),
        "long_press" | "longpress" => Action::LongPress(target_of(&val)?),
        "input" | "type" | "enter_text" | "fill" => match &val {
            Value::String(s) => Action::Input { target: None, text: s.clone(), clear: false, enter: false, secret: false },
            _ => {
                let text = get_str(&val, "text").or_else(|| get_str(&val, "value")).context("input needs `text`")?;
                let target =
                    ["into", "target", "field", "element"].iter().find_map(|k| get(&val, k)).map(Selector::from_yaml).transpose()?;
                Action::Input {
                    clear: get_bool(&val, "clear").unwrap_or(target.is_some()),
                    enter: get_bool(&val, "enter").unwrap_or(false),
                    secret: get_bool(&val, "secret").unwrap_or(false),
                    target,
                    text,
                }
            }
        },
        "keypad" | "pin" | "enter_pin" | "tap_keys" => Action::Keypad {
            keys: match &val {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => get_str(&val, "keys")
                    .or_else(|| get_str(&val, "text"))
                    .context("keypad needs the keys, e.g. `keypad: \"${APP_PIN}\"`")?,
            },
            submit: get_bool(&val, "submit").unwrap_or(false),
        },
        "swipe" => match &val {
            Value::String(s) => Action::Swipe(Dir::parse(s)?),
            _ => {
                if let Some(d) = get_str(&val, "direction") {
                    Action::Swipe(Dir::parse(&d)?)
                } else {
                    let pt = |k| -> Result<Selector> {
                        Ok(Selector { point: Some(get_str(&val, k).with_context(|| format!("swipe needs `{k}`"))?), ..Default::default() })
                    };
                    Action::SwipePoints { from: pt("from")?, to: pt("to")?, ms: get(&val, "duration").and_then(parse_ms).unwrap_or(300) }
                }
            }
        },
        "scroll" => match &val {
            // "scroll: down" = scroll content down = finger swipes up.
            Value::String(s) => Action::Swipe(match Dir::parse(s)? {
                Dir::Down => Dir::Up,
                Dir::Up => Dir::Down,
                d => d,
            }),
            _ => Action::Swipe(Dir::Up),
        },
        "scroll_to" | "scroll_until_visible" => Action::ScrollTo {
            target: target_of(&val)?,
            dir: get_str(&val, "direction")
                .map(|d| Dir::parse(&d))
                .transpose()?
                .map(|d| match d {
                    Dir::Down => Dir::Up,
                    Dir::Up => Dir::Down,
                    x => x,
                })
                .unwrap_or(Dir::Up),
            max: get(&val, "max").and_then(Value::as_u64).unwrap_or(10) as usize,
        },
        "back" => Action::Press(Key::Back),
        "home" => Action::Press(Key::Home),
        "enter" | "submit" => Action::Press(Key::Enter),
        "press" | "key" => Action::Press(match val.as_str().unwrap_or("").to_ascii_lowercase().as_str() {
            "back" => Key::Back,
            "home" => Key::Home,
            "enter" | "return" => Key::Enter,
            "delete" | "backspace" => Key::Delete,
            o => bail!("unknown key `{o}`"),
        }),
        "wait" | "sleep" | "pause" => Action::Wait(parse_ms(&val).unwrap_or(1000)),
        "wait_for" | "wait_until_visible" => Action::WaitFor { target: target_of(&val)?, timeout },
        "assert_visible" | "assert" | "see" | "expect_visible" | "verify" => Action::AssertVisible { target: target_of(&val)?, timeout },
        "assert_not_visible" | "dont_see" | "expect_not_visible" => Action::AssertNotVisible { target: target_of(&val)?, timeout },
        "screenshot" | "capture" => Action::Screenshot(val.as_str().map(str::to_string)),
        "open_link" | "deeplink" | "deep_link" | "open_url" => Action::OpenLink(val.as_str().context("open_link needs a URL")?.into()),
        "expect_api" | "assert_api" => Action::ExpectApi {
            url_contains: get_str(&val, "url_contains")
                .or_else(|| get_str(&val, "url"))
                .or_else(|| val.as_str().map(str::to_string))
                .context("expect_api needs `url_contains`")?,
            method: get_str(&val, "method").map(|m| m.to_uppercase()),
            status: get(&val, "status").and_then(Value::as_u64).map(|s| s as u16),
            timeout,
        },
        "check_ui" | "check" | "assert_no_ui_issues" => Action::CheckUi,
        "network" => Action::Network(parse_condition(&val)?),
        "device" | "device_settings" | "settings" => Action::Device(parse_settings(&val)?),
        "note" | "comment" | "step" => Action::Note(val.as_str().unwrap_or("").into()),
        other => bail!("unknown step `{other}`"),
    })
}

/// `offline`, `online`, `slow` / `3g`, `2g`, `{ latency: 800ms, kbps: 100 }`, `{ fail: "/orders", status: 503 }`.
pub fn parse_condition(v: &Value) -> Result<crate::network::Condition> {
    use crate::network::Condition;
    if let Some(s) = v.as_str() {
        return Ok(match s.trim().to_ascii_lowercase().as_str() {
            "offline" | "off" | "none" | "airplane" => Condition::Offline,
            "online" | "normal" | "on" | "reset" | "wifi" => Condition::Normal,
            "slow" | "3g" => Condition::Slow { latency_ms: 400, kbps: 50 },
            "2g" | "edge" | "very_slow" => Condition::Slow { latency_ms: 1500, kbps: 10 },
            o => bail!("unknown network condition `{o}` (offline, online, slow, 3g, 2g, or {{ fail: \"/path\", status: 503 }})"),
        });
    }
    if let Some(part) = get_str(v, "fail") {
        let status = get(v, "status").and_then(Value::as_u64).unwrap_or(500) as u16;
        return Ok(Condition::Fail { url_contains: part, status });
    }
    if get(v, "latency").is_some() || get(v, "kbps").is_some() {
        return Ok(Condition::Slow {
            latency_ms: get(v, "latency").and_then(parse_ms).unwrap_or(0),
            kbps: get(v, "kbps").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    bail!("network needs offline, online, slow, or {{ fail: \"/path\", status: 503 }}")
}

/// `{ appearance: dark, text_size: largest, orientation: landscape }`, or a single word: `dark`, `light`,
/// `large_text`, `landscape`, `portrait`, `default`.
pub fn parse_settings(v: &Value) -> Result<Vec<(crate::device::Setting, String)>> {
    use crate::device::Setting;
    if let Some(s) = v.as_str() {
        return preset(s);
    }
    let mut out = vec![];
    for (key, setting) in [("appearance", Setting::Appearance), ("text_size", Setting::TextSize), ("orientation", Setting::Orientation)] {
        if let Some(x) = get_str(v, key) {
            out.push((setting, x));
        }
    }
    if out.is_empty() {
        bail!("device needs appearance, text_size or orientation, e.g. `device: {{ appearance: dark, text_size: largest }}`");
    }
    Ok(out)
}

/// The settings behind a short name, as used by `device: dark` and `--variants`.
pub fn preset(name: &str) -> Result<Vec<(crate::device::Setting, String)>> {
    use crate::device::Setting;
    let n = name.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    Ok(match n.as_str() {
        "dark" | "dark-mode" => vec![(Setting::Appearance, "dark".into())],
        "light" | "light-mode" => vec![(Setting::Appearance, "light".into())],
        "large-text" | "largest-text" | "big-text" | "text-largest" => vec![(Setting::TextSize, "largest".into())],
        "larger-text" | "text-larger" => vec![(Setting::TextSize, "larger".into())],
        "small-text" | "text-small" => vec![(Setting::TextSize, "smallest".into())],
        "landscape" => vec![(Setting::Orientation, "landscape".into())],
        "portrait" => vec![(Setting::Orientation, "portrait".into())],
        "default" | "defaults" => vec![(Setting::Appearance, "light".into()), (Setting::TextSize, "default".into())],
        o => bail!("unknown device setting `{o}` (dark, light, large-text, larger-text, small-text, landscape, portrait)"),
    })
}

pub fn parse_flow(text: &str, source: Option<&Path>) -> Result<Flow> {
    let doc: Value = serde_yaml::from_str(text).context("flow is not valid YAML")?;
    // A bare list of steps is also accepted.
    let (meta, steps) = match &doc {
        Value::Sequence(s) => (Value::Null, s.clone()),
        _ => (doc.clone(), get(&doc, "steps").and_then(Value::as_sequence).cloned().context("flow needs `steps:`")?),
    };
    let mut vars = HashMap::new();
    if let Some(Value::Mapping(m)) = get(&meta, "env") {
        for (k, v) in m {
            if let (Some(k), Some(v)) =
                (k.as_str(), v.as_str().map(str::to_string).or_else(|| Some(serde_yaml::to_string(v).ok()?.trim().to_string())))
            {
                vars.insert(k.to_string(), v);
            }
        }
    }
    let mut actions = vec![];
    for (i, s) in steps.iter().enumerate() {
        let mut action = parse_step(&expand(s, &vars)).with_context(|| format!("step {}", i + 1))?;
        // Typing a variable named like a secret (`${APP_PASSWORD}`, `${OTP}`) is masked automatically.
        if let Action::Input { secret, .. } = &mut action {
            *secret |= serde_yaml::to_string(s).is_ok_and(|raw| crate::util::mentions_secret_var(&raw));
        }
        actions.push(action);
    }
    let fallback_name = source.and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "inline flow".into());
    Ok(Flow {
        name: get_str(&meta, "name").unwrap_or(fallback_name),
        feature: get_str(&meta, "feature").or_else(|| get_str(&meta, "module")),
        description: get_str(&meta, "description"),
        case: TestCase {
            id: get_text(&meta, &["id", "test_case_id", "test_case"]),
            scenario: get_text(&meta, &["scenario", "description"]),
            precondition: get_text(&meta, &["precondition", "pre_condition", "preconditions"]),
            expected: get_text(&meta, &["expected", "expected_result", "expected_results"]),
            priority: get_text(&meta, &["priority"]),
        },
        tags: get(&meta, "tags")
            .and_then(Value::as_sequence)
            .map(|s| s.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
        steps: actions,
        continue_on_failure: get_bool(&meta, "continue_on_failure").unwrap_or(false),
        source: source.map(Path::to_path_buf),
        setup: get_str(&meta, "setup").filter(|x| !x.trim().is_empty()),
    })
}

/// Expand files/directories into flow files (YAML, or plain-text scenarios). A `setup` folder found inside a
/// folder holds setup flows (see [`Flow::setup`]), which run when a flow needs them, not as tests.
pub fn collect_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = vec![];
    for p in paths {
        if p.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
            entries.sort();
            for e in entries {
                if e.is_dir() {
                    if e.file_name().is_some_and(|n| n == "setup") {
                        continue;
                    }
                    out.extend(collect_files(&[e]));
                } else if matches!(e.extension().and_then(|x| x.to_str()), Some("yaml" | "yml" | "md" | "txt")) {
                    out.push(e);
                }
            }
        } else {
            out.push(p.clone());
        }
    }
    out
}

/// Check that every file can be read and parsed before any of them runs: a typo in the last path must not cost the
/// results of the ones before it. The error names every file with a problem.
pub fn check_files(files: &[PathBuf]) -> Result<()> {
    let problem = |p: &PathBuf| -> Option<String> {
        let text = match std::fs::read_to_string(p) {
            Ok(t) => t,
            Err(e) => return Some(format!("{}: {e}", p.display())),
        };
        let yaml = matches!(p.extension().and_then(|x| x.to_str()), Some("yaml" | "yml"));
        yaml.then(|| parse_flow(&text, Some(p)).err()).flatten().map(|e| format!("{}: {e:#}", p.display()))
    };
    let bad: Vec<String> = files.iter().filter_map(problem).collect();
    if files.is_empty() {
        bail!("no flow files found there");
    }
    if !bad.is_empty() {
        bail!("nothing was run, because of {} file(s):\n{}", bad.len(), bad.join("\n"));
    }
    Ok(())
}

/// Saved YAML flows in `dir` that look like they test `what` (a run's name and feature): one of its words appears in
/// a flow's file name, `name` or `feature`. Each with a one-line title. Used to point an agent at test cases it can
/// replay instead of driving the app step by step.
pub fn matching(dir: &Path, what: &str) -> Vec<(PathBuf, String)> {
    const IGNORE: &[&str] = &["then", "with", "from", "into", "test", "tests", "flow", "flows", "session", "screen", "graphene", "check"];
    let words: Vec<String> = what
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4 && !IGNORE.contains(w))
        .map(|w| w.trim_end_matches('s').to_string())
        .collect();
    if words.is_empty() {
        return vec![];
    }
    let mut out = vec![];
    for f in collect_files(&[dir.to_path_buf()]) {
        if !matches!(f.extension().and_then(|x| x.to_str()), Some("yaml" | "yml")) {
            continue;
        }
        let Ok(v) = std::fs::read_to_string(&f).map(|t| serde_yaml::from_str::<Value>(&t).unwrap_or(Value::Null)) else { continue };
        let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (name, feature) = (field("name"), field("feature"));
        let stem = f.file_stem().map(|x| x.to_string_lossy().replace(['-', '_'], " ")).unwrap_or_default();
        let text = format!("{stem} {name} {feature}").to_lowercase();
        if words.iter().any(|w| text.contains(w.as_str())) {
            let title = match (name.is_empty(), feature.is_empty()) {
                (false, false) => format!("{name} [{feature}]"),
                (false, true) => name,
                (true, false) => format!("[{feature}]"),
                (true, true) => String::new(),
            };
            out.push((f, title));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_checked_before_any_of_them_runs() {
        let dir = std::env::temp_dir().join(format!("graphene-check-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (good, bad, gone) = (dir.join("good.yaml"), dir.join("bad.yaml"), dir.join("gone.yaml"));
        std::fs::write(&good, "name: A\nsteps:\n  - launch\n").unwrap();
        std::fs::write(&bad, "name: B\nsteps:\n  - no_such_step: 1\n").unwrap();
        assert!(check_files(std::slice::from_ref(&good)).is_ok());
        let e = check_files(&[good, bad, gone]).unwrap_err().to_string();
        assert!(e.contains("bad.yaml") && e.contains("gone.yaml") && !e.contains("good.yaml"), "{e}");
        assert!(check_files(&[]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_saved_flows_for_a_test() {
        let dir = std::env::temp_dir().join(format!("graphene-match-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("setup")).unwrap();
        std::fs::write(dir.join("order-history.yaml"), "name: Open past orders\nfeature: Orders\nsteps: [launch]\n").unwrap();
        std::fs::write(dir.join("login.yaml"), "name: Sign in\nfeature: Auth\nsteps: [launch]\n").unwrap();
        std::fs::write(dir.join("setup/history.yaml"), "name: Setup\nsteps: [launch]\n").unwrap();
        let names = |what: &str| -> Vec<String> {
            matching(&dir, what).iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        assert_eq!(names("Check Orders, then Order History"), vec!["order-history.yaml"]);
        assert!(names("Check the screen").is_empty(), "generic words match nothing");
        assert!(names("Payments").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_case_fields() {
        let f = parse_flow(
            "name: Pay\nmodule: Payments\nid: PAY_001\nprecondition: Signed in\nexpected: [Paid is shown, Balance goes down]\npriority: High\nsteps: [launch]\n",
            None,
        )
        .unwrap();
        assert_eq!(f.feature.as_deref(), Some("Payments"));
        assert_eq!(f.case.id.as_deref(), Some("PAY_001"));
        assert_eq!(f.case.expected.as_deref(), Some("Paid is shown\nBalance goes down"));
        assert_eq!(f.case.priority.as_deref(), Some("High"));
    }

    #[test]
    fn secrets_are_masked() {
        // SAFETY: test-only variable, not read by other tests.
        unsafe { std::env::set_var("GRAPHENE_TEST_APP_PIN", "246810") };
        let f = parse_flow(
            "steps:\n  - keypad: \"${GRAPHENE_TEST_APP_PIN}\"\n  - input: { into: Password, text: \"${GRAPHENE_TEST_PASSWORD}\" }\n  - input: { into: Name, text: Sam }\n",
            None,
        )
        .unwrap();
        assert!(matches!(&f.steps[0], Action::Keypad { keys, submit: false } if keys == "246810"));
        let names: Vec<String> = f.steps.iter().map(Action::describe).collect();
        assert_eq!(names[0], "Enter 6 keys on the keypad");
        assert!(names[1].contains(MASK) && !names[1].contains("${"), "{}", names[1]);
        assert_eq!(names[2], "Type \"Sam\" into \"Name\"");
        assert!(names.iter().all(|n| !n.contains("246810")));
    }

    #[test]
    fn parses_flow() {
        let f = parse_flow(
            r#"
name: Login
feature: Auth
env: { EMAIL: qa@x.com }
steps:
  - launch: { clear_state: true }
  - tap: "Sign in"
  - input: { into: { id: email }, text: "${EMAIL}" }
  - type: "hello"
  - swipe: up
  - scroll_to: "Terms"
  - back
  - wait: 2s
  - assert_visible: { text: "Welcome", timeout: 10000 }
  - expect_api: { url_contains: /login, status: 200 }
"#,
            None,
        )
        .unwrap();
        assert_eq!(f.name, "Login");
        assert_eq!(f.steps.len(), 10);
        match &f.steps[2] {
            Action::Input { text, clear, target, .. } => {
                assert_eq!(text, "qa@x.com");
                assert!(*clear);
                assert_eq!(target.as_ref().unwrap().id.as_deref(), Some("email"));
            }
            o => panic!("{o:?}"),
        }
        assert!(matches!(f.steps[7], Action::Wait(2000)));
        assert!(matches!(f.steps[8], Action::AssertVisible { timeout: Some(10000), .. }));
    }

    #[test]
    fn reads_setup() {
        let f = parse_flow("name: Cart\nsetup: logged-in\nsteps:\n  - tap: Cart\n", None).unwrap();
        assert_eq!(f.setup.as_deref(), Some("logged-in"));
        assert!(parse_flow("steps:\n  - tap: Cart\n", None).unwrap().setup.is_none());
    }

    #[test]
    fn setup_folders_are_not_tests() {
        let dir = std::env::temp_dir().join(format!("graphene-collect-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("setup")).unwrap();
        std::fs::create_dir_all(dir.join("cart")).unwrap();
        for f in ["a.yaml", "setup/login.yaml", "cart/b.yaml", "notes.json"] {
            std::fs::write(dir.join(f), "steps: [launch]").unwrap();
        }
        let got: Vec<String> =
            collect_files(std::slice::from_ref(&dir)).iter().map(|p| p.strip_prefix(&dir).unwrap().display().to_string()).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, ["a.yaml", "cart/b.yaml"]);
    }

    #[test]
    fn rejects_unknown() {
        assert!(parse_flow("steps:\n  - fly: away\n", None).is_err());
    }
}
