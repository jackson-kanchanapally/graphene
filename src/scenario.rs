//! Plain-English scenarios.
//!
//! "Open the app, tap 'Sign in', enter 'qa@x.com' into Email and verify
//! 'Welcome' is shown." Common phrasing compiles straight to steps with no
//! LLM (fast, deterministic, free). Anything the compiler can't map is
//! handed to an AI: the built-in agent (`ai:` in config) or the AI harness
//! driving graphene over MCP.

use regex_lite::Regex;
use std::sync::OnceLock;

use crate::device::Key;
use crate::flow::{Action, Dir, parse_ms};
use crate::ui::Selector;

#[derive(Debug, Clone)]
pub struct Clause {
    pub text: String,
    pub action: Option<Action>,
}

#[derive(Debug, Clone)]
pub struct Compiled {
    pub clauses: Vec<Clause>,
}

impl Compiled {
    pub fn complete(&self) -> bool {
        !self.clauses.is_empty() && self.clauses.iter().all(|c| c.action.is_some())
    }
    pub fn unresolved(&self) -> Vec<&str> {
        self.clauses.iter().filter(|c| c.action.is_none()).map(|c| c.text.as_str()).collect()
    }
    /// Why a sentence's Figma link can't be compared with ("… is not a link to a Figma frame"): AI could not
    /// mend a link either, so this is said instead of asking for it.
    pub fn bad_figma_link(&self) -> Option<String> {
        self.unresolved().into_iter().find_map(|c| {
            let at = c.to_lowercase().find("https://")?;
            let url = c[at..].split_whitespace().next()?.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '"', '\'']);
            url.contains("figma.com/").then(|| crate::design::Link::parse(url).err().map(|e| format!("\"{c}\": {e:#}")))?
        })
    }
    pub fn actions(&self) -> Vec<Action> {
        self.clauses.iter().filter_map(|c| c.action.clone()).collect()
    }
    pub fn plan(&self) -> String {
        self.clauses
            .iter()
            .enumerate()
            .map(|(i, c)| match &c.action {
                Some(a) => format!("{}. {}  →  {}", i + 1, c.text, a.describe()),
                None => format!("{}. {}  →  (needs AI interpretation)", i + 1, c.text),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Split free text into clauses: lines, numbered/bulleted items, sentences, "then".
pub fn split(text: &str) -> Vec<String> {
    static BULLET: OnceLock<Regex> = OnceLock::new();
    static THEN: OnceLock<Regex> = OnceLock::new();
    let bullet = BULLET.get_or_init(|| Regex::new(r"^\s*(?:[-*•]|\d+[.)]|step\s*\d+\s*[:.)-]?)\s*").unwrap());
    let then = THEN.get_or_init(|| {
        Regex::new(r"(?i)(?:,?\s+and\s+then\s+|,\s*then\s+|\.\s+then\s+|;\s*|\s+then\s+|\.\s+|,\s+and\s+|\s+and\s+|,\s+)").unwrap()
    });
    let mut out = vec![];
    for line in text.lines() {
        let line = bullet.replace(line, "");
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for part in split_outside_quotes(line, then) {
            let p = part.trim().trim_end_matches(['.', ',']).trim();
            if !p.is_empty() {
                out.push(p.to_string());
            }
        }
    }
    out
}

const VERBS: &[&str] = &[
    "tap",
    "click",
    "press",
    "enter",
    "type",
    "verify",
    "check",
    "confirm",
    "ensure",
    "scroll",
    "swipe",
    "wait",
    "go",
    "open",
    "select",
    "fill",
    "launch",
    "close",
    "take",
    "expect",
    "assert",
    "long-press",
    "hover",
    "choose",
    "pick",
    "visit",
    "search",
    "make",
    "hit",
    "toggle",
    "navigate",
    "write",
    "put",
    "populate",
    "kill",
    "quit",
    "pause",
    "sleep",
    "screenshot",
];

/// Words that begin a step and are also common in a screen's text ("Start date", "Set up", "Back"): no reason to
/// split a sentence after a comma, but one that follows a comma is likely a step [`split`] left joined to another.
const AMBIGUOUS_VERBS: &[&str] = &["start", "run", "stop", "set", "back", "move", "input", "long", "i", "should"];

/// A clause that still holds a step after a comma or semicolon outside quotes: "open the app, start the
/// timer". Compiling it as one step would do one of the two and drop the other without a word (or pick a quoted text
/// out of the middle of it and tap that), so it is left for a person or an AI to say more plainly.
fn holds_another_step(clause: &str) -> bool {
    static SEP: OnceLock<Regex> = OnceLock::new();
    let sep = SEP.get_or_init(|| Regex::new(r"[,;]\s*").unwrap());
    let quoted = quoted_bytes(clause);
    sep.find_iter(clause).filter(|m| !quoted[m.start()]).any(|m| {
        let next = clause[m.end()..].split_whitespace().next().unwrap_or("").to_ascii_lowercase();
        VERBS.contains(&next.as_str()) || AMBIGUOUS_VERBS.contains(&next.as_str())
    })
}

/// For each byte of `line`: is it inside a quoted string? (An apostrophe in a word, "don't", opens none.)
fn quoted_bytes(line: &str) -> Vec<bool> {
    let mut quoted = vec![false; line.len() + 1];
    let mut q: Option<char> = None;
    for (i, c) in line.char_indices() {
        match q {
            Some(open) if c == open || (open == '“' && c == '”') => q = None,
            None if c == '"' || c == '“' || (c == '\'' && line[..i].chars().last().is_none_or(|p| !p.is_alphanumeric())) => q = Some(c),
            _ => {}
        }
        quoted[i..i + c.len_utf8()].fill(q.is_some());
    }
    quoted
}

/// Regex split that never cuts inside quoted strings.
fn split_outside_quotes(line: &str, re: &Regex) -> Vec<String> {
    let quoted = quoted_bytes(line);
    let mut parts = vec![];
    let mut last = 0;
    for m in re.find_iter(line) {
        if quoted[m.start()] {
            continue;
        }
        // A bare "and" only separates steps when an action verb follows it.
        let sep = m.as_str().trim().to_ascii_lowercase();
        if sep == "and" || sep == ", and" || sep == "," {
            let next = line[m.end()..].split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            if !VERBS.contains(&next.as_str()) {
                continue;
            }
        }
        parts.push(line[last..m.start()].to_string());
        last = m.end();
    }
    parts.push(line[last..].to_string());
    parts
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(|c| c == '"' || c == '\'' || c == '“' || c == '”' || c == '`').trim().to_string()
}

/// Remove trailing UI nouns: "the Login button" -> "Login".
fn target(s: &str) -> String {
    // A quoted string inside a phrase is the target: the message 'Invalid password'.
    static INNER: OnceLock<Regex> = OnceLock::new();
    let inner = INNER.get_or_init(|| Regex::new(r#"(?:^|\s)["“'`]([^"”`]+?)["”'`](?:\s|$)"#).unwrap());
    if let Some(c) = inner.captures(s.trim()) {
        return c[1].trim().to_string();
    }
    static NOUN: OnceLock<Regex> = OnceLock::new();
    let re = NOUN.get_or_init(|| Regex::new(r"(?i)^(?:the|a|an)\s+|\s+(?:button|tab|link|icon|option|item|menu|field|text ?box|input|label|text|screen|page|card|toggle|switch|checkbox)$").unwrap());
    let quoted = s.trim().starts_with(['"', '\'', '“', '`']);
    let mut t = unquote(s);
    if !quoted {
        for _ in 0..2 {
            t = re.replace_all(&t, "").trim().to_string();
        }
    }
    unquote(&t)
}

/// "the Colour drop-down" → "Colour".
fn dropdown(s: &str) -> String {
    static NOUN: OnceLock<Regex> = OnceLock::new();
    let re = NOUN.get_or_init(|| Regex::new(r"(?i)\s+(?:drop-?\s?down|list|select(?:or| box)?|picker|menu)$").unwrap());
    target(&re.replace(s.trim(), ""))
}

struct Rule {
    re: Regex,
    build: fn(&regex_lite::Captures) -> Option<Action>,
}

fn rules() -> &'static Vec<Rule> {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let r = |p: &str, build: fn(&regex_lite::Captures) -> Option<Action>| Rule { re: Regex::new(&format!("(?i)^{p}$")).unwrap(), build };
        let q = r#"("[^"]+"|'[^']+'|“[^”]+”|`[^`]+`)"#;
        vec![
            r(r"(?:open|launch|start|run)\s+(?:the\s+)?app(?:lication)?(?:\s+(?:fresh|freshly|from scratch|with (?:a )?(?:clean|fresh) (?:state|install)))?", |c| Some(Action::Launch { clear_state: c[0].to_lowercase().contains("fresh") || c[0].to_lowercase().contains("clean") || c[0].to_lowercase().contains("scratch") })),
            r(r"(?:close|kill|stop|quit)\s+(?:the\s+)?app(?:lication)?", |_| Some(Action::Stop)),
            r(r"(?:go\s+back|navigate\s+back|press\s+(?:the\s+)?back(?:\s+button)?|back)", |_| Some(Action::Press(Key::Back))),
            r(r"(?:go\s+(?:to\s+(?:the\s+)?)?home(?:\s+screen)?|press\s+home)", |_| Some(Action::Press(Key::Home))),
            r(r"(?:press|hit|tap)\s+(?:the\s+)?(?:enter|return|submit|done)(?:\s+key)?", |_| Some(Action::Press(Key::Enter))),
            // "check the screen matches the design https://www.figma.com/design/…"
            r(r"(?:verify|check|confirm|ensure|assert|make sure|compare)\b.*?(https://(?:www\.)?figma\.com/\S+|\S+\.svg[.,;:!?)']*)", |c| {
                // (Not the full stop or comma the sentence puts after the link.)
                let url = unquote(&c[1]).trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '"', '\'']).to_string();
                Some(Action::MatchDesign(Box::new(crate::design::Step::from_yaml(&serde_yaml::Value::String(url)).ok()?)))
            }),
            // "check the screen matches the design": the closest of the frames sent from Figma with the graphene plugin
            r(r"(?:verify|check|confirm|ensure|assert|make sure|compare)\s+(?:that\s+)?(?:the\s+|this\s+)?(?:screen|page|ui|layout)\s+(?:matches|match|looks like|is like|follows|with|to|against)\s+(?:the\s+|its\s+)?(?:figma(?:\s+design)?|(?:figma\s+)?designs?(?:\s+(?:in|from|on)\s+figma)?)", |_| {
                Some(Action::MatchDesign(Box::new(crate::design::Step::from_yaml(&serde_yaml::Value::Null).ok()?)))
            }),
            r(r"(?:take\s+(?:a\s+)?)?screenshot(?:\s+(?:of|named|called)\s+(.+))?", |c| Some(Action::Screenshot(c.get(1).map(|m| unquote(m.as_str()))))),
            r(r"(?:open|visit|go to)\s+(?:the\s+)?(?:deep\s*link|link|url|page|address)\s+(\S*[/:.]\S*)", |c| Some(Action::OpenLink(unquote(&c[1])))),
            r(r"(?:open|visit|go to|navigate to)\s+(https?://\S+|/\S*)", |c| Some(Action::OpenLink(unquote(&c[1])))),
            r(&format!(r"(?:select|choose|pick)\s+(?:the\s+option\s+)?{q}\s+(?:from|in|as|for)\s+(?:the\s+)?(.+)"), |c| Some(crate::flow::select(Selector::any(&dropdown(&c[2])), &unquote(&c[1])))),
            r(r"(?:hover|move the mouse)\s+(?:over\s+)?(.+)", |c| Some(Action::Hover(Selector::any(&target(&c[1]))))),
            r(r"(?:wait|pause|sleep)(?:\s+for)?\s+(\d+(?:\.\d+)?)\s*(ms|milliseconds?|s|secs?|seconds?)?", |c| {
                let n: f64 = c[1].parse().ok()?;
                let ms = if c.get(2).is_some_and(|u| u.as_str().starts_with('m')) { n } else { n * 1000.0 };
                Some(Action::Wait(ms as u64))
            }),
            r(r"wait\s+(?:for|until)\s+(.+?)(?:\s+(?:is|are|to be|to)\s+(?:shown|visible|displayed|present|appears?|loaded))?(?:\s+(?:appears?|shows?|loads?))?", |c| Some(Action::WaitFor { target: Selector::any(&target(&c[1])), timeout: Some(15000) })),
            // Input: enter "x" in/into the Email field
            r(&format!(r"(?:enter|type|input|write|put)\s+{q}\s+(?:in|into|on|in the|for)\s+(.+)"), |c| Some(Action::Input { target: Some(Selector::any(&target(c[2].trim_start_matches("the ")))), text: unquote(&c[1]), clear: true, enter: false, secret: false })),
            // fill the Email field with "x" / set Email to "x"
            r(&format!(r"(?:fill(?:\s+in)?|set|populate|enter)\s+(.+?)\s+(?:with|to|as)\s+{q}"), |c| Some(Action::Input { target: Some(Selector::any(&target(&c[1]))), text: unquote(&c[2]), clear: true, enter: false, secret: false })),
            r(&format!(r"(?:enter|type|input|write)\s+{q}"), |c| Some(Action::Input { target: None, text: unquote(&c[1]), clear: false, enter: false, secret: false })),
            r(r"(?:search\s+for)\s+(.+)", |c| Some(Action::Input { target: None, text: unquote(&c[1]), clear: false, enter: true, secret: false })),
            r(r"scroll\s+(?:down\s+|up\s+)?(?:to|until)\s+(?:you\s+see\s+)?(.+?)(?:\s+(?:is\s+)?(?:visible|shown|appears))?", |c| {
                let dir = if c[0].to_lowercase().contains(" up ") { Dir::Down } else { Dir::Up };
                Some(Action::ScrollTo { target: Selector::any(&target(&c[1])), dir, max: 12 })
            }),
            r(r"scroll\s+(up|down|left|right)(?:\s+(?:a bit|once|the (?:page|list|screen)))?", |c| Some(Action::Swipe(match c[1].to_lowercase().as_str() { "down" => Dir::Up, "up" => Dir::Down, "left" => Dir::Right, _ => Dir::Left }))),
            r(r"swipe\s+(up|down|left|right)(?:\s+on\s+.+)?", |c| Some(Action::Swipe(Dir::parse(&c[1]).ok()?))),
            r(r"(?:long[\s-]?press|press\s+and\s+hold|tap\s+and\s+hold)\s+(?:on\s+)?(.+)", |c| Some(Action::LongPress(Selector::any(&target(&c[1]))))),
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)\s+(?:that\s+)?(?:the\s+)?(?:api|request|call|endpoint)\s+(?:to\s+)?(\S+)\s+(?:returns|responds with|gives|is)\s+(\d{3})", |c| Some(Action::ExpectApi { url_contains: unquote(&c[1]), method: None, status: c[2].parse().ok(), timeout: None })),
            r(r"(?:verify|check|confirm|ensure|assert|make sure)\s+(?:that\s+)?(?:there\s+(?:are|is)\s+)?no\s+(?:errors?|ui issues?|issues?|problems?|crash(?:es)?)(?:\s+(?:are|is)\s+(?:shown|visible|displayed))?(?:\s+on\s+(?:the\s+)?screen)?", |_| Some(Action::CheckUi)),
            // negative assertion
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)?\s*(?:that\s+)?(.+?)\s+(?:is not|isn't|are not|aren't|should not be|shouldn't be|does not|doesn't)\s+(?:shown|visible|displayed|present|appear)(?:\s+anymore)?", |c| Some(Action::AssertNotVisible { target: Selector::any(&target(&c[1])), timeout: Some(5000) })),
            r(r"(?:verify|check|confirm|ensure|make sure)\s+(?:that\s+)?(?:i\s+)?(?:don't|do not|cannot|can't)\s+see\s+(.+)", |c| Some(Action::AssertNotVisible { target: Selector::any(&target(&c[1])), timeout: Some(5000) })),
            // positive assertion
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)\s+(?:that\s+)?(?:the\s+)?(?:screen|page|app)\s+(?:shows|displays|contains)\s+(.+)", |c| Some(Action::AssertVisible { target: Selector::any(&target(&c[1])), timeout: Some(10000) })),
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)?\s*(?:that\s+)?(.+?)\s+(?:is|are|should be|gets|get)\s+(?:shown|visible|displayed|present|appears?|on (?:the )?screen)", |c| Some(Action::AssertVisible { target: Selector::any(&target(&c[1])), timeout: Some(10000) })),
            r(r"(?:verify|check|confirm|ensure|make sure)\s+(?:that\s+)?(?:i\s+)?(?:can\s+)?see\s+(.+)", |c| Some(Action::AssertVisible { target: Selector::any(&target(&c[1])), timeout: Some(10000) })),
            r(r"(?:i\s+)?should\s+see\s+(.+)", |c| Some(Action::AssertVisible { target: Selector::any(&target(&c[1])), timeout: Some(10000) })),
            r(&format!(r"(?:verify|check|expect|assert)\s+{q}"), |c| Some(Action::AssertVisible { target: Selector::any(&unquote(&c[1])), timeout: Some(10000) })),
            // Taps last: they are the most permissive.
            r(r"(?:tap|click|press|select|choose|hit|open|toggle|check)\s+(?:on\s+)?(.+)", |c| {
                let t = target(&c[1]);
                // Avoid swallowing descriptive goals like "open the app and log in".
                if t.split_whitespace().count() > 5 && !c[1].trim_start().starts_with(['"', '\'', '“']) {
                    return None;
                }
                Some(Action::Tap(Selector::any(&t)))
            }),
        ]
    })
}

pub fn compile_clause(text: &str) -> Option<Action> {
    let t = text.trim();
    // Raw YAML-ish steps are allowed too ("tap: Login").
    if let Some((k, _)) = t.split_once(':') {
        if !k.contains(' ') {
            if let Ok(v) = serde_yaml::from_str::<serde_yaml::Value>(t) {
                if let Ok(a) = crate::flow::parse_step(&v) {
                    return Some(a);
                }
            }
        }
    }
    if holds_another_step(t) {
        return None;
    }
    // A sentence with a Figma link or a design file is a comparison with that design, or nothing: never a tap on its
    // words.
    let lower = t.to_lowercase();
    let figma = lower.contains("figma.com/") || lower.contains(".svg");
    for rule in rules() {
        if let Some(c) = rule.re.captures(t) {
            if let Some(a) = (rule.build)(&c) {
                if let Action::Wait(0) = a {
                    continue;
                }
                if figma && !matches!(a, Action::MatchDesign(_)) {
                    return None;
                }
                return Some(a);
            }
        }
    }
    // "wait 2s" style handled by parse_ms
    if let Some(rest) = t.strip_prefix("wait ") {
        return parse_ms(&serde_yaml::Value::String(rest.into())).map(Action::Wait);
    }
    None
}

pub fn compile(text: &str) -> Compiled {
    Compiled { clauses: split(text).into_iter().map(|t| Clause { action: compile_clause(&t), text: t }).collect() }
}

/// Front matter for scenario files: `# Title`, `Feature: X` (or `Module:`), `Scenario: Y`, and the test-case lines
/// `ID:`, `Precondition:`, `Expected:`, `Priority:` and `Checks:` (the rules it checks).
pub fn meta(text: &str) -> (Option<String>, Option<String>, crate::flow::TestCase, String) {
    let mut name = None;
    let mut feature = None;
    let mut case = crate::flow::TestCase::default();
    let mut body = vec![];
    // `Key: value`, the key matched without case.
    let field = |l: &str, keys: &[&str]| -> Option<String> {
        let (k, v) = l.split_once(':')?;
        let k = k.trim().to_ascii_lowercase();
        keys.contains(&k.as_str()).then(|| v.trim().to_string()).filter(|v| !v.is_empty())
    };
    for line in text.lines() {
        let l = line.trim();
        if let Some(t) = l.strip_prefix("# ") {
            name.get_or_insert_with(|| t.trim().to_string());
        } else if let Some(f) = field(l, &["feature", "module"]) {
            feature = Some(f);
        } else if let Some(n) = field(l, &["scenario"]) {
            name = Some(n);
        } else if let Some(x) = field(l, &["id", "test case id", "test case"]) {
            case.id = Some(x);
        } else if let Some(x) = field(l, &["precondition", "pre-condition", "preconditions", "pre-conditions"]) {
            case.precondition = Some(x);
        } else if let Some(x) = field(l, &["expected", "expected result", "expected results"]) {
            case.expected = Some(x);
        } else if let Some(x) = field(l, &["priority"]) {
            case.priority = Some(x);
        } else if let Some(x) = field(l, &["checks", "rules"]).filter(|x| x.split(',').all(|r| !r.trim().contains(' '))) {
            case.checks = x.split(',').map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        } else {
            body.push(line);
        }
    }
    (name, feature, case, body.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(t: &str) -> Action {
        compile_clause(t).unwrap_or_else(|| panic!("did not compile: {t}"))
    }

    #[test]
    fn test_case_lines_are_read_from_scenarios() {
        let (name, feature, case, body) = meta(
            "# Pay a bill\nModule: Payments\nID: PAY_007\nPre-condition: Signed in\nExpected result: Paid is shown\nPriority: High\n1. Tap \"Pay\"",
        );
        assert_eq!(name.as_deref(), Some("Pay a bill"));
        assert_eq!(feature.as_deref(), Some("Payments"));
        assert_eq!(case.id.as_deref(), Some("PAY_007"));
        assert_eq!(case.precondition.as_deref(), Some("Signed in"));
        assert_eq!(case.expected.as_deref(), Some("Paid is shown"));
        assert_eq!(case.priority.as_deref(), Some("High"));
        assert_eq!(body.trim(), "1. Tap \"Pay\"");
    }

    #[test]
    fn splits_sentences() {
        let s = split("1. Open the app\n2. Tap \"Sign in\", then enter \"a@b.c\" into the Email field and verify \"Welcome\" is shown.");
        assert_eq!(s, vec!["Open the app", "Tap \"Sign in\"", "enter \"a@b.c\" into the Email field", "verify \"Welcome\" is shown"]);
    }

    #[test]
    fn quotes_protect_separators() {
        let s = split("Tap \"Save, then exit\" then go back");
        assert_eq!(split("Open the app, enter 'a' into Email, tap Login"), vec!["Open the app", "enter 'a' into Email", "tap Login"]);
        assert_eq!(split("Verify Apples, Pears is shown"), vec!["Verify Apples, Pears is shown"]);
        assert_eq!(s, vec!["Tap \"Save, then exit\"", "go back"]);
    }

    #[test]
    fn compiles_common_phrases() {
        assert!(matches!(one("Open the app fresh"), Action::Launch { clear_state: true }));
        assert!(matches!(one("launch the app"), Action::Launch { clear_state: false }));
        match one("Tap the Login button") {
            Action::Tap(s) => assert_eq!(s.any.as_deref(), Some("Login")),
            o => panic!("{o:?}"),
        }
        match one("click on \"Add to cart\"") {
            Action::Tap(s) => assert_eq!(s.any.as_deref(), Some("Add to cart")),
            o => panic!("{o:?}"),
        }
        match one("enter \"qa@x.com\" into the Email field") {
            Action::Input { target, text, .. } => {
                assert_eq!(text, "qa@x.com");
                assert_eq!(target.unwrap().any.as_deref(), Some("Email"));
            }
            o => panic!("{o:?}"),
        }
        match one("fill Password with 'secret1'") {
            Action::Input { target, text, .. } => {
                assert_eq!(text, "secret1");
                assert_eq!(target.unwrap().any.as_deref(), Some("Password"));
            }
            o => panic!("{o:?}"),
        }
        match one("verify \"Welcome back\" is displayed") {
            Action::AssertVisible { target, .. } => assert_eq!(target.any.as_deref(), Some("Welcome back")),
            o => panic!("{o:?}"),
        }
        match one("the error message 'Invalid password' should not be visible") {
            Action::AssertNotVisible { target, .. } => assert_eq!(target.any.as_deref(), Some("Invalid password")),
            o => panic!("{o:?}"),
        }
        match one("I should see Order confirmed") {
            Action::AssertVisible { target, .. } => assert_eq!(target.any.as_deref(), Some("Order confirmed")),
            o => panic!("{o:?}"),
        }
        assert!(matches!(one("scroll down"), Action::Swipe(Dir::Up)));
        match one("scroll down to \"Privacy policy\"") {
            Action::ScrollTo { target, .. } => assert_eq!(target.any.as_deref(), Some("Privacy policy")),
            o => panic!("{o:?}"),
        }
        assert!(matches!(one("wait 2 seconds"), Action::Wait(2000)));
        assert!(matches!(one("go back"), Action::Press(Key::Back)));
        assert!(matches!(one("verify no errors are shown"), Action::CheckUi));
        assert!(matches!(one("check that the API /login returns 200"), Action::ExpectApi { status: Some(200), .. }));
        assert!(matches!(one("tap: Login"), Action::Tap(_)));
    }

    #[test]
    fn a_figma_link_compares_the_screen_with_its_design() {
        let url = "https://www.figma.com/design/AbC123/My-App?node-id=12-345";
        for said in [
            format!("check the screen matches the design {url}"),
            format!("compare the page with {url}."),
            format!("verify it looks like ({url})"),
        ] {
            match compile_clause(&said) {
                Some(Action::MatchDesign(d)) => assert_eq!(d.figma, url),
                other => panic!("{said}: {other:?}"),
            }
        }
        match compile_clause("check the screen matches the design designs/home.svg.") {
            Some(Action::MatchDesign(d)) => assert_eq!(d.figma, "designs/home.svg"),
            other => panic!("{other:?}"),
        }
        // No link: the frames sent from Figma with the graphene plugin.
        for s in ["check the screen matches the design", "verify that the page matches its Figma design", "compare the screen with figma"] {
            match compile_clause(s) {
                Some(Action::MatchDesign(d)) => assert_eq!(d.figma, "", "{s}"),
                other => panic!("{s}: {other:?}"),
            }
        }
        // A link that is not to a frame (copied wrong, or with "…" in it) is not a tap on the sentence's words.
        assert!(compile_clause("check the screen matches the design https://www.figma.com/design/…?node-id=1-2").is_none());
        assert!(compile_clause("check https://www.figma.com/design/AbC123/My-App").is_none());
        let c = compile("open the app, check the screen matches the design https://www.figma.com/design/…?node-id=1-2.");
        assert!(c.bad_figma_link().is_some_and(|e| e.contains("is not a link to a Figma frame")), "{:?}", c.bad_figma_link());
    }

    #[test]
    fn a_step_after_a_comma_is_never_swallowed_by_the_one_before() {
        // "search" was not known to start a step: "open the app, search for 'mug'" stayed one clause, and the tap rule
        // tapped the quoted "mug" out of its middle. The search was never made, and the test passed.
        assert_eq!(
            split("open the app, search for 'mug' and verify 'Coffee mug' is shown"),
            vec!["open the app", "search for 'mug'", "verify 'Coffee mug' is shown"]
        );
        assert!(matches!(one("search for 'mug'"), Action::Input { target: None, enter: true, .. }));
        // ("make sure" would have checked "Welcome" and skipped the tap.)
        assert_eq!(split("tap 'Login', make sure 'Welcome' is shown"), vec!["tap 'Login'", "make sure 'Welcome' is shown"]);
        // A word that starts a step and is also common on screens is not split at, but not compiled as one step either.
        assert_eq!(split("open the app, start the timer"), vec!["open the app, start the timer"]);
        assert!(compile_clause("open the app, start the timer").is_none());
        assert!(compile_clause("tap 'Save', set Email to 'a@b.c'").is_none());
        // A comma that only lists texts, or is quoted, is no second step.
        assert!(matches!(one("Verify Apples, Pears is shown"), Action::AssertVisible { .. }));
        assert!(matches!(one("tap 'Save, then set up'"), Action::Tap(_)));
    }

    #[test]
    fn leaves_vague_goals_to_ai() {
        assert!(compile_clause("log in with a valid account and buy the cheapest item").is_none());
        let c = compile("Open the app\nComplete onboarding using any valid details");
        assert!(!c.complete());
        assert_eq!(c.unresolved(), vec!["Complete onboarding using any valid details"]);
    }

    #[test]
    fn what_the_readme_shows_works_without_ai() {
        let readme = include_str!("../README.md").replace("\r\n", "\n");
        let block = |from: &str, lang: &str| {
            let rest = &readme[readme.find(from).unwrap()..];
            let rest = &rest[rest.find(&format!("```{lang}\n")).unwrap() + lang.len() + 4..];
            rest[..rest.find("```").unwrap()].to_string()
        };
        let table = &readme[readme.find("| To | Write |").unwrap()..];
        let phrases = table[..table.find("\n\n").unwrap()].lines().skip(2).flat_map(|l| l.split('`').skip(1).step_by(2));
        let quoted = readme
            .lines()
            .filter(|l| l.trim_start_matches("$ ").starts_with("graphene test \"") && !l.contains("new user"))
            .map(|l| l.split('"').nth(1).unwrap());
        for text in phrases.chain(quoted) {
            let c = compile(text);
            assert!(c.complete() && !c.clauses.is_empty(), "{text}: {}", c.plan());
        }
        // SAFETY: test-only variables, not read by other tests.
        unsafe {
            std::env::set_var("TEST_PASSWORD", "not a real one");
        }
        let file = compile(&meta(&block("use a text file such as", "markdown")).3);
        assert!(file.complete(), "{}", file.plan());
        assert_eq!(crate::flow::parse_flow(&block("### 3. Write a YAML flow", "yaml"), None).unwrap().steps.len(), 6);
        let taps = format!("steps:\n{}", block("**Choosing an element.**", "yaml"));
        assert_eq!(crate::flow::parse_flow(&taps, None).unwrap().steps.len(), 3);
    }
}
