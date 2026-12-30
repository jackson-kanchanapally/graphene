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
                None => format!("{}. {}  →  (not understood)", i + 1, c.text),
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
    "see",
    "tick",
    "clear",
    "refresh",
    "reload",
    "switch",
    "log",
    "login",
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
            None if c == '"' || c == '“' || c == '`' || (c == '\'' && line[..i].chars().last().is_none_or(|p| !p.is_alphanumeric())) => {
                q = Some(c)
            }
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
    let re = NOUN.get_or_init(|| Regex::new(r"(?i)^(?:the|a|an)\s+|\s+(?:button|tab|link|icon|option|item|menu|field|text ?box|input|label|text|screen|page|card|toggle|switch|(?:check|radio)?\s?box)$").unwrap());
    let quoted = s.trim().starts_with(['"', '\'', '“', '`']);
    let mut t = unquote(s);
    if !quoted {
        for _ in 0..2 {
            t = re.replace_all(&t, "").trim().to_string();
        }
    }
    unquote(&t)
}

/// "the Login button" → `Login`, "the second 'Add'" → the second one, "'Add' next to 'Mug'" → that one. `None` when the words
/// say something about which one is meant that graphene does not know: the test would use another one without a word.
fn selector(s: &str) -> Option<Selector> {
    static BESIDE: OnceLock<Regex> = OnceLock::new();
    let beside = BESIDE.get_or_init(|| {
        Regex::new(r"(?i)\s+(next to|beside|near|(?:to the )?left of|(?:to the )?right of|above|below|under|underneath|inside)\s+").unwrap()
    });
    let s = s.trim();
    let quoted = quoted_bytes(s);
    // (Only with quotes: "Stand by me" and "Under 18" are names.)
    let place = beside.captures_iter(s).find(|c| {
        let m = c.get(0).unwrap();
        !quoted[m.start()] && (quoted[..m.start()].contains(&true) || quoted[m.end()..].contains(&true))
    });
    let Some(c) = place else { return named(s) };
    let m = c.get(0).unwrap();
    let (mut sel, other) = (named(&s[..m.start()])?, Some(Box::new(named(&s[m.end()..])?)));
    match c[1].to_lowercase().trim_start_matches("to the ") {
        "left of" => sel.left_of = other,
        "right of" => sel.right_of = other,
        "above" => sel.above = other,
        "below" | "under" | "underneath" => sel.below = other,
        "inside" => sel.child_of = other,
        _ => sel.next_to = other,
    }
    Some(sel)
}

/// "first", "2nd", "third"…: the place, counted from 0.
fn ordinal(w: &str) -> Option<usize> {
    let w = w.to_lowercase();
    let words = ["first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth"];
    words.iter().position(|x| *x == w).or_else(|| {
        let n = ["st", "nd", "rd", "th"].iter().find_map(|e| w.strip_suffix(e))?;
        n.parse::<usize>().ok()?.checked_sub(1)
    })
}

/// A name with what is said around it: nouns ("the message 'Saved'", "'Save' button") add nothing, a place counts, and
/// anything else is not understood.
fn named(s: &str) -> Option<Selector> {
    static NOUNS: OnceLock<Regex> = OnceLock::new();
    let nouns = NOUNS.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:(?:button|tab|link|icon|option|item|menu|field|text|text ?box|input|label|message|title|heading|toggle|switch|(?:check|radio)?\s?box|row|card|banner|section|product|entry)s?)?\s*(?:(?:on|in)\s+(?:the|this)\s+(?:[\w-]+\s+){0,2}(?:page|screen|app|form|dialog|popup|modal|window))?$",
        )
        .unwrap()
    });
    let s = s.trim();
    let quoted = quoted_bytes(s);
    let mut words = s.split_whitespace();
    let (first, second) = (words.next()?, words.next());
    let the = first.eq_ignore_ascii_case("the");
    let nth = if the { second.and_then(ordinal) } else { ordinal(first) };
    let Some(open) = quoted.iter().position(|q| *q) else {
        // "the second Add to cart" is a place; "First name", and "the first name field", are names.
        let rest = nth.filter(|_| the).map(|n| (n, s.split_whitespace().skip(2).collect::<Vec<_>>().join(" ")));
        return match rest.filter(|(_, r)| !r.is_empty() && !r.to_lowercase().starts_with("name")) {
            Some((n, r)) => Some(Selector { index: Some(n), ..Selector::any(&target(&r)) }),
            None => Some(target(s)).filter(|t| !t.is_empty()).map(|t| Selector::any(&t)),
        };
    };
    // (The closing quote is the first byte after the opening one that is not marked.)
    let close = (open..s.len()).find(|i| !quoted[*i])?;
    let end = close + s[close..].chars().next()?.len_utf8();
    let name = unquote(&s[open..end]);
    if name.is_empty() || quoted[end..].contains(&true) || !nouns.is_match(s[end..].trim()) {
        return None;
    }
    // Before the name: "the message", "on the second".
    let telling = ["last", "every", "all", "both", "any", "each", "other", "another", "bottom", "top", "no", "not", "without", "either"];
    let mut index = None;
    for w in s[..open].split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()) {
        if telling.contains(&w.as_str()) {
            return None;
        }
        index = ordinal(&w).or(index);
    }
    Some(Selector { index, ..Selector::any(&name) })
}

/// What "X is Y" checks: a state ("enabled"), or what the screen says for X. `None` when Y is an opinion or an event that
/// no text on the screen would show ("correct", "added").
fn is_what(name: &str, value: &str) -> Option<Selector> {
    let mut sel = selector(name.trim())?;
    let said = value.trim();
    let bare = said.to_lowercase();
    let (not, state) = bare.strip_prefix("not ").map_or((false, bare.as_str()), |r| (true, r));
    match state {
        "enabled" | "active" | "clickable" => sel.enabled = Some(!not),
        "disabled" | "inactive" | "greyed out" | "grayed out" => sel.enabled = Some(not),
        "checked" | "ticked" | "turned on" | "switched on" | "on" => sel.checked = Some(!not),
        "unchecked" | "unticked" | "turned off" | "switched off" | "off" => sel.checked = Some(not),
        "selected" => sel.selected = Some(!not),
        "unselected" => sel.selected = Some(not),
        _ => {
            let quoted = quoted_bytes(said)[0];
            let words = said.split_whitespace().count();
            let opinion = [
                "correct",
                "right",
                "ok",
                "okay",
                "fine",
                "good",
                "valid",
                "invalid",
                "done",
                "wrong",
                "there",
                "gone",
                "same",
                "different",
                "present",
                "visible",
                "hidden",
                "shown",
                "open",
                "closed",
                "true",
                "false",
            ];
            let event = ["ed", "ful", "ing", "ly", "ive"].iter().any(|e| state.ends_with(e));
            if not
                || !quoted
                    && (words > 3 || !said.contains(|c: char| c.is_ascii_digit()) && (words > 1 || event || opinion.contains(&state)))
            {
                return None;
            }
            sel.says = Some(unquote(said));
        }
    }
    Some(sel)
}

/// "the Colour drop-down" → "Colour".
fn dropdown(s: &str) -> String {
    static NOUN: OnceLock<Regex> = OnceLock::new();
    let re = NOUN.get_or_init(|| Regex::new(r"(?i)\s+(?:drop-?\s?down|list|select(?:or| box)?|picker|menu)$").unwrap());
    target(&re.replace(s.trim(), ""))
}

/// A value typed without quotes: something no word would be ("qa@example.com", "42", "${NAME}").
fn plain_value(v: &str) -> Option<String> {
    v.contains(|c: char| !c.is_alphabetic()).then(|| v.to_string())
}

/// The name of one thing, not a goal: quoted, or a few words without "and".
fn short(s: &str, words: usize) -> bool {
    quoted_bytes(s).contains(&true)
        || s.split_whitespace().count() <= words && !s.to_lowercase().contains(" and ") && !s.contains(['>', '/'])
}

/// One line that says several steps: "tap 'Add' twice", "tap 'A' and 'B'", "verify 'A', 'B' and 'C' are shown".
fn expand(clause: String) -> Vec<String> {
    static TIMES: OnceLock<Regex> = OnceLock::new();
    static LIST: OnceLock<Regex> = OnceLock::new();
    let times = TIMES.get_or_init(|| {
        Regex::new(r"(?i)^((?:tap|click|press|hit|swipe|scroll|go back)\b.*?)\s+(once|twice|thrice|(\d+|two|three|four|five|six|seven|eight|nine|ten)\s*(?:times|x))$").unwrap()
    });
    let list = LIST.get_or_init(|| {
        let q = r#"(?:"[^"]+"|'[^']+'|“[^”]+”|`[^`]+`)"#;
        Regex::new(&format!(
            r#"(?i)^((?:tap|click|press|select|choose|verify|check|confirm|ensure|assert|expect|make sure|see|i |should|don't)[^'"“`]*)({q}(?:(?:\s*,\s*(?:and\s+)?|\s+and\s+){q})+)([^'"“`]*)$"#
        ))
        .unwrap()
    });
    if let Some(c) = times.captures(&clause).filter(|c| !quoted_bytes(&clause)[c.get(2).unwrap().start()]) {
        let words = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
        let n = match (c[2].to_lowercase().as_str(), c.get(3)) {
            ("once", _) => 1,
            ("twice", _) => 2,
            ("thrice", _) => 3,
            (_, Some(n)) => n.as_str().parse().ok().or_else(|| words.iter().position(|w| *w == n.as_str().to_lowercase())).unwrap_or(0),
            _ => 0,
        };
        // (More than that is a mistake, or a test nobody waits for.)
        if (1..=30).contains(&n) {
            return vec![c[1].to_string(); n];
        }
    }
    if let Some(c) = list.captures(&clause) {
        let quoted = quoted_bytes(&c[2]);
        let (mut texts, mut from) = (vec![], None);
        for (i, ch) in c[2].char_indices() {
            match (quoted[i], from) {
                (true, None) => from = Some(i),
                (false, Some(f)) => {
                    texts.push(c[2][f..i + ch.len_utf8()].to_string());
                    from = None;
                }
                _ => {}
            }
        }
        let rest = c[3].trim();
        if !rest.starts_with("in ") && !rest.starts_with("from ") && !c[1].trim_end().ends_with(" between") {
            return texts.iter().map(|t| format!("{}{t} {rest}", &c[1]).trim().to_string()).collect();
        }
    }
    vec![clause]
}

/// How to say a step that was not understood, for the person who wrote it.
pub fn hint(clause: &str) -> String {
    let t = clause.trim();
    let lower = t.to_lowercase();
    let first = lower.split_whitespace().next().unwrap_or("").to_string();
    let after = |w: &str| t.get(w.len()..).unwrap_or("").trim().trim_start_matches("the ").trim_matches(['"', '\'', '“', '”']).to_string();
    let has = |w: &str| format!(" {lower} ").contains(&format!(" {w} "));
    if first.starts_with("log") || first == "sign" {
        return "one step for each field: enter 'qa@example.com' into Email, enter '${TEST_PASSWORD}' into Password, tap 'Log in'".into();
    }
    if has("page") && (has("on") || has("be")) {
        return "name a text that only that page shows: verify 'Your orders' is shown".into();
    }
    if ["enter", "type", "fill", "input", "write", "put", "set"].contains(&first.as_str()) {
        return "put what to type in quotes: enter 'blue lamp' into Search".into();
    }
    if first == "check" && t.split_whitespace().count() <= 4 && !has("is") {
        let x = after("check");
        return format!("to look for it: verify '{x}' is shown · to tick it: tap '{x}'");
    }
    if ["check", "verify", "confirm", "ensure", "assert", "expect", "make"].contains(&first.as_str()) {
        return "name the text the screen must show, in quotes: verify 'Total $12.00' is shown".into();
    }
    if ["last", "every", "all", "both", "each"].iter().any(|w| has(w)) || t.matches(['"', '\'']).count() > 2 {
        return "say which one it is: tap the second 'Add to cart' · tap 'Add to cart' next to 'Mug'".into();
    }
    if !VERBS.contains(&first.as_str()) && t.split_whitespace().count() <= 4 {
        return format!("say what to do with it: tap '{t}' · verify '{t}' is shown");
    }
    "one action, with the text from the screen in quotes: tap 'Sign in' · enter 'x' into Email · verify 'Welcome' is shown".into()
}

/// The text with the passwords in it covered: they are typed, and named nowhere.
pub fn masked(text: &str) -> String {
    let mut out = text.to_string();
    for c in compile(text).clauses {
        if let Some(Action::Input { target: Some(t), text: typed, .. }) = c.action {
            let secret = [&t.any, &t.text, &t.id, &t.desc].into_iter().flatten().any(|n| crate::util::is_password_name(n));
            if secret && !typed.is_empty() && !typed.contains("${") {
                out = out.replace(&c.text, &c.text.replacen(&typed, crate::flow::MASK, 1));
            }
        }
    }
    out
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
        let token = r#"([^\s'"“”`]+)"#;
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
            r(r"(?:hover|move the mouse)\s+(?:over\s+)?(.+)", |c| Some(Action::Hover(selector(&c[1])?))),
            r(r"(?:wait|pause|sleep)(?:\s+for)?\s+(\d+(?:\.\d+)?)\s*(ms|milliseconds?|s|secs?|seconds?)?", |c| {
                let n: f64 = c[1].parse().ok()?;
                let ms = if c.get(2).is_some_and(|u| u.as_str().starts_with('m')) { n } else { n * 1000.0 };
                Some(Action::Wait(ms as u64))
            }),
            r(r"wait\s+(?:for|until)\s+(.+?)(?:\s+(?:is|are|to be|to)\s+(?:shown|visible|displayed|present|appears?|loaded))?(?:\s+(?:appears?|shows?|loads?))?", |c| Some(Action::WaitFor { target: selector(&c[1])?, timeout: Some(15000) })),
            // Input: enter "x" in/into the Email field
            r(&format!(r"(?:enter|type|input|write|put)\s+{q}\s+(?:in|into|on|in the|for)\s+(.+)"), |c| Some(Action::Input { target: Some(selector(c[2].trim_start_matches("the "))?), text: unquote(&c[1]), clear: true, enter: false, secret: false, given: None })),
            // fill the Email field with "x" / set Email to "x"
            r(&format!(r"(?:fill(?:\s+in)?|set|populate|enter)\s+(.+?)\s+(?:with|to|as)\s+{q}"), |c| Some(Action::Input { target: Some(selector(&c[1])?), text: unquote(&c[2]), clear: true, enter: false, secret: false, given: None })),
            // The same with a value that can only be one: "enter qa@example.com into Email". ("enter details into the form" is not.)
            r(&format!(r"(?:enter|type|input|write|put)\s+{token}\s+(?:in|into|on|for)\s+(.+)"), |c| Some(Action::Input { target: Some(selector(c[2].trim_start_matches("the "))?), text: plain_value(&c[1])?, clear: true, enter: false, secret: false, given: None })),
            r(&format!(r"(?:fill(?:\s+in)?|populate)\s+(.+?)\s+(?:with|as)\s+{token}"), |c| Some(Action::Input { target: Some(selector(&c[1])?), text: plain_value(&c[2])?, clear: true, enter: false, secret: false, given: None })),
            r(&format!(r"(?:clear|empty)\s+(?:the\s+)?(?:{q}(?:\s+(?:field|box|input))?|(.+?)\s+(?:field|box|input))"), |c| Some(Action::Input { target: Some(Selector::any(&unquote(c.get(1).or(c.get(2))?.as_str()))), text: String::new(), clear: true, enter: false, secret: false, given: None })),
            r(r"(?:refresh|reload)(?:\s+(?:the\s+)?(?:page|screen|app|browser))?", |_| Some(Action::Press(Key::Reload))),
            r(&format!(r"(?:enter|type|input|write)\s+{q}"), |c| Some(Action::Input { target: None, text: unquote(&c[1]), clear: false, enter: false, secret: false, given: None })),
            r(&format!(r"search\s+{q}"), |c| Some(Action::Input { target: None, text: unquote(&c[1]), clear: false, enter: true, secret: false, given: None })),
            r(r"(?:search\s+for)\s+(.+)", |c| Some(Action::Input { target: None, text: unquote(&c[1]), clear: false, enter: true, secret: false, given: None })),
            r(r"scroll\s+(?:down\s+|up\s+)?(?:to|until)\s+(?:you\s+see\s+)?(.+?)(?:\s+(?:is\s+)?(?:visible|shown|appears))?", |c| {
                let dir = if c[0].to_lowercase().contains(" up ") { Dir::Down } else { Dir::Up };
                Some(Action::ScrollTo { target: selector(&c[1])?, dir, max: crate::flow::SCROLLS })
            }),
            r(r"scroll\s+(up|down|left|right)(?:\s+(?:a bit|once|the (?:page|list|screen)))?", |c| Some(Action::Swipe(match c[1].to_lowercase().as_str() { "down" => Dir::Up, "up" => Dir::Down, "left" => Dir::Right, _ => Dir::Left }))),
            r(r"swipe\s+(up|down|left|right)(?:\s+on\s+(?:the\s+)?(?:screen|page))?", |c| Some(Action::Swipe(Dir::parse(&c[1]).ok()?))),
            r(r"swipe\s+(up|down|left|right)\s+(?:on|from)\s+(.+)", |c| Some(Action::SwipeFrom { from: selector(&c[2])?, dir: Dir::parse(&c[1]).ok()?, ms: 300 })),
            r(r"(?:long[\s-]?press|press\s+and\s+hold|tap\s+and\s+hold)\s+(?:on\s+)?(.+)", |c| Some(Action::LongPress(selector(&c[1])?))),
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)\s+(?:that\s+)?(?:the\s+)?(?:api|request|call|endpoint)\s+(?:to\s+)?(\S+)\s+(?:returns|responds with|gives|is)\s+(\d{3})", |c| Some(Action::ExpectApi { url_contains: unquote(&c[1]), method: None, status: c[2].parse().ok(), timeout: None })),
            r(r"(?:verify|check|confirm|ensure|assert|make sure)\s+(?:that\s+)?(?:there\s+(?:are|is)\s+)?no\s+(?:errors?|ui issues?|issues?|problems?|crash(?:es)?)(?:\s+(?:are|is)\s+(?:shown|visible|displayed))?(?:\s+on\s+(?:the\s+)?screen)?", |_| Some(Action::CheckUi)),
            // negative assertion
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)?\s*(?:that\s+)?(.+?)\s+(?:is not|isn't|are not|aren't|should not be|shouldn't be|does not|doesn't)\s+(?:shown|visible|displayed|present|appear)(?:\s+anymore)?", |c| Some(Action::AssertNotVisible { target: selector(&c[1])?, timeout: Some(5000) })),
            r(r"(?:verify|check|confirm|ensure|make sure)\s+(?:that\s+)?(?:i\s+)?(?:don't|do not|cannot|can't|no longer)\s+see\s+(.+)", |c| Some(Action::AssertNotVisible { target: selector(&c[1])?, timeout: Some(5000) })),
            r(r"(?:i\s+)?(?:don't|do not|cannot|can't|should not|shouldn't|should no longer|no longer)\s+see\s+(.+)", |c| Some(Action::AssertNotVisible { target: selector(&c[1])?, timeout: Some(5000) })),
            // positive assertion
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)\s+(?:that\s+)?(?:the\s+)?(?:screen|page|app)\s+(?:shows|displays|contains)\s+(.+)", |c| Some(Action::AssertVisible { target: selector(&c[1])?, timeout: Some(10000) })),
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)?\s*(?:that\s+)?(.+?)\s+(?:is|are|should be|gets|get)\s+(?:shown|visible|displayed|present|appears?|on (?:the )?screen)", |c| Some(Action::AssertVisible { target: selector(&c[1])?, timeout: Some(10000) })),
            r(r"(?:verify|check|confirm|ensure|make sure)\s+(?:that\s+)?(?:i\s+)?(?:can\s+)?see\s+(.+)", |c| Some(Action::AssertVisible { target: selector(&c[1])?, timeout: Some(10000) })),
            r(r"(?:i\s+)?should\s+see\s+(.+)", |c| Some(Action::AssertVisible { target: selector(&c[1])?, timeout: Some(10000) })),
            r(&format!(r"(?:verify|check|expect|assert)\s+{q}"), |c| Some(Action::AssertVisible { target: Selector::any(&unquote(&c[1])), timeout: Some(10000) })),
            // "check the total is $12.00", "the cart shows 1 item", "make sure Pay is disabled"
            r(r"(?:verify|check|confirm|ensure|assert|expect|make sure)\s+(?:that\s+|if\s+|whether\s+)?(.+?)\s+(?:is|are|equals?|=|==|shows?|says?|reads?|displays?|to be|should be|should say|should show)\s+(.+)", |c| Some(Action::AssertVisible { target: is_what(&c[1], &c[2])?, timeout: Some(10000) })),
            r(r"(.+?)\s+(?:should be|should say|should show|should equal)\s+(.+)", |c| Some(Action::AssertVisible { target: is_what(&c[1], &c[2])?, timeout: Some(10000) })),
            r(r"(?:i\s+)?(?:can\s+)?see\s+(.+)", |c| Some(Action::AssertVisible { target: selector(&c[1]).filter(|_| short(&c[1], 5))?, timeout: Some(10000) })),
            // A text as the screen has it ("verify Thank you"). In small letters it is more often a goal: "verify login works".
            r(r"(?:verify|confirm|assert|expect)\s+(.+)", |c| {
                let text = c[1].starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()) && short(&c[1], 5);
                Some(Action::AssertVisible { target: selector(&c[1]).filter(|_| text)?, timeout: Some(10000) })
            }),
            // "check" with a box is a tap on it. "check total" is neither a tap nor sure to be a check: see `hint`.
            r(r"(?:tick|check)\s+(?:on\s+)?(.+?\s+(?:check|tick)?\s?box)", |c| Some(Action::Tap(selector(&c[1])?))),
            r(r"tick\s+(.+)", |c| Some(Action::Tap(selector(&c[1]).filter(|_| short(&c[1], 5))?))),
            r(r"(?:go|navigate|switch)\s+to\s+(.+)", |c| Some(Action::Tap(selector(&c[1]).filter(|_| short(&c[1], 4))?))),
            // Taps last: they are the most permissive.
            r(r"(?:tap|click|press|select|choose|hit|open|toggle)\s+(?:on\s+)?(.+)", |c| {
                // Avoid swallowing descriptive goals like "open the app and log in".
                let goal = c[0].to_lowercase().starts_with("open") && c[1].to_lowercase().contains(" and ");
                if !quoted_bytes(&c[1]).contains(&true) && (goal || target(&c[1]).split_whitespace().count() > 5) {
                    return None;
                }
                Some(Action::Tap(selector(&c[1])?))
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
    Compiled { clauses: split(text).into_iter().flat_map(expand).map(|t| Clause { action: compile_clause(&t), text: t }).collect() }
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

    #[test]
    fn everyday_phrases_do_what_they_say_or_are_refused() {
        // (What a phrase does, or "" for one that is refused.)
        let cases = [
            ("check total is 12", "Verify \"total\" says \"12\""),
            ("check that total is $12.00", "Verify \"total\" says \"$12.00\""),
            ("verify cart shows 1 item", "Verify \"cart\" says \"1 item\""),
            ("check if the cart is empty", "Verify \"cart\" says \"empty\""),
            ("check that 'Total $12.00' is shown", "Verify \"Total $12.00\" is visible"),
            ("check total", ""),
            ("check the terms box", "Tap \"terms\""),
            ("make sure i see Thank you", "Verify \"Thank you\" is visible"),
            ("should see Thank you", "Verify \"Thank you\" is visible"),
            ("see Thank you", "Verify \"Thank you\" is visible"),
            ("don't see Error", "Verify \"Error\" is not visible"),
            ("i should be on the cart page", ""),
            ("click mug then add to cart", ""),
            ("tap Add to cart twice", "Tap \"Add to cart\" | Tap \"Add to cart\""),
            ("tap 'Add to cart' 2 times", "Tap \"Add to cart\" | Tap \"Add to cart\""),
            ("tap the second 'Add to cart'", "Tap \"Add to cart\" [1]"),
            ("tap 'Add to cart' next to 'Mug'", "Tap \"Add to cart\" next to (\"Mug\")"),
            ("go to cart", "Tap \"cart\""),
            ("go to the Orders page", "Tap \"Orders\""),
            ("enter dan@example.com into Email", "Type \"dan@example.com\" into \"Email\""),
            ("fill Email with 'dan@example.com'", "Type \"dan@example.com\" into \"Email\""),
            ("set Email to 'dan@example.com'", "Type \"dan@example.com\" into \"Email\""),
            ("login with 'dan@example.com' and 'open-sesame'", ""),
            ("clear the Search field", "Clear \"Search\""),
            ("scroll down until Terms", "Scroll to \"Terms\""),
            ("wait until 'Thank you' appears", "Wait for \"Thank you\""),
            ("refresh the page", "Reload"),
        ];
        for (words, does) in cases {
            let c = compile(words);
            let done: Vec<String> = c.actions().iter().map(Action::describe).collect();
            if does.is_empty() {
                assert!(!c.complete(), "{words}: {done:?}");
                assert!(c.unresolved().iter().all(|u| !hint(u).is_empty()), "{words}");
            } else {
                assert!(c.complete(), "{words} was not understood");
                assert_eq!(done.join(" | "), does, "{words}");
            }
        }
    }

    #[test]
    fn a_password_in_the_words_is_covered() {
        assert!(!masked("tap Sign in, enter 'open-sesame' into Password, tap 'Go'").contains("sesame"));
        assert_eq!(masked("enter 'lamp' into Search"), "enter 'lamp' into Search");
        assert_eq!(masked("enter '${SHOP_PASSWORD}' into Password"), "enter '${SHOP_PASSWORD}' into Password");
    }
}
