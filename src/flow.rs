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
use crate::term::Paint;
use crate::ui::Selector;

/// How often `scroll_to` scrolls at the most, unless the step says otherwise. (It stops earlier at the end of the list.)
pub const SCROLLS: usize = 40;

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
#[allow(clippy::large_enum_variant)] // a flow has tens of steps, not millions
pub enum Action {
    Launch {
        clear_state: bool,
    },
    Stop,
    Install(String),
    Tap(Selector),
    LongPress(Selector),
    /// Move the mouse over it (web).
    Hover(Selector),
    Input {
        target: Option<Selector>,
        text: String,
        clear: bool,
        enter: bool,
        /// Masked in step names, reports and logs (passwords, OTPs).
        secret: bool,
        /// The text as the test has it when a variable is in it: `${LOGIN_PW}`.
        given: Option<String>,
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
    /// Several taps on one element, `delay` ms apart.
    MultiTap {
        target: Selector,
        times: u32,
        delay: u64,
    },
    /// A swipe that starts on an element.
    SwipeFrom {
        from: Selector,
        dir: Dir,
        ms: u64,
    },
    /// Delete this many characters of the field being typed into.
    EraseText(usize),
    HideKeyboard,
    /// Wait until nothing on the screen moves; not an error when it never stops.
    WaitStill(u64),
    /// Remove everything the app has stored, as after a fresh install.
    ClearState,
    ClearKeychain,
    /// (permission or `all`, `allow` / `deny` / `unset`)
    Permissions(Vec<(String, String)>),
    /// Latitude, longitude.
    Location(String, String),
    /// Put pictures and videos on the device.
    AddMedia(Vec<PathBuf>),
    /// Keep an element's text as `maestro.copiedText`.
    CopyText(Selector),
    /// `output.x = …`, or a file of JavaScript.
    Script(Script),
    /// A step on another app than the flow's own. Launching one stays in it until the flow's own is launched again.
    InApp(String, Box<Action>),
    /// What the next launch tells the app (launch arguments on iOS, intent extras on Android).
    Arguments(Vec<(String, crate::device::Arg)>),
    /// A picture of one element, under a name.
    ScreenshotOf(String, Selector),
    /// The screen (or the part `crop` finds) looks like a picture taken earlier, at least `least` percent of it.
    SameScreenshot {
        path: PathBuf,
        crop: Option<Selector>,
        least: f64,
    },
    /// The screen looks as its design (a Figma frame) has it: texts, alignment, gaps, sizes, colours.
    MatchDesign(Box<crate::design::Step>),
    /// Start filming the screen into a file of this name, or stop.
    Record(Option<String>),
    /// Offline when online, and the other way round.
    ToggleNetwork,
    /// Move the device along places (latitude, longitude) at so many metres a second.
    Travel {
        points: Vec<(f64, f64)>,
        speed: f64,
    },
    /// Fail unless the expression is true.
    Check(Script),
    /// Steps under a condition, repeated, retried or optional.
    Block(Box<Block>),
    /// A step that can only be read once the flow has run up to it.
    Late(Box<crate::compat::Late>),
    /// A step that turned out not to make sense once the flow ran up to it: its name and why.
    Invalid(String, String),
}

/// JavaScript (see `js.rs`), the file it is from, and where it is written: the variables it sees.
#[derive(Debug, Clone)]
pub struct Script {
    pub code: String,
    pub file: Option<PathBuf>,
    pub scope: std::sync::Arc<crate::compat::Scope>,
}

#[derive(Debug, Clone)]
pub enum Cond {
    Visible(Selector),
    NotVisible(Selector),
    /// `android` or `ios`.
    Platform(String),
    True(Script),
    /// Uses a value only known when it is asked.
    Late(Box<crate::compat::Late>),
}

impl Cond {
    pub fn describe(&self) -> String {
        match self {
            Cond::Visible(s) => format!("{} is visible", s.describe()),
            Cond::NotVisible(s) => format!("{} is not visible", s.describe()),
            Cond::Platform(p) => format!("the platform is {p}"),
            Cond::True(s) => s.code.clone(),
            Cond::Late(_) => "a condition holds".into(),
        }
    }
}

/// Steps that run together: only `when` something holds, several `times` or as long as (`whilst`) something holds,
/// again when they fail (`retries`), or without failing the flow (`optional`).
#[derive(Debug, Clone, Default)]
pub struct Block {
    pub steps: Vec<Action>,
    pub otherwise: Vec<Action>,
    pub when: Vec<Cond>,
    pub whilst: Vec<Cond>,
    pub times: Option<u32>,
    pub retries: u32,
    pub optional: bool,
    pub label: Option<String>,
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
            Action::Hover(s) => format!("Hover over {}", s.describe()),
            Action::Input { target: Some(t), text, clear: true, .. } if text.is_empty() => format!("Clear {}", t.describe()),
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
            Action::SwipePoints { from, to, .. } if from.point.is_none() || to.point.is_none() => {
                format!("Drag {} to {}", from.describe(), to.describe())
            }
            Action::SwipePoints { from, to, .. } => format!("Swipe {} → {}", from.describe(), to.describe()),
            Action::ScrollTo { target, .. } => format!("Scroll to {}", target.describe()),
            Action::Press(crate::device::Key::Reload) => "Reload".into(),
            Action::Press(k) => format!("Press {}", k.name()),
            Action::Wait(ms) => format!("Wait {ms} ms"),
            Action::WaitFor { target, .. } => format!("Wait for {}", target.describe()),
            Action::AssertVisible { target: Selector { says: Some(v), index: None, .. }, .. } if !v.is_empty() => {
                let Action::AssertVisible { target, .. } = self else { unreachable!() };
                format!("Verify {} says \"{v}\"", Selector { says: None, ..target.clone() }.describe())
            }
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
            Action::MultiTap { target, times: 2, .. } => format!("Double-tap {}", target.describe()),
            Action::MultiTap { target, times, .. } => format!("Tap {} {times} times", target.describe()),
            Action::SwipeFrom { from, dir, .. } => format!("Swipe {} from {}", format!("{dir:?}").to_lowercase(), from.describe()),
            Action::EraseText(n) => format!("Erase up to {n} characters"),
            Action::HideKeyboard => "Hide the keyboard".into(),
            Action::WaitStill(_) => "Wait until nothing moves".into(),
            Action::ClearState => "Clear the app's data".into(),
            Action::ClearKeychain => "Clear the keychain".into(),
            Action::Permissions(p) => {
                format!("Permissions: {}", p.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "))
            }
            Action::Location(a, b) => format!("Set location to {a}, {b}"),
            Action::AddMedia(f) => format!("Add {} file(s) to the gallery", f.len()),
            Action::CopyText(s) => format!("Copy the text of {}", s.describe()),
            Action::Script(Script { file: Some(f), .. }) => {
                format!("Run {}", f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
            }
            Action::Script(s) => format!("{} {}", if s.code.contains(" = ") { "Set" } else { "Run" }, s.code),
            Action::InApp(app, a) => format!("{} ({app})", a.describe()),
            Action::Arguments(a) => {
                format!("Launch with {}", a.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", "))
            }
            Action::ScreenshotOf(n, s) => format!("Screenshot \"{n}\" of {}", s.describe()),
            Action::SameScreenshot { path, crop, .. } => {
                let of = crop.as_ref().map_or_else(|| "the screen".into(), |s| s.describe());
                format!("Verify {of} looks like {}", path.file_name().unwrap_or_default().to_string_lossy())
            }
            Action::MatchDesign(d) if d.figma.is_empty() => "Verify the screen matches its design (from Figma)".into(),
            Action::MatchDesign(d) if crate::design::is_file(&d.figma) => {
                let name = Path::new(d.figma.trim()).file_name().unwrap_or_default().to_string_lossy().to_string();
                format!("Verify the screen matches the design ({name})")
            }
            Action::MatchDesign(d) => {
                let node = crate::design::Link::parse(&d.figma).map(|l| l.node).unwrap_or_default();
                format!("Verify the screen matches the design (Figma {node})")
            }
            Action::Record(Some(n)) => format!("Start recording \"{n}\""),
            Action::Record(None) => "Stop recording".into(),
            Action::ToggleNetwork => "Switch the network on or off".into(),
            Action::Travel { points, speed } => format!("Travel through {} places at {speed} m/s", points.len()),
            Action::Check(s) => format!("Verify {}", s.code),
            Action::Block(b) => b.describe(),
            Action::Late(l) => l.describe(),
            Action::Invalid(name, _) => name.clone(),
            Action::Note(n) => n.clone(),
            Action::Network(c) => c.describe(),
            Action::Device(changes) => {
                format!("Set {}", changes.iter().map(|(s, v)| format!("{} to {v}", s.name())).collect::<Vec<_>>().join(", "))
            }
        }
    }

    /// The step with the text as the test has it, whatever the variable in it holds this time.
    pub fn as_given(&self) -> Action {
        let mut a = self.clone();
        if let Action::Input { text, secret, given: Some(raw), .. } = &mut a {
            *text = raw.clone();
            *secret = false;
        }
        a
    }

    /// What it types is a password: it is kept nowhere.
    pub fn mask(&mut self) {
        if let Action::Input { secret, .. } = self {
            *secret = true;
        }
    }

    /// What this step, as it is shown, has in the place of the text it types; nothing when it shows the text.
    pub fn hides(&self, typed: &str) -> Option<String> {
        match self {
            Action::Input { secret: true, .. } => Some(MASK.into()),
            Action::Input { text, .. } if text != typed => Some(text.clone()),
            _ => None,
        }
    }

    /// The step as it may be shown when its field was not on the screen: nobody can say then that it is not one for a
    /// password. What came from a variable is shown by its name, and what goes into a field named like one is masked.
    pub fn unseen(&self) -> Action {
        let mut a = self.clone();
        if let Action::Input { target, text, secret: secret @ false, given, .. } = &mut a {
            if let Some(raw) = given {
                *text = raw.clone();
            } else if !text.is_empty() && target.as_ref().is_some_and(Selector::names_password) {
                *secret = true;
            }
        }
        a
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
                | Action::WaitStill(_)
                | Action::CopyText(_)
                | Action::Script(_)
                | Action::Check(_)
                | Action::Permissions(_)
                | Action::Location(..)
                | Action::AddMedia(_)
                | Action::Invalid(..)
                | Action::ScreenshotOf(..)
                | Action::SameScreenshot { .. }
                | Action::MatchDesign(_)
                | Action::Record(_)
                | Action::Arguments(_)
        )
    }

    /// The texts of a step that may hold a `${NAME}`: what it types, the address it opens, the words it looks for.
    fn texts_mut(&mut self) -> Vec<&mut String> {
        fn of(s: &mut Selector) -> Vec<&mut String> {
            [&mut s.any, &mut s.text, &mut s.contains, &mut s.desc, &mut s.id, &mut s.matches].into_iter().flatten().collect()
        }
        match self {
            Action::Input { target, text, .. } => target.iter_mut().flat_map(of).chain([text]).collect(),
            Action::Keypad { keys, .. } => vec![keys],
            Action::OpenLink(url) => vec![url],
            Action::ExpectApi { url_contains, .. } => vec![url_contains],
            Action::Tap(t)
            | Action::LongPress(t)
            | Action::Hover(t)
            | Action::ScrollTo { target: t, .. }
            | Action::MultiTap { target: t, .. }
            | Action::SwipeFrom { from: t, .. }
            | Action::WaitFor { target: t, .. }
            | Action::AssertVisible { target: t, .. }
            | Action::AssertNotVisible { target: t, .. } => of(t),
            Action::Block(b) => b.steps.iter_mut().flat_map(Action::texts_mut).collect(),
            _ => vec![],
        }
    }

    /// Put the values of `${NAME}` into a step made from words (a flow's are put in as it is read). What is typed from
    /// one named like a secret is masked. Returns each text as it is now and as it was, for a recording to keep the name.
    pub fn give_values(&mut self) -> Result<Vec<(String, String)>> {
        let none = HashMap::new();
        if let Action::Input { text, secret, given, .. } = self {
            *secret |= crate::util::mentions_secret_var(text);
            *given = Some(text.clone()).filter(|t| t.contains("${"));
        }
        let mut put = vec![];
        for t in self.texts_mut().into_iter().filter(|t| t.contains("${")) {
            if let Some(name) = crate::util::missing_vars(t, &none).first() {
                bail!("{}", crate::util::missing_var_help(name));
            }
            let raw = std::mem::take(t);
            *t = crate::util::expand_vars(&raw, &none);
            if !t.is_empty() {
                put.push((t.clone(), raw));
            }
        }
        Ok(put)
    }

    /// The element the step is about, if it has one.
    pub fn target(&self) -> Option<&Selector> {
        match self {
            Action::Tap(t)
            | Action::LongPress(t)
            | Action::Hover(t)
            | Action::CopyText(t)
            | Action::MultiTap { target: t, .. }
            | Action::SwipeFrom { from: t, .. }
            | Action::WaitFor { target: t, .. }
            | Action::AssertVisible { target: t, .. }
            | Action::Input { target: Some(t), .. } => Some(t),
            _ => None,
        }
    }
}

impl Block {
    pub fn describe(&self) -> String {
        if let Some(l) = &self.label {
            return l.clone();
        }
        let all = |c: &[Cond]| c.iter().map(Cond::describe).collect::<Vec<_>>().join(" and ");
        let what = match self.steps.as_slice() {
            [one] => one.unseen().describe(),
            s => format!("{} steps", s.len()),
        };
        match (self.when.is_empty(), self.whilst.is_empty(), self.times) {
            (false, ..) => format!("If {}: {what}", all(&self.when)),
            (_, false, _) => format!("While {}: {what}", all(&self.whilst)),
            (_, _, Some(n)) => format!("{n} times: {what}"),
            _ if self.retries > 0 => format!("With up to {} retries: {what}", self.retries),
            _ => what,
        }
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
    /// The rules of the feature it checks (`checks: [R1]`, see rules.rs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// What the expected result rests on, as it was when the test ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<crate::rules::Basis>,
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
    /// Steps that run at the end, whether the flow passed or not.
    pub finally: Vec<Action>,
    /// The app the flow says it tests (a Maestro flow's `appId`).
    pub app: Option<String>,
    /// Read from a Maestro file, which graphene runs but does not change.
    pub imported: bool,
    /// Server calls this test makes fail on purpose (a negative test: an expired coupon, a declined card), by a part
    /// of their address or of what the server said: `expected_failures: ["/coupons/apply", "Coupon expired"]`.
    /// Their failures are named in the run as expected, and are no findings.
    pub expected_failures: Vec<String>,
    /// Tests that must have passed first (`needs: activate`), by file name, id or name: they run before this one, and when
    /// one of them did not pass in the same run, this one is not run.
    pub needs: Vec<String>,
}

/// A text field that may also be written as a list (one item per line).
pub fn get_text(v: &Value, keys: &[&str]) -> Option<String> {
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

pub fn get<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.as_mapping().and_then(|m| m.get(Value::String(k.into())))
}

pub fn get_str(v: &Value, k: &str) -> Option<String> {
    get(v, k).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    })
}

pub fn get_bool(v: &Value, k: &str) -> Option<bool> {
    get(v, k).and_then(Value::as_bool)
}

/// What any step can have besides its own keys: see [`parse_steps`]. (`timeout`: only some wait, and it does no harm.)
const EVERY_STEP: [&str; 3] = ["optional", "label", "timeout"];

/// Refuse what a step does not know, rather than do something else than what is meant.
fn only(v: &Value, known: &[&str]) -> Result<()> {
    crate::ui::only_keys(v, &[known, &EVERY_STEP].concat())
}

/// The element of a step, which has `own` keys besides.
fn target_of(v: &Value, own: &[&str]) -> Result<Selector> {
    // Either the value itself is a selector, or it nests one under target/into/element.
    const NESTED: [&str; 4] = ["target", "into", "element", "on"];
    for k in NESTED {
        if let Some(t) = get(v, k) {
            only(v, &[own, &NESTED].concat())?;
            return Selector::from_yaml(t);
        }
    }
    let Value::Mapping(m) = v else { return Selector::from_yaml(v) };
    let of_step = |k: &Value| k.as_str().is_some_and(|k| own.contains(&k) || EVERY_STEP.contains(&k));
    Selector::from_yaml(&Value::Mapping(m.iter().filter(|(k, _)| !of_step(k)).map(|(k, v)| (k.clone(), v.clone())).collect()))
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

/// The first `${VAR}` in a YAML value that has no value anywhere.
fn missing(v: &Value, vars: &HashMap<String, String>) -> Option<String> {
    match v {
        Value::String(s) => crate::util::missing_vars(s, vars).into_iter().next(),
        Value::Sequence(seq) => seq.iter().find_map(|x| missing(x, vars)),
        Value::Mapping(m) => m.values().find_map(|x| missing(x, vars)),
        _ => None,
    }
}

/// Open a drop-down and take one of its options.
pub fn select(from: Selector, option: &str) -> Action {
    let label = Some(format!("Select \"{option}\" from {}", from.describe()));
    Action::Block(Box::new(Block { steps: vec![Action::Tap(from), Action::Tap(Selector::any(option))], label, ..Default::default() }))
}

/// What stands beside a step, on a line of its own: only what says something of the whole step.
fn beside_step(step: &Value) -> Result<()> {
    let extra = step.as_mapping().into_iter().flat_map(|m| m.keys().skip(1)).filter_map(Value::as_str);
    let step = step.as_mapping().and_then(|m| m.keys().next()).and_then(Value::as_str).unwrap_or_default();
    if let Some(k) = extra.into_iter().find(|k| !["optional", "label"].contains(k)) {
        bail!("`{k}` beside `{step}` means nothing: indent it under `{step}:` (or start a step of its own with `- {k}`)");
    }
    Ok(())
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
    beside_step(step)?;
    let key = key.to_ascii_lowercase().replace([' ', '-'], "_");
    let timeout = get(&val, "timeout").map(|t| parse_ms(t).context("`timeout` is a time: 5s, 500ms")).transpose()?;
    // (Steps with an element check theirs in `target_of`; `permissions` and `arguments` take any name.)
    let known: Option<&[&str]> = match key.as_str() {
        "launch" | "launch_app" | "open_app" | "start" => Some(&["clear_state", "app", "arguments"]),
        "select" | "choose" | "select_option" => Some(&["option", "value", "text", "from", "in", "target", "field"]),
        "input" | "type" | "enter_text" | "fill" => {
            Some(&["text", "value", "into", "target", "field", "element", "clear", "enter", "secret"])
        }
        "keypad" | "pin" | "enter_pin" | "tap_keys" => Some(&["keys", "text", "submit"]),
        "location" => Some(&["latitude", "longitude"]),
        "swipe" | "drag" => Some(&["direction", "from", "to", "duration"]),
        "scroll" => Some(&["direction"]),
        "compare_screenshot" | "assert_screenshot" => Some(&["path", "crop", "least"]),
        "expect_api" | "assert_api" => Some(&["url_contains", "url", "method", "status"]),
        "network" => Some(&["answer", "status", "body", "file", "fail", "latency", "kbps"]),
        "device" | "device_settings" | "settings" => Some(&["appearance", "text_size", "orientation"]),
        "match_design" | "compare_design" => {
            Some(&["figma", "light", "dark", "ignore", "ignore_layers", "tolerance", "strict", "colour_tolerance"])
        }
        _ => None,
    };
    if let Some(known) = known {
        only(&val, known)?;
    }
    Ok(match key.as_str() {
        "launch" | "launch_app" | "open_app" | "start" => {
            let launch = Action::Launch { clear_state: get_bool(&val, "clear_state").or(val.as_bool()).unwrap_or(false) };
            let launch = match get_str(&val, "app") {
                Some(app) => Action::InApp(app, Box::new(launch)),
                None => launch,
            };
            match get(&val, "arguments") {
                Some(a) => {
                    let label = Some(launch.describe());
                    Action::Block(Box::new(Block { steps: vec![Action::Arguments(arguments(a)?), launch], label, ..Default::default() }))
                }
                None => launch,
            }
        }
        "stop" | "stop_app" | "kill" | "close_app" => Action::Stop,
        "install" => Action::Install(val.as_str().context("install needs a path")?.into()),
        "tap" | "click" | "press_on" => Action::Tap(target_of(&val, &[])?),
        "long_press" | "longpress" => Action::LongPress(target_of(&val, &[])?),
        "hover" | "hover_over" => Action::Hover(target_of(&val, &[])?),
        "select" | "choose" | "select_option" => {
            let option = ["option", "value", "text"].iter().find_map(|k| get_str(&val, k));
            let from = ["from", "in", "target", "field"].iter().find_map(|k| get(&val, k));
            let (Some(option), Some(from)) = (option, from) else {
                bail!("select needs the option and the drop-down: `select: {{ option: Blue, from: Colour }}`")
            };
            select(Selector::from_yaml(from)?, &option)
        }
        "input" | "type" | "enter_text" | "fill" => match &val {
            Value::String(s) => Action::Input { target: None, text: s.clone(), clear: false, enter: false, secret: false, given: None },
            _ => {
                let text = get_str(&val, "text").or_else(|| get_str(&val, "value")).context("input needs `text`")?;
                let target =
                    ["into", "target", "field", "element"].iter().find_map(|k| get(&val, k)).map(Selector::from_yaml).transpose()?;
                Action::Input {
                    clear: get_bool(&val, "clear").unwrap_or(target.is_some()),
                    enter: get_bool(&val, "enter").unwrap_or(false),
                    secret: get_bool(&val, "secret").unwrap_or(false),
                    given: None,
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
        "double_tap" => Action::MultiTap { target: target_of(&val, &[])?, times: 2, delay: 100 },
        "hide_keyboard" => Action::HideKeyboard,
        "erase_text" => Action::EraseText(val.as_u64().unwrap_or(50) as usize),
        "wait_still" | "wait_for_animation" => Action::WaitStill(timeout.or_else(|| parse_ms(&val)).unwrap_or(15_000)),
        "clear_state" => Action::ClearState,
        "permissions" => {
            let Value::Mapping(m) = &val else { bail!("permissions needs e.g. `{{ all: allow }}` or `{{ camera: deny }}`") };
            Action::Permissions(m.iter().filter_map(|(k, v)| Some((k.as_str()?.to_string(), v.as_str()?.to_lowercase()))).collect())
        }
        "location" => {
            let at = |k: &str| get_str(&val, k).with_context(|| format!("location needs `{k}`"));
            Action::Location(at("latitude")?, at("longitude")?)
        }
        "swipe" | "drag" => match &val {
            Value::String(s) => Action::Swipe(Dir::parse(s)?),
            v if get(v, "direction").is_some() && get(v, "from").is_some() => Action::SwipeFrom {
                from: Selector::from_yaml(get(v, "from").unwrap_or(&Value::Null))?,
                dir: Dir::parse(&get_str(v, "direction").unwrap_or_default())?,
                ms: get(v, "duration").and_then(parse_ms).unwrap_or(300),
            },
            _ => {
                if let Some(d) = get_str(&val, "direction") {
                    Action::Swipe(Dir::parse(&d)?)
                } else {
                    // A position (`50%,80%`), or an element: dragged from one to the other.
                    let pt = |k| -> Result<Selector> {
                        let v = get(&val, k).with_context(|| format!("{key} needs `{k}`"))?;
                        let at = v
                            .as_str()
                            .filter(|s| Selector { point: Some(s.to_string()), ..Default::default() }.resolve_point((100, 100)).is_some());
                        at.map_or_else(|| Selector::from_yaml(v), |s| Ok(Selector { point: Some(s.into()), ..Default::default() }))
                    };
                    Action::SwipePoints { from: pt("from")?, to: pt("to")?, ms: get(&val, "duration").and_then(parse_ms).unwrap_or(300) }
                }
            }
        },
        "scroll" => match val.as_str().map(str::to_string).or_else(|| get_str(&val, "direction")) {
            // "scroll: down" = scroll content down = finger swipes up.
            Some(s) => Action::Swipe(match Dir::parse(&s)? {
                Dir::Down => Dir::Up,
                Dir::Up => Dir::Down,
                d => d,
            }),
            None => Action::Swipe(Dir::Up),
        },
        "scroll_to" | "scroll_until_visible" => Action::ScrollTo {
            target: target_of(&val, &["direction", "max"])?,
            dir: get_str(&val, "direction")
                .map(|d| Dir::parse(&d))
                .transpose()?
                .map(|d| match d {
                    Dir::Down => Dir::Up,
                    Dir::Up => Dir::Down,
                    x => x,
                })
                .unwrap_or(Dir::Up),
            max: get(&val, "max").and_then(Value::as_u64).map_or(SCROLLS, |n| n as usize),
        },
        "back" => Action::Press(Key::Back),
        "home" => Action::Press(Key::Home),
        "enter" | "submit" => Action::Press(Key::Enter),
        "press" | "key" => Action::Press(Key::parse(val.as_str().unwrap_or_default())?),
        "start_recording" | "record" => Action::Record(Some(val.as_str().unwrap_or("recording").into())),
        "stop_recording" => Action::Record(None),
        "compare_screenshot" | "assert_screenshot" => Action::SameScreenshot {
            path: val.as_str().map(str::to_string).or_else(|| get_str(&val, "path")).context("`path` of the picture is needed")?.into(),
            crop: get(&val, "crop").map(Selector::from_yaml).transpose()?,
            least: get(&val, "least").and_then(Value::as_f64).unwrap_or(95.0),
        },
        "match_design" | "compare_design" => Action::MatchDesign(Box::new(crate::design::Step::from_yaml(&val)?)),
        "wait" | "sleep" | "pause" => Action::Wait(parse_ms(&val).unwrap_or(1000)),
        "wait_for" | "wait_until_visible" => Action::WaitFor { target: target_of(&val, &[])?, timeout },
        "assert_visible" | "assert" | "see" | "expect_visible" | "verify" => {
            Action::AssertVisible { target: target_of(&val, &[])?, timeout }
        }
        "assert_not_visible" | "dont_see" | "expect_not_visible" => Action::AssertNotVisible { target: target_of(&val, &[])?, timeout },
        "screenshot" | "capture" => Action::Screenshot(val.as_str().map(str::to_string)),
        "open_link" | "deeplink" | "deep_link" | "open_url" => Action::OpenLink(val.as_str().context("open_link needs a URL")?.into()),
        "expect_api" | "assert_api" => Action::ExpectApi {
            url_contains: get_str(&val, "url_contains")
                .or_else(|| get_str(&val, "url"))
                .or_else(|| val.as_str().map(str::to_string))
                .context("expect_api needs `url_contains`")?,
            method: get_str(&val, "method").map(|m| m.to_uppercase()),
            status: get_str(&val, "status").map(|s| s.trim().parse().context("`status` is a number: 200")).transpose()?,
            timeout,
        },
        "check_ui" | "check" | "assert_no_ui_issues" => Action::CheckUi,
        "network" => Action::Network(parse_condition(&val, Path::new(""))?),
        "device" | "device_settings" | "settings" => Action::Device(parse_settings(&val)?),
        "note" | "comment" | "step" => Action::Note(val.as_str().unwrap_or("").into()),
        other => bail!("unknown step `{other}`"),
    })
}

/// `offline`, `online`, `slow` / `3g`, `2g`, `{ latency: 800ms, kbps: 100 }`, `{ fail: "/orders", status: 503 }`,
/// `{ answer: "/orders", body: { orders: [] } }` or with `file: orders.json` (found from `dir`).
pub fn parse_condition(v: &Value, dir: &Path) -> Result<crate::network::Condition> {
    use crate::network::Condition;
    if let Some(s) = v.as_str() {
        return Ok(match s.trim().to_ascii_lowercase().as_str() {
            "offline" | "off" | "none" | "airplane" => Condition::Offline,
            "online" | "normal" | "on" | "reset" | "wifi" => Condition::Normal,
            "slow" | "3g" => Condition::Slow { latency_ms: 400, kbps: 50 },
            "2g" | "edge" | "very_slow" => Condition::Slow { latency_ms: 1500, kbps: 10 },
            o => bail!(
                "unknown network condition `{o}` (offline, online, slow, 3g, 2g, {{ fail: \"/path\", status: 503 }}, or {{ answer: \"/path\", body: … }})"
            ),
        });
    }
    if let Some(part) = get_str(v, "answer") {
        let status = get(v, "status").and_then(Value::as_u64).unwrap_or(200) as u16;
        let body = match (get(v, "body"), get_str(v, "file")) {
            (Some(Value::String(s)), None) => s.clone(),
            (Some(b), None) => serde_json::to_string(b).context("the body of a network answer")?,
            (None, Some(f)) => {
                let path = dir.join(&f);
                std::fs::read_to_string(&path).with_context(|| format!("the network answer in {}", path.display()))?
            }
            _ => bail!("`answer: \"{part}\"` needs what to answer: `body: {{ orders: [] }}`, or `file: orders.json`"),
        };
        return Ok(Condition::Fail(crate::network::Answer { url_contains: part, status, body: Some(body) }));
    }
    if let Some(part) = get_str(v, "fail") {
        let status = get(v, "status").and_then(Value::as_u64).unwrap_or(500) as u16;
        return Ok(Condition::Fail(crate::network::Answer { url_contains: part, status, body: None }));
    }
    if get(v, "latency").is_some() || get(v, "kbps").is_some() {
        return Ok(Condition::Slow {
            latency_ms: get(v, "latency").and_then(parse_ms).unwrap_or(0),
            kbps: get(v, "kbps").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    bail!("network needs offline, online, slow, {{ fail: \"/path\", status: 503 }}, or {{ answer: \"/path\", body: … }}")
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

/// Where steps are read: the variables they see and the folder files are relative to.
#[derive(Default, Clone)]
struct Place {
    vars: HashMap<String, String>,
    dir: PathBuf,
    depth: usize,
}

fn env_of(v: &Value, vars: &mut HashMap<String, String>) {
    if let Some(Value::Mapping(m)) = get(v, "env") {
        for (k, v) in m {
            if let (Some(k), Some(v)) =
                (k.as_str(), v.as_str().map(str::to_string).or_else(|| Some(serde_yaml::to_string(v).ok()?.trim().to_string())))
            {
                vars.insert(k.to_string(), v);
            }
        }
    }
}

fn parse_steps(list: &[Value], at: &Place) -> Result<Vec<Action>> {
    let mut out = vec![];
    for (i, s) in list.iter().enumerate() {
        let mut action = match parse_block(s, at).with_context(|| format!("step {}", i + 1))? {
            Some(a) => a,
            None => {
                // (Told before the first step runs: a test without its PIN would otherwise stop halfway, with things changed.)
                if let Some(name) = missing(s, &at.vars) {
                    bail!("step {}: {}", i + 1, crate::util::missing_var_help(&name));
                }
                parse_step(&expand(s, &at.vars)).with_context(|| format!("step {}", i + 1))?
            }
        };
        // A Figma token given to the flow (`env`, `-e`) is the design step's, which reads it when it runs.
        if let (Action::MatchDesign(d), Some(t)) = (&mut action, at.vars.get(crate::design::TOKEN_VAR)) {
            d.token = Some(crate::design::Token(t.clone()));
        }
        // Typing a variable named like a secret (`${APP_PASSWORD}`, `${OTP}`) is masked automatically.
        if let Action::Input { secret, given, .. } = &mut action {
            *secret |= serde_yaml::to_string(s).is_ok_and(|raw| crate::util::mentions_secret_var(&raw));
            if let Ok(Action::Input { text, .. }) = parse_step(s) {
                *given = Some(text).filter(|t| t.contains("${"));
            }
        }
        // (Beside the step, or inside its braces.)
        let inside = s.as_mapping().and_then(|m| m.values().next()).filter(|v| v.is_mapping()).unwrap_or(&Value::Null);
        let optional = get_bool(s, "optional").or_else(|| get_bool(inside, "optional")).unwrap_or(false);
        let label = get_str(s, "label").or_else(|| get_str(inside, "label"));
        if optional || label.is_some() {
            action = Action::Block(Box::new(Block { steps: vec![action], optional, label, ..Default::default() }));
        }
        out.push(action);
    }
    Ok(out)
}

/// A map of launch arguments.
pub fn arguments(v: &Value) -> Result<Vec<(String, crate::device::Arg)>> {
    use crate::device::Arg;
    let m = v.as_mapping().context("`arguments` is a map")?;
    m.iter()
        .map(|(k, v)| {
            let k = k.as_str().context("an argument's name must be text")?.to_string();
            let v = match v {
                Value::Bool(b) => Arg::Bool(*b),
                Value::Number(n) => n.as_i64().map_or_else(|| Arg::Real(n.as_f64().unwrap_or_default()), Arg::Int),
                Value::String(s) => Arg::Text(s.clone()),
                _ => bail!("the argument `{k}` must be a text, a number, true or false"),
            };
            Ok((k, v))
        })
        .collect()
}

/// `if`, `repeat`, `retry` and `run`: steps made of other steps.
fn parse_block(step: &Value, at: &Place) -> Result<Option<Action>> {
    let Some((Some(key), val)) = step.as_mapping().and_then(|m| m.iter().next()).map(|(k, v)| (k.as_str(), v)) else { return Ok(None) };
    // (A file is found beside the flow, which only this knows.)
    if key == "network" && get(val, "file").is_some() {
        return Ok(Some(Action::Network(parse_condition(&expand(val, &at.vars), &at.dir)?)));
    }
    let list = |k: &str| get(val, k).and_then(Value::as_sequence).map(|s| parse_steps(s, at)).transpose();
    let conds = |v: &Value| -> Result<Vec<Cond>> {
        let v = expand(v, &at.vars);
        let mut out = vec![];
        for (k, make) in [("visible", Cond::Visible as fn(Selector) -> Cond), ("not_visible", Cond::NotVisible)] {
            if let Some(s) = get(&v, k) {
                out.push(make(Selector::from_yaml(s)?));
            }
        }
        if let Some(p) = get_str(&v, "platform") {
            out.push(Cond::Platform(p.to_lowercase()));
        }
        if out.is_empty() {
            bail!("a condition needs `visible`, `not_visible` or `platform`");
        }
        Ok(out)
    };
    let needed = || list("steps")?.context("`steps` is needed");
    let times = || get(val, "times").and_then(Value::as_u64).map(|n| n as u32);
    const CONDS: [&str; 3] = ["visible", "not_visible", "platform"];
    let kind = key.to_ascii_lowercase().replace([' ', '-'], "_");
    let known: &[&str] = match kind.as_str() {
        "if" | "when" => &[CONDS[0], CONDS[1], CONDS[2], "steps", "else"],
        "repeat" => &["while", "times", "steps"],
        "retry" => &["times", "steps"],
        "run" | "run_flow" => &["file", "env"],
        _ => return Ok(None),
    };
    only(val, known)?;
    beside_step(step)?;
    if let Some(w) = get(val, "while") {
        crate::ui::only_keys(w, &CONDS)?;
    }
    let block = match kind.as_str() {
        "if" | "when" => Block { when: conds(val)?, steps: needed()?, otherwise: list("else")?.unwrap_or_default(), ..Default::default() },
        "repeat" => {
            let whilst = get(val, "while").map(conds).transpose()?.unwrap_or_default();
            if whilst.is_empty() && times().is_none() {
                bail!("repeat needs `times` or `while`");
            }
            Block { whilst, times: times(), steps: needed()?, ..Default::default() }
        }
        "retry" => Block { retries: times().unwrap_or(1), steps: needed()?, ..Default::default() },
        "run" | "run_flow" => {
            let file = val.as_str().map(str::to_string).or_else(|| get_str(val, "file")).context("run needs a flow file")?;
            let path = at.dir.join(&file);
            if at.depth > 20 {
                bail!("flows run each other without end");
            }
            let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
            let mut vars = at.vars.clone();
            env_of(&expand(val, &at.vars), &mut vars);
            let f =
                parse_at(&text, Some(&path), Place { vars, depth: at.depth + 1, ..Default::default() }).with_context(|| file.clone())?;
            let steps = f.steps.into_iter().chain(f.finally).collect();
            Block { steps, label: Some(format!("Run {}", f.name)), ..Default::default() }
        }
        _ => return Ok(None),
    };
    Ok(Some(Action::Block(Box::new(block))))
}

/// A text, or a list of them.
fn one_or_more(v: &Value, key: &str) -> Vec<String> {
    let list = match get(v, key) {
        Some(Value::Sequence(l)) => l.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(s)) => vec![s.as_str()],
        _ => vec![],
    };
    list.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

pub fn parse_flow(text: &str, source: Option<&Path>) -> Result<Flow> {
    if crate::compat::is_flow(text) {
        return crate::compat::parse(text, source);
    }
    parse_at(text, source, Place::default())
}

fn parse_at(text: &str, source: Option<&Path>, mut at: Place) -> Result<Flow> {
    let doc: Value = serde_yaml::from_str(text).context("flow is not valid YAML")?;
    // A bare list of steps is also accepted.
    let (meta, steps) = match &doc {
        Value::Sequence(s) => (Value::Null, s.clone()),
        _ => (doc.clone(), get(&doc, "steps").and_then(Value::as_sequence).cloned().context("flow needs `steps:`")?),
    };
    // (What a flow is given by the one that runs it wins over its own defaults.)
    let given = std::mem::take(&mut at.vars);
    env_of(&meta, &mut at.vars);
    at.vars.extend(given);
    at.dir = source.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let actions = parse_steps(&steps, &at)?;
    let finally = get(&meta, "finally").and_then(Value::as_sequence).map(|s| parse_steps(s, &at)).transpose().context("finally")?;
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
            checks: crate::rules::named_rules(&meta),
            basis: None,
        },
        tags: get(&meta, "tags")
            .and_then(Value::as_sequence)
            .map(|s| s.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
        steps: actions,
        continue_on_failure: get_bool(&meta, "continue_on_failure").unwrap_or(false),
        source: source.map(Path::to_path_buf),
        setup: get_str(&meta, "setup").filter(|x| !x.trim().is_empty()),
        finally: finally.unwrap_or_default(),
        expected_failures: one_or_more(&meta, "expected_failures"),
        needs: one_or_more(&meta, "needs"),
        ..Default::default()
    })
}

/// Expand files/directories into flow files (YAML, or plain-text scenarios). A `setup` folder found inside a
/// folder holds setup flows (see [`Flow::setup`]), which run when a flow needs them, not as tests.
pub fn collect_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = vec![];
    for p in paths {
        if let Some(files) = p.is_dir().then(|| crate::compat::workspace(p)).flatten() {
            out.extend(files);
        } else if p.is_dir() {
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

/// A saved test as it can be asked for on the command line.
#[derive(Debug, Clone, Default)]
pub struct Saved {
    pub path: PathBuf,
    /// The file's name without its extension.
    pub stem: String,
    pub name: String,
    pub feature: String,
    pub id: String,
    pub tags: Vec<String>,
    pub needs: Vec<String>,
}

impl Saved {
    /// Is this the test that `what` names, by its file name, id or name?
    pub fn is(&self, what: &str) -> bool {
        let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let what = plain(what.trim().trim_end_matches(".yaml").trim_end_matches(".yml"));
        !what.is_empty() && [&self.stem, &self.id, &self.name].iter().any(|s| plain(s) == what)
    }
}

pub fn saved(dir: &Path) -> Vec<Saved> {
    // (A folder that is not there yet holds no tests; it is not one itself.)
    if !dir.exists() {
        return vec![];
    }
    collect_files(&[dir.to_path_buf()]).into_iter().map(read_saved).collect()
}

pub fn read_saved(path: PathBuf) -> Saved {
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let yaml = matches!(path.extension().and_then(|x| x.to_str()), Some("yaml" | "yml"));
    // (A file with a mistake is still one that can be asked for: running it says what is wrong.)
    let head = yaml.then(|| serde_yaml::Deserializer::from_str(&text).next()).flatten();
    let head = head.and_then(|d| <Value as serde::Deserialize>::deserialize(d).ok()).unwrap_or(Value::Null);
    let field = |k: &str| get_str(&head, k).unwrap_or_default();
    let tags = get(&head, "tags").and_then(Value::as_sequence).cloned().unwrap_or_default();
    if matches!(path.extension().and_then(|x| x.to_str()), Some("md" | "txt")) {
        // A scenario in words: its `# Title`, `Feature:` and `ID:` lines.
        let (name, feature, case, _) = crate::scenario::meta(&text);
        return Saved {
            stem: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            name: name.unwrap_or_default(),
            feature: feature.unwrap_or_default(),
            id: case.id.unwrap_or_default(),
            tags: vec![],
            needs: vec![],
            path,
        };
    }
    Saved {
        stem: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        name: field("name"),
        feature: field("feature"),
        id: field("id"),
        tags: tags.iter().filter_map(|t| t.as_str().map(str::to_string)).collect(),
        needs: one_or_more(&head, "needs"),
        path,
    }
}

fn words_of(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// "activation" and "activate", "payments" and "payment": one word with another ending.
fn nearly(a: &str, b: &str) -> bool {
    let same = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    a == b || same >= 4 && a.chars().count() - same <= 3 && b.chars().count() - same <= 3
}

/// Whether some saved test has every word of `text`, or one nearly the same ("cart removal" for "Cart: remove").
pub fn says_all(dir: &Path, text: &str) -> bool {
    let asked = words_of(text);
    !asked.is_empty()
        && saved(dir).iter().any(|t| {
            let has = words_of(&format!("{} {} {}", t.stem, t.name, t.feature));
            asked.iter().all(|w| has.iter().any(|h| nearly(w, h)))
        })
}

fn list(tests: &[&Saved], p: Paint) -> String {
    let wide = tests.iter().map(|t| t.stem.chars().count()).max().unwrap_or(0);
    let line = |t: &&Saved| {
        let feature = if t.feature.is_empty() { String::new() } else { p.muted(&format!("  [{}]", t.feature)) };
        format!("  {}  {}{feature}", p.accent(&format!("{:<wide$}", t.stem)), t.name).trim_end().to_string() + "\n"
    };
    tests.iter().map(line).collect()
}

/// The same for choosing between a few, with their tags: they tell the one that pays from the one that stops before.
fn choices(tests: &[&Saved]) -> String {
    let tags = |t: &&Saved| if t.tags.is_empty() { String::new() } else { format!("  ({})", t.tags.join(", ")) };
    list(tests, Paint::PLAIN).lines().zip(tests).map(|(l, t)| format!("{l}{}\n", tags(t))).collect()
}

/// The saved tests in `dir`, for choosing one.
pub fn list_saved(dir: &Path, p: Paint) -> String {
    list(&saved(dir).iter().collect::<Vec<_>>(), p)
}

/// What `graphene run <what>` means: files and folders as they are, `all`, and names of the saved tests in `dir`. A
/// test is asked for by its file name, id or name, a set by its feature or tag, in any case and without punctuation.
/// A part of a name is enough where only one test has it; with several none is run, as it may be one that pays.
pub fn pick(dir: &Path, what: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let mut tests: Option<Vec<Saved>> = None;
    let mut out: Vec<PathBuf> = vec![];
    for w in what {
        let text = w.to_string_lossy();
        // (A path that is not there is reported as such when it is read.)
        // ("Card / cash" and "Version 2.0" may be the names of tests.)
        let mut named = || {
            let same = |s: &str| plain(s) == plain(&text);
            let tests = tests.get_or_insert_with(|| saved(dir));
            !plain(&text).is_empty() && tests.iter().any(|t| same(&t.name) || same(&t.feature) || t.tags.iter().any(|x| same(x)))
        };
        if w.exists() || (w.components().count() > 1 || w.extension().is_some()) && (dir.join(w).is_file() || !named()) {
            let saved = dir.join(w);
            out.push(if !w.exists() && saved.is_file() { saved } else { w.clone() });
            continue;
        }
        let tests = tests.get_or_insert_with(|| saved(dir));
        let want = plain(&text);
        let of = |f: &dyn Fn(&Saved) -> bool| tests.iter().filter(|t| f(t)).collect::<Vec<_>>();
        let same = |s: &str| !want.is_empty() && plain(s) == want;
        let part = |s: &str| !want.is_empty() && plain(s).contains(&want);
        // (A feature is all of its tests, also where one of them has its name. That one's file name with `.yaml` is it alone.)
        let feature = of(&|t| same(&t.feature));
        // "photos" for the feature "Shared photos", when no other feature has the word.
        let says = |s: &str| !want.is_empty() && s.split(|c: char| !c.is_alphanumeric()).any(|x| plain(x) == want);
        let named = of(&|t| says(&t.feature));
        let one = named.first().is_some_and(|f| named.iter().all(|t| plain(&t.feature) == plain(&f.feature)));
        let exact = [
            if feature.len() > 1 { feature.clone() } else { vec![] },
            of(&|t| same(&t.stem)),
            of(&|t| same(&t.id) || same(&t.name)),
            if want == "all" { of(&|_| true) } else { vec![] },
            of(&|t| same(&t.feature) || t.tags.iter().any(|x| same(x))),
            if one { named } else { vec![] },
        ];
        if let Some(found) = exact.iter().find(|l| !l.is_empty()) {
            out.extend(found.iter().map(|t| t.path.clone()));
            continue;
        }
        let parts = [of(&|t| part(&t.stem)), of(&|t| part(&t.name) || part(&t.feature))];
        match parts.iter().find(|l| !l.is_empty()).map(Vec::as_slice) {
            Some([one]) => out.push(one.path.clone()),
            Some(many) => bail!("\"{text}\" can be {} tests, so nothing was run. Name one of them:\n{}", many.len(), choices(many)),
            None if tests.is_empty() => bail!("there is no file \"{text}\", and there are no saved tests in {}", dir.display()),
            None => {
                // The words in any order ("activate cart" for "Cart: activate it"), then words that are nearly the same.
                let asked = words_of(&text);
                let found = |t: &Saved, same: &dyn Fn(&str, &str) -> bool| {
                    let has = words_of(&format!("{} {} {}", t.stem, t.name, t.feature));
                    asked.iter().filter(|w| has.iter().any(|h| same(w, h))).count()
                };
                let exact = of(&|t| !asked.is_empty() && found(t, &|a, b| a == b) == asked.len());
                if let [one] = exact[..] {
                    out.push(one.path.clone());
                    continue;
                }
                // (A guess is named, never run: it may be one that pays.)
                let best = tests.iter().map(|t| found(t, &nearly)).max().unwrap_or(0);
                let close = of(&|t| best > 0 && found(t, &nearly) == best);
                if close.is_empty() || close.len() > 12 {
                    bail!("there is no test \"{text}\". The saved tests:\n{}", list(&tests.iter().collect::<Vec<_>>(), Paint::PLAIN));
                }
                let run = if let [one] = close[..] { format!("\nRun it: graphene run {}", one.stem) } else { "\nName one of them.".into() };
                bail!("there is no test \"{text}\", so nothing was run. Did you mean:\n{}{run}", choices(&close))
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    Ok(out)
}

/// The saved tests that are called `text` in full, in any case and without punctuation: all of a feature, or one by its
/// file name, id or name.
pub fn called(tests: &[Saved], text: &str) -> Vec<PathBuf> {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let want = plain(text);
    let of = |f: &dyn Fn(&Saved) -> bool| tests.iter().filter(|t| f(t)).map(|t| t.path.clone()).collect::<Vec<_>>();
    let feature = of(&|t| !want.is_empty() && plain(&t.feature) == want);
    let one = of(&|t| t.is(text));
    if feature.len() > 1 || one.is_empty() { feature } else { one }
}

/// The shortest thing to type after `graphene run` for exactly these tests, or nothing when it takes more than one word.
pub fn word_for(dir: &Path, files: &[PathBuf]) -> Option<String> {
    let real = |l: &[PathBuf]| l.iter().map(|p| p.canonicalize().unwrap_or(p.clone())).collect::<std::collections::BTreeSet<_>>();
    let first = read_saved(files.first()?.clone());
    let mut words = vec!["all".to_string(), first.feature.clone()];
    if files.len() == 1 {
        let name = first.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        words = vec![first.stem.clone(), name];
    }
    let want = real(files);
    words.into_iter().find(|w| !w.is_empty() && !w.starts_with('-') && pick(dir, &[w.into()]).is_ok_and(|f| real(&f) == want))
}

/// The name of a run of every saved test.
pub const ALL_TESTS: &str = "all-tests";

/// What a run of these files is called: after the file when it is one, else after what they are together (every saved
/// test in `dir`, one feature, one folder), never after the first of them.
pub fn set_name(dir: &Path, files: &[PathBuf]) -> String {
    let text = |s: Option<&std::ffi::OsStr>| s.map(|x| x.to_string_lossy().trim_start_matches('.').to_string()).filter(|s| !s.is_empty());
    let first = match files {
        [] => return "run".into(),
        [one] => return text(one.file_stem()).unwrap_or_else(|| "run".into()),
        [first, ..] => first,
    };
    let real = |p: &PathBuf| p.canonicalize().unwrap_or_else(|_| p.clone());
    let asked: std::collections::HashSet<PathBuf> = files.iter().map(real).collect();
    let all = collect_files(&[dir.to_path_buf()]);
    if !all.is_empty() && all.iter().all(|f| asked.contains(&real(f))) {
        return ALL_TESTS.into();
    }
    let features: Vec<String> = files.iter().map(|f| read_saved(f.clone()).feature).collect();
    if !features[0].is_empty() && features.iter().all(|f| *f == features[0]) {
        return features[0].clone();
    }
    let folder =
        first.parent().filter(|d| files.iter().all(|f| f.parent() == Some(d)) && collect_files(&[d.to_path_buf()]).len() == files.len());
    folder.and_then(|d| text(real(&d.to_path_buf()).file_name())).unwrap_or_else(|| format!("{}-tests", files.len()))
}

/// The flows that carry one of the tags `only` (when there are any) and none of `not`.
pub fn with_tags(files: Vec<PathBuf>, only: &[String], not: &[String]) -> Vec<PathBuf> {
    if only.is_empty() && not.is_empty() {
        return files;
    }
    let has = |tags: &[String], list: &[String]| tags.iter().any(|t| list.iter().any(|x| x.trim().eq_ignore_ascii_case(t)));
    let tags = |p: &PathBuf| -> Vec<String> {
        // (The header is enough: a flow with a mistake further down is still run, and its mistake reported.)
        let Ok(text) = std::fs::read_to_string(p) else { return vec![] };
        let head = serde_yaml::Deserializer::from_str(&text).next().and_then(|d| <Value as serde::Deserialize>::deserialize(d).ok());
        let list = head.as_ref().and_then(|h| get(h, "tags")).and_then(Value::as_sequence).cloned().unwrap_or_default();
        list.iter().filter_map(|t| t.as_str().map(str::to_string)).collect()
    };
    files
        .into_iter()
        .filter(|p| {
            let t = tags(p);
            (only.is_empty() || has(&t, only)) && !has(&t, not)
        })
        .collect()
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
    fn a_test_can_answer_instead_of_the_server() {
        use crate::network::Condition;
        let dir = std::env::temp_dir().join(format!("graphene-answer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("empty.json"), "[]").unwrap();
        let read = |step: &str| parse_flow(&format!("name: A\nsteps:\n  - network: {step}\n"), Some(&dir.join("a.yaml"))).map(|f| f.steps);
        let answer = |step: &str| match read(step).unwrap().remove(0) {
            Action::Network(Condition::Fail(a)) => (a.status, a.body.unwrap()),
            a => panic!("{a:?}"),
        };
        assert_eq!(answer("{ answer: /orders, body: { orders: [1] } }"), (200, r#"{"orders":[1]}"#.into()));
        assert_eq!(answer("{ answer: /orders, status: 404, body: gone }"), (404, "gone".into()));
        assert_eq!(answer("{ answer: /orders, file: empty.json }"), (200, "[]".into()));
        assert!(read("{ answer: /orders }").is_err());
        assert!(format!("{:#}", read("{ answer: /orders, file: none.json }").unwrap_err()).contains("none.json"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn steps_made_from_words_get_values_and_are_recorded_with_the_names() {
        let step = |t: &str| crate::scenario::compile(t).actions().remove(0);
        // (HOME is set everywhere the tests run.)
        let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"));
        let (Ok(home), Ok(_)) = (home, std::env::var("HOME")) else { return };
        let mut a = step("enter \"${HOME}\" into Search");
        let given = a.give_values().unwrap();
        assert!(matches!(&a, Action::Input { text, secret: false, .. } if *text == home), "{a:?}");
        assert_eq!(given, [(home.clone(), "${HOME}".to_string())]);
        let mut seen = step("verify \"${HOME}\" is shown");
        let given = seen.give_values().unwrap();
        let mut kept = crate::record::step_value(&seen, None).unwrap();
        crate::record::replace_texts(&mut kept, &|t| given.iter().find(|(now, _)| now == t).map(|(_, raw)| raw.clone()));
        let kept = serde_yaml::to_string(&kept).unwrap();
        assert!(kept.contains("${HOME}") && !kept.contains(&home), "{kept}");
        let missing = step("enter \"${GRAPHENE_NO_SUCH_VALUE}\" into Search").give_values().unwrap_err().to_string();
        assert!(missing.contains("GRAPHENE_NO_SUCH_VALUE is not set"), "{missing}");
    }

    #[test]
    fn a_scenario_in_words_is_found_by_its_title_feature_and_id() {
        let d = std::env::temp_dir().join(format!("graphene-words-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("01-basic.md"), "# Find a lamp\nFeature: Search\nID: SE_1\n\n1. Open the app\n").unwrap();
        let t = &saved(&d)[0];
        assert_eq!((t.stem.as_str(), t.name.as_str(), t.feature.as_str(), t.id.as_str()), ("01-basic", "Find a lamp", "Search", "SE_1"));
        for asked in ["Search", "find a lamp", "SE_1"] {
            assert_eq!(pick(&d, &[PathBuf::from(asked)]).unwrap(), [d.join("01-basic.md")], "{asked}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_test_names_the_failures_it_makes_on_purpose() {
        let f =
            parse_flow("name: Old coupon\nexpected_failures: [\"/coupons/apply\", \" \", \"Coupon expired\"]\nsteps:\n  - launch\n", None)
                .unwrap();
        assert_eq!(f.expected_failures, ["/coupons/apply", "Coupon expired"]);
        assert_eq!(parse_flow("name: Pay\nneeds: add-product\nsteps:\n  - launch\n", None).unwrap().needs, ["add-product"]);
        let one = parse_flow("name: One\nexpected_failures: /orders\nsteps:\n  - launch\n", None).unwrap();
        assert_eq!(one.expected_failures, ["/orders"]);
        assert!(parse_flow("name: None\nsteps:\n  - launch\n", None).unwrap().expected_failures.is_empty());
    }

    #[test]
    fn tests_are_asked_for_by_name() {
        let dir = std::env::temp_dir().join(format!("graphene-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, head) in [
            ("cart-add", "name: Add to cart\nfeature: Cart\nid: CART_001\ntags: [smoke]"),
            ("cart-pay", "name: Pay for the cart\nfeature: Cart"),
            ("orders", "name: Order history\nfeature: Orders"),
            ("all-orders-sync", "name: Sync\nfeature: Orders"),
        ] {
            std::fs::write(dir.join(format!("{file}.yaml")), format!("{head}\nsteps:\n  - launch\n")).unwrap();
        }
        let pick = |w: &[&str]| -> Result<Vec<String>> {
            let l = pick(&dir, &w.iter().map(PathBuf::from).collect::<Vec<_>>())?;
            Ok(l.iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect())
        };
        assert_eq!(pick(&["cart-pay"]).unwrap(), ["cart-pay"]);
        assert_eq!(pick(&["Cart Pay"]).unwrap(), ["cart-pay"]);
        assert_eq!(pick(&["cart_001"]).unwrap(), ["cart-add"]);
        assert_eq!(pick(&["pay"]).unwrap(), ["cart-pay"], "a part that only one has");
        assert_eq!(pick(&["history"]).unwrap(), ["orders"]);
        assert_eq!(pick(&["orders"]).unwrap(), ["all-orders-sync", "orders"], "a feature is all of its tests");
        assert_eq!(pick(&["orders.yaml"]).unwrap(), ["orders"], "and its file only that one");
        assert_eq!(pick(&["Cart"]).unwrap(), ["cart-add", "cart-pay"], "a feature");
        assert_eq!(pick(&["smoke", "cart-add"]).unwrap(), ["cart-add"], "once");
        assert_eq!(pick(&["all"]).unwrap().len(), 4);
        let e = pick(&["car"]).unwrap_err().to_string();
        assert!(e.contains("2 tests") && e.contains("nothing was run") && e.contains("cart-pay  Pay for the cart  [Cart]"), "{e}");
        assert!(pick(&["login"]).unwrap_err().to_string().contains("no test \"login\""));
        assert!(pick(&["-"]).is_err());
        // The words in another order; and another form of one, which is a guess and is not run.
        assert_eq!(pick(&["pay cart"]).unwrap(), ["cart-pay"]);
        let e = pick(&["cart adding"]).unwrap_err().to_string();
        assert!(e.contains("cart-add") && e.contains("nothing was run"), "{e}");
        let e = pick(&["cart payments"]).unwrap_err().to_string();
        assert!(e.contains("nothing was run") && e.contains("cart-add  Add to cart  [Cart]  (smoke)"), "{e}");
        std::fs::write(dir.join("gift.yaml"), "name: Activate a card\nfeature: Gift cards\ntags: [pays]\nsteps: [launch]\n").unwrap();
        let e = pick(&["card activation"]).unwrap_err().to_string();
        assert!(e.contains("gift  Activate a card  [Gift cards]  (pays)") && e.contains("Run it: graphene run gift"), "{e}");
        assert!(!e.contains("orders"), "only the close ones: {e}");
        assert_eq!(pick(&["other/login.yaml"]).unwrap(), ["login"], "a path stays one");
        std::fs::write(dir.join("either.yaml"), "name: Card / cash 2.0\nsteps: [launch]\n").unwrap();
        assert_eq!(pick(&["Card / cash 2.0"]).unwrap(), ["either"], "and a name with a slash is one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_variable_is_told_before_anything_runs() {
        let e = parse_flow("name: Pay\nsteps:\n  - tap: Pay\n  - keypad: \"${SURELY_UNSET_PIN_7}\"\n", None).unwrap_err();
        let e = format!("{e:#}");
        assert!(e.contains("step 2") && e.contains("SURELY_UNSET_PIN_7 is not set"), "{e}");
        assert!(parse_flow("env: { PIN: \"\" }\nsteps:\n  - keypad: \"${PIN}\"\n", None).is_ok(), "set, and empty");
    }

    #[test]
    fn picks_flows_by_tag() {
        let dir = std::env::temp_dir().join(format!("graphene-tags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [
            ("a.yaml", "name: a\ntags: [smoke]\nsteps: [launch]\n"),
            ("b.yaml", "appId: x\ntags:\n  - Smoke\n  - slow\n---\n- launchApp\n"),
            ("c.yaml", "name: c\nsteps: [launch]\n"),
        ];
        let paths: Vec<PathBuf> =
            files.iter().map(|(n, t)| (dir.join(n), t)).map(|(p, t)| std::fs::write(&p, t).map(|()| p).unwrap()).collect();
        let pick = |only: &[&str], not: &[&str]| -> String {
            let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            with_tags(paths.clone(), &v(only), &v(not)).iter().filter_map(|p| p.file_stem()?.to_str()).collect()
        };
        assert_eq!(
            (pick(&[], &[]), pick(&["smoke"], &[]), pick(&["smoke"], &["slow"]), pick(&[], &["smoke"])),
            ("abc".into(), "ab".into(), "a".into(), "c".into())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn steps_made_of_steps() {
        let dir = std::env::temp_dir().join(format!("graphene-blocks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("login.yaml"), "name: Sign in\nenv: { WHO: guest }\nsteps:\n  - input: { into: User, text: \"${WHO}\" }\n")
            .unwrap();
        let text = r#"
steps:
  - if: { visible: "Skip", steps: [{ tap: Skip }], else: [back] }
  - repeat: { times: 2, steps: [{ swipe: left }] }
  - run: { file: login.yaml, env: { WHO: admin } }
  - tap: "Not now"
    optional: true
finally:
  - stop
"#;
        let f = parse_flow(text, Some(&dir.join("main.yaml"))).unwrap();
        let said: Vec<String> = f.steps.iter().map(Action::describe).collect();
        assert_eq!(said, ["If \"Skip\" is visible: Tap \"Skip\"", "2 times: Swipe left", "Run Sign in", "Tap \"Not now\""]);
        assert!(matches!(&f.steps[2], Action::Block(b) if b.steps[0].describe().contains("admin")));
        assert!(matches!(&f.steps[3], Action::Block(b) if b.optional));
        assert_eq!(f.finally.len(), 1);
        for bad in ["- repeat: { steps: [back] }", "- if: { steps: [back] }", "- run: nowhere.yaml"] {
            assert!(parse_flow(bad, Some(&dir.join("x.yaml"))).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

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
        unsafe {
            std::env::set_var("GRAPHENE_TEST_APP_PIN", "246810");
            std::env::set_var("GRAPHENE_TEST_PASSWORD", "not a real one");
        }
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
    fn a_project_without_tests_lists_none() {
        let dir = std::env::temp_dir().join(format!("graphene-no-flows-{}", std::process::id()));
        assert_eq!(list_saved(&dir, Paint::PLAIN), "");
        assert_eq!(word_for(&dir, &[]), None);
        let why = pick(&dir, &[PathBuf::from("login")]).unwrap_err().to_string();
        assert!(why.contains("no saved tests"), "{why}");
    }

    #[test]
    fn a_run_of_several_tests_is_not_named_after_the_first() {
        let dir = std::env::temp_dir().join(format!("graphene-setname-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, feature: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("name: {name}\nfeature: {feature}\nsteps: [launch]\n")).unwrap();
            p
        };
        let (a, b, c) = (file("add.yaml", "Cart"), file("remove.yaml", "Cart"), file("sign-in.yaml", "Login"));
        assert_eq!(set_name(&dir, &[a.clone(), b.clone(), c.clone()]), ALL_TESTS);
        assert_eq!(set_name(&dir, &[a.clone(), b.clone()]), "Cart");
        assert_eq!(set_name(&dir, &[a.clone(), c.clone()]), "2-tests");
        assert_eq!(set_name(&dir, std::slice::from_ref(&c)), "sign-in");
        // A folder of tests that is not where the saved ones are.
        let folder = dir.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(set_name(&dir.join("none"), &[a, b, c]), folder);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn setup_folders_are_not_tests() {
        let dir = std::env::temp_dir().join(format!("graphene-collect-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("setup")).unwrap();
        std::fs::create_dir_all(dir.join("cart")).unwrap();
        for f in ["a.yaml", "setup/login.yaml", "cart/b.yaml", "notes.json"] {
            std::fs::write(dir.join(f), "steps: [launch]").unwrap();
        }
        let got = collect_files(std::slice::from_ref(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, [dir.join("a.yaml"), dir.join("cart").join("b.yaml")]);
    }

    #[test]
    fn rejects_unknown() {
        assert!(parse_flow("steps:\n  - fly: away\n", None).is_err());
    }

    #[test]
    fn a_key_that_means_nothing_is_refused() {
        let err = |step: &str| {
            let flow = format!("steps:\n  - {step}\n");
            format!("{:#}", parse_flow(&flow, None).map(|f| f.steps.len()).expect_err(step))
        };
        // Ignored, each of these would be a check that always passes, or a tap on anything at all.
        assert!(err("assert_visible: { txt: Welcome }").contains("unknown key `txt`, did you mean `text`?"));
        assert!(err("tap: { txt: Welcome, enabled: true }").contains("`txt`"));
        assert!(err("tap: { text: Add, nextto: Mug }").contains("did you mean `next_to`?"));
        assert!(err("tap: { text: Add, next_to: { txt: Mug } }").contains("`txt`"));
        assert!(err("assert_visible: {}").contains("say which element"));
        assert!(err("assert_visible: { timeout: 5s }").contains("say which element"));
        assert!(err("wait_for: { target: Home, timout: 5s }").contains("did you mean `timeout`?"));
        assert!(err("assert_visible: { text: Home, timeout: soon }").contains("`timeout` is a time"));
        assert!(err("input: { into: Email, text: a, entr: true }").contains("did you mean `enter`?"));
        assert!(err("expect_api: { url_contains: /pay, stauts: 200 }").contains("did you mean `status`?"));
        assert!(err("expect_api: { url_contains: /pay, status: ok }").contains("`status` is a number"));
        assert!(err("assert_visible: Home\n    timeout: 5s").contains("indent it under `assert_visible:`"));
        assert!(err("if: { visibel: Home, steps: [back] }").contains("did you mean `visible`?"));
        assert!(err("repeat: { while: { visibel: More }, steps: [back] }").contains("did you mean `visible`?"));
        // What the docs show, and what goes with a step.
        let steps = [
            "tap: { any: Add to cart, next_to: Mug }",
            "assert_visible: { any: Total, says: $24.00 }",
            "assert_visible: { target: { id: home }, timeout: 2s }",
            "scroll_to: { target: Terms, direction: down, max: 3 }",
            "scroll_to: { text: Terms, max: 3 }",
            "scroll: { direction: up }",
            "expect_api: { url: /pay, status: \"201\" }",
            "tap: { text: Skip, optional: true }",
            "tap: Skip\n    optional: true\n    label: Skip the tour",
        ];
        for s in steps {
            parse_flow(&format!("steps:\n  - {s}\n"), None).unwrap_or_else(|e| panic!("{s}: {e:#}"));
        }
        let flow = parse_flow("steps:\n  - tap: { text: Skip, optional: true }\n  - scroll: { direction: up }\n", None).unwrap();
        assert!(matches!(&flow.steps[0], Action::Block(b) if b.optional), "optional inside the braces counts too");
        assert!(matches!(flow.steps[1], Action::Swipe(Dir::Down)));
        let Action::Tap(sel) = &parse_flow("steps: [{ tap: { any: Add, next_to: Mug } }]", None).unwrap().steps[0].clone() else {
            panic!()
        };
        assert_eq!(sel.any.as_deref(), Some("Add"));
    }
}
