//! Taking secrets and personal data out of API calls before they are saved, reported or shown.
//!
//! Two passes. First by name: the values of secret-named fields (`password`, `otp`…) and of `network.redact_fields`,
//! in addresses, headers and bodies of any common kind. Then by value: what was found is also replaced where it is
//! repeated under another name, such as in the server's message.

use regex_lite::Regex;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use super::Exchange;
use super::diagnose::is_secret;
use crate::config::NetworkConfig;
use crate::flow::MASK;

const REDACTED: &str = "[redacted]";

/// Words in a header's name that mark its value as a credential, whatever the API calls it
/// (`X-Auth-Token`, `X-Session-Id`, `X-Client-Tkn`, `X-Signature`…).
const SECRET_HEADER_WORDS: &[&str] = &["auth", "token", "tkn", "secret", "session", "apikey", "api-key", "signature", "password", "otp"];
/// Headers with such a word that say something about the call, and hold no credential.
const OPEN_HEADERS: &[&str] = &["www-authenticate", "proxy-authenticate", ":authority"];
/// How a credential header may start: this word is kept, as it helps to see what kind of credential was sent.
const SCHEMES: &[&str] = &["bearer", "basic", "digest", "token", "negotiate", "apikey", "aws4-hmac-sha256"];
/// Objects that say, per field name, what is wrong with it: `{"errors": {"email": ["is invalid"]}}`.
const MESSAGES_BY_FIELD: &[&str] = &["errors", "fielderrors", "validationerrors", "violations"];

/// The call as it may be saved and shown.
pub fn clean(ex: &Exchange, cfg: &NetworkConfig) -> Exchange {
    let r = Redactor::new(cfg);
    let named = r.by_name(ex);
    r.add_seen();
    r.by_value(named)
}

/// The address of a call as it may be shown.
pub fn clean_url(ex: &Exchange, cfg: &NetworkConfig) -> String {
    clean(ex, cfg).url
}

/// Take note of the personal data in a call, so that it is recognised in the address of another one
/// (`GET /customers/alex@example.com`).
pub fn learn(ex: &Exchange, cfg: &NetworkConfig) {
    if !cfg.redact_fields.is_empty() {
        Redactor::new(cfg).by_name(ex);
    }
}

/// `/customers/<email-3>` → `/customers/{email}`: the same endpoint, whichever value it was called with.
pub fn without_numbers(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<([A-Za-z0-9_.-]+)-\d+>").unwrap()).replace_all(s, "{$1}").into_owned()
}

/// The text in Markdown, where `<email-3>` alone is read as an HTML tag and not shown.
pub fn in_markdown(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[A-Za-z0-9_.-]+-\d+>").unwrap()).replace_all(s, "`$0`").into_owned()
}

/// Personal data seen in this process and its number, so that a value has the same placeholder everywhere.
/// Kept in memory only.
fn seen() -> &'static Mutex<Seen> {
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// Per kind of data (`email`): value → number.
type Seen = HashMap<String, HashMap<String, usize>>;

fn placeholder(label: &str, value: &str) -> String {
    let label: String = label.chars().filter(|c| c.is_ascii_alphanumeric() || "_.-".contains(*c)).take(60).collect();
    let label = if label.is_empty() { "value".to_string() } else { label };
    let mut seen = seen().lock().unwrap_or_else(|e| e.into_inner());
    let values = seen.entry(label.clone()).or_default();
    let next = values.len() + 1;
    let n = *values.entry(value.trim().to_string()).or_insert(next);
    format!("<{label}-{n}>")
}

/// What graphene writes in place of a value.
fn marks() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[A-Za-z0-9_.-]+-\d+>|••••••|\[redacted\]").unwrap())
}

fn is_mark(v: &str) -> bool {
    marks().find(v).is_some_and(|m| m.start() == 0 && m.end() == v.len())
}

/// One entry of `redact_fields`: a name, or a path that a field's path ends with. `*` at either end of a name stands
/// for anything.
struct Field {
    names: Vec<Name>,
    label: String,
}

struct Name {
    text: String,
    any_start: bool,
    any_end: bool,
}

impl Field {
    fn read(entry: &str) -> Option<Self> {
        let parts: Vec<&str> = entry.trim().split('.').filter(|p| !p.is_empty()).collect();
        let label = parts.last()?.trim_matches('*').to_string();
        let names = parts
            .iter()
            .map(|p| Name { text: plain(p.trim_matches('*')), any_start: p.starts_with('*'), any_end: p.ends_with('*') })
            .collect();
        Some(Self { names, label })
    }

    /// Do these (plain) keys end with this entry?
    fn ends(&self, keys: &[String]) -> bool {
        keys.len() >= self.names.len() && keys[keys.len() - self.names.len()..].iter().zip(&self.names).all(|(k, n)| n.fits(k))
    }
}

impl Name {
    fn fits(&self, key: &str) -> bool {
        match (self.any_start, self.any_end) {
            (true, true) => key.contains(&self.text),
            (true, false) => key.ends_with(&self.text),
            (false, true) => key.starts_with(&self.text),
            (false, false) => key == self.text,
        }
    }
}

/// `Billing_Email`, `billing-email` and `billingEmail` are one name.
fn plain(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, '_' | '-' | ' ')).flat_map(char::to_lowercase).collect()
}

enum Rule {
    Secret,
    Personal(String),
}

/// How to replace a value that was found by its name where it is repeated.
struct Found {
    shown: String,
    /// Only as a whole word: short values and words are also parts of others.
    whole: bool,
}

struct Redactor<'a> {
    cfg: &'a NetworkConfig,
    fields: Vec<Field>,
    /// By value, in lower case (ASCII).
    found: RefCell<HashMap<String, Found>>,
    /// How deep in texts within texts (JSON in a JSON string, in a form…).
    depth: Cell<u8>,
}

/// What a callback of `json` gets: where the value is (keys; "" for an item of a list), the value, is it a string.
type OnValue<'f> = &'f dyn Fn(&[String], &str, bool) -> Option<String>;

impl<'a> Redactor<'a> {
    fn new(cfg: &'a NetworkConfig) -> Self {
        let fields = cfg.redact_fields.iter().filter_map(|f| Field::read(f)).collect();
        Self { cfg, fields, found: RefCell::default(), depth: Cell::new(0) }
    }

    fn by_name(&self, ex: &Exchange) -> Exchange {
        Exchange {
            url: self.url(&ex.url),
            req_headers: self.headers(&ex.req_headers),
            req_body: self.body(&ex.req_body),
            resp_headers: self.headers(&ex.resp_headers),
            resp_body: self.body(&ex.resp_body),
            error: ex.error.as_deref().map(|e| self.loose(e)),
            ..ex.clone()
        }
    }

    fn by_value(&self, mut ex: Exchange) -> Exchange {
        ex.url = self.repeats(&ex.url);
        for (_, v) in ex.req_headers.iter_mut().chain(ex.resp_headers.iter_mut()) {
            *v = self.repeats(v);
        }
        ex.req_body = self.repeats_in_body(&ex.req_body);
        ex.resp_body = self.repeats_in_body(&ex.resp_body);
        ex.error = ex.error.map(|e| self.repeats(&e));
        ex
    }

    /// Personal data of other calls that is unmistakable (an email address, a long number).
    fn add_seen(&self) {
        if self.fields.is_empty() {
            return;
        }
        let known: Vec<(String, String)> = {
            let seen = seen().lock().unwrap_or_else(|e| e.into_inner());
            seen.iter()
                .flat_map(|(label, values)| values.iter().map(move |(v, n)| (label, v, n)))
                .filter(|(_, v, _)| unmistakable(v))
                .map(|(label, v, n)| (v.clone(), format!("<{label}-{n}>")))
                .collect()
        };
        for (value, shown) in known {
            self.remember(&value, &shown);
        }
    }

    // ------------------------------------------------------------------ by name

    fn rule(&self, path: &[String]) -> Option<Rule> {
        let shown: Vec<&String> = path.iter().filter(|k| !k.is_empty()).collect();
        let last = shown.last()?;
        let keys: Vec<String> = shown.iter().map(|k| plain(k)).collect();
        // {"errors": {"email": ["is invalid"]}}: what is wrong with the field, not its value.
        let own = &path[..path.len() - path.iter().rev().take_while(|k| k.is_empty()).count()];
        if own.len() >= 2 && MESSAGES_BY_FIELD.contains(&plain(&own[own.len() - 2]).as_str()) {
            return None;
        }
        if is_secret(last) || shown.iter().zip(&keys).any(|(k, p)| is_secret(k) && p != "key") {
            return Some(Rule::Secret);
        }
        for end in 1..=keys.len() {
            if let Some(f) = self.fields.iter().find(|f| f.ends(&keys[..end])) {
                let mut label = if f.label.is_empty() { shown[end - 1].clone() } else { f.label.clone() };
                for k in &shown[end..] {
                    label = format!("{label}.{k}");
                }
                return Some(Rule::Personal(label));
            }
        }
        None
    }

    /// What to show instead of the value of this field; `None` keeps it.
    fn instead(&self, path: &[String], value: &str) -> Option<String> {
        let v = value.trim();
        // (That a field was empty or "null" is often why the call failed.)
        if v.is_empty() || matches!(v, "null" | "undefined") || is_mark(v) {
            return None;
        }
        self.show(self.rule(path)?, v)
    }

    fn show(&self, rule: Rule, v: &str) -> Option<String> {
        match rule {
            Rule::Secret if matches!(v, "true" | "false") => None,
            Rule::Secret => {
                // (A word is kept elsewhere: `key: "email"` would hide every "email".)
                if !v.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '-' | '.')) {
                    self.remember(v, MASK);
                }
                Some(MASK.into())
            }
            Rule::Personal(label) => {
                // {"name": "email", "message": "is required"}: the name of a field, not of a person.
                if matches!(self.rule(&[v.to_string()]), Some(Rule::Personal(_))) {
                    return None;
                }
                let shown = placeholder(&label, v);
                if !matches!(v, "true" | "false") {
                    self.remember(v, &shown);
                }
                Some(shown)
            }
        }
    }

    fn remember(&self, value: &str, shown: &str) {
        let v = value.trim().to_ascii_lowercase();
        let len = v.chars().count();
        if len < 4 {
            return;
        }
        let digits = v.chars().all(|c| c.is_ascii_digit());
        let words = v.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '-' | '\'' | '.'));
        let whole = len < 6 || words || (digits && len < 8);
        // As it is written in an address: all of it encoded, or only the spaces.
        let spaces = v.replace(' ', "%20");
        let encoded = encode(&v).to_ascii_lowercase();
        let mut found = self.found.borrow_mut();
        for form in [encoded.replace("%20", "+"), encoded, v.replace(' ', "+"), spaces, v] {
            found.entry(form).or_insert_with(|| Found { shown: shown.into(), whole });
        }
    }

    fn headers(&self, h: &[(String, String)]) -> Vec<(String, String)> {
        h.iter().map(|(k, v)| (k.clone(), self.header(k, v))).collect()
    }

    fn header(&self, name: &str, value: &str) -> String {
        let n = name.to_ascii_lowercase();
        let listed = self.cfg.redact_headers.iter().any(|r| r.eq_ignore_ascii_case(name));
        if listed || (!OPEN_HEADERS.contains(&n.as_str()) && SECRET_HEADER_WORDS.iter().any(|w| n.contains(w))) {
            if value.trim().is_empty() || is_mark(value) {
                return value.to_string();
            }
            return match value.trim().split_once(' ') {
                Some((scheme, secret)) if SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) => {
                    self.remember(secret, REDACTED);
                    format!("{scheme} {REDACTED}")
                }
                _ => {
                    if !n.contains("cookie") {
                        self.remember(value, REDACTED);
                    }
                    REDACTED.into()
                }
            };
        }
        // `X-Email` is the field `email` too.
        let field = n.strip_prefix("x-").unwrap_or(&n);
        if let Some(rule @ Rule::Personal(_)) = self.rule(&[field.to_string()]) {
            if !value.trim().is_empty() && !is_mark(value) {
                return self.show(rule, value.trim()).unwrap_or_else(|| value.to_string());
            }
        }
        if value.starts_with('/') && value.contains('?') { self.url(value) } else { self.loose(value) }
    }

    /// An address: its parameters, and a password before the host.
    fn url(&self, url: &str) -> String {
        static LOGIN: OnceLock<Regex> = OnceLock::new();
        let login = LOGIN.get_or_init(|| Regex::new(r"://[^/\s@:?#]+:[^/\s@?#]+@").unwrap());
        let url = login.replace(url, "://[redacted]@");
        let (rest, fragment) = url.split_once('#').map_or((&*url, None), |(u, f)| (u, Some(f)));
        let (base, query) = rest.split_once('?').map_or((rest, None), |(b, q)| (b, Some(q)));
        let mut out = base.to_string();
        if let Some(q) = query {
            out.push('?');
            out.push_str(&self.pairs(q, true));
        }
        if let Some(f) = fragment {
            out.push('#');
            out.push_str(&self.pairs(f, true));
        }
        out
    }

    /// `a=1&b=2`, of an address or a form.
    fn pairs(&self, s: &str, in_url: bool) -> String {
        s.split('&')
            .map(|p| {
                let Some((k, v)) = p.split_once('=') else { return p.to_string() };
                let path: Vec<String> = decode(k).split(['.', '[', ']']).filter(|x| !x.is_empty()).map(String::from).collect();
                let value = decode(v);
                // (In an address, a key of a map or a place in a list is no secret.)
                let open = in_url && matches!(self.rule(&path), Some(Rule::Secret)) && crate::security::secret_param(p).is_none();
                if !open {
                    if let Some(shown) = self.instead(&path, &value) {
                        return format!("{k}={shown}");
                    }
                }
                let inner = self.within(&value);
                if inner == value { p.to_string() } else { format!("{k}={}", encode(&inner)) }
            })
            .collect::<Vec<_>>()
            .join("&")
    }

    /// A text within another (JSON in a JSON string, a link in a message).
    fn within(&self, s: &str) -> String {
        if !s.contains(['=', ':', '{', '[', '<']) {
            return s.to_string();
        }
        if self.depth.get() >= 5 {
            return self.loose(s);
        }
        self.depth.set(self.depth.get() + 1);
        let out = self.body(s);
        self.depth.set(self.depth.get() - 1);
        out
    }

    fn body(&self, whole: &str) -> String {
        static FORM: OnceLock<Regex> = OnceLock::new();
        let (s, cut) = split_cut(whole);
        let text = s.trim();
        let out = if text.is_empty() {
            s.to_string()
        } else if is_multipart(text) {
            self.multipart(s)
        } else if text.starts_with('<') {
            self.quoted(&self.xml(s))
        } else if looks_json(text) {
            let masked = self.json(s, &|path, v, string| self.instead(path, v).or_else(|| string.then(|| self.within(v))), &|_| None);
            // Cut off or not quite JSON: once more by what is next to what.
            if serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() { masked } else { self.quoted(&masked) }
        } else if !text.contains('\n') && FORM.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_.$%\[\]-]*=").unwrap()).is_match(text) {
            let start = s.len() - s.trim_start().len();
            format!("{}{}{}", &s[..start], self.pairs(text, false), &s[start + text.len()..])
        } else {
            self.loose(s)
        };
        out + cut
    }

    /// Plain text: `name="value"`, `name=value` and links.
    fn loose(&self, s: &str) -> String {
        static BARE: OnceLock<Regex> = OnceLock::new();
        static LINK: OnceLock<Regex> = OnceLock::new();
        let s = LINK
            .get_or_init(|| Regex::new(r#"(?:[A-Za-z][A-Za-z0-9+.-]*:/)?/[^\s"'<>\\]+"#).unwrap())
            .replace_all(s, |c: &regex_lite::Captures| self.url(&c[0]));
        let s = self.quoted(&s);
        BARE.get_or_init(|| Regex::new(r#"([A-Za-z_][A-Za-z0-9_.-]*)=([^\s&;,"'<>]+)"#).unwrap())
            .replace_all(&s, |c: &regex_lite::Captures| match self.instead(&keys(&c[1]), &c[2]) {
                // (Parameters of links were read above, with the exceptions for addresses.)
                Some(shown) if !in_link(&s, c.get(0).unwrap().start()) => format!("{}={shown}", &c[1]),
                _ => c[0].to_string(),
            })
            .into_owned()
    }

    /// `name="value"`, `name: 'value'`: attributes, code, JSON that does not parse.
    fn quoted(&self, s: &str) -> String {
        static RE: OnceLock<[Regex; 2]> = OnceLock::new();
        let both = RE.get_or_init(|| {
            [
                Regex::new(r#"([A-Za-z_][A-Za-z0-9_.-]*)(["']?\s*[:=]\s*")((?:[^"\\]|\\.)*)""#).unwrap(),
                Regex::new(r#"([A-Za-z_][A-Za-z0-9_.-]*)(["']?\s*[:=]\s*')((?:[^'\\]|\\.)*)'"#).unwrap(),
            ]
        });
        let mut out = s.to_string();
        for (re, q) in both.iter().zip(['"', '\'']) {
            out = re
                .replace_all(&out, |c: &regex_lite::Captures| match self.instead(&keys(&c[1]), &c[3]) {
                    Some(shown) => format!("{}{}{shown}{q}", &c[1], &c[2]),
                    None => c[0].to_string(),
                })
                .into_owned();
        }
        out
    }

    fn multipart(&self, s: &str) -> String {
        static NAME: OnceLock<Regex> = OnceLock::new();
        let name = NAME.get_or_init(|| Regex::new(r#"(?i)\bname="?([^";\r\n]*)"#).unwrap());
        let Some(boundary) = s.lines().map(str::trim_end).find(|l| l.starts_with("--") && l.len() > 2) else { return self.loose(s) };
        s.split(boundary)
            .map(|part| {
                let Some((at, gap)) = ["\r\n\r\n", "\n\n"].iter().filter_map(|g| part.find(g).map(|i| (i, g.len()))).min() else {
                    return part.to_string();
                };
                let (head, value) = part.split_at(at + gap);
                let body = value.trim_end_matches(['\r', '\n']);
                let shown = name.captures(head).and_then(|c| self.instead(&keys(&c[1]), body)).unwrap_or_else(|| self.within(body));
                format!("{head}{shown}{}", &value[body.len()..])
            })
            .collect::<Vec<_>>()
            .join(boundary)
    }

    fn xml(&self, s: &str) -> String {
        static RE: OnceLock<Regex> = OnceLock::new();
        let re = RE.get_or_init(|| Regex::new(r"<!\[CDATA\[[\s\S]*?(?:\]\]>|$)|<[^>]*>?|[^<]+").unwrap());
        let mut open: Vec<String> = vec![];
        let mut out = String::with_capacity(s.len());
        for m in re.find_iter(s) {
            let t = m.as_str();
            let (before, text, after) = match t.strip_prefix("<![CDATA[") {
                Some(x) => ("<![CDATA[", x.trim_end_matches("]]>"), if x.ends_with("]]>") { "]]>" } else { "" }),
                None if t.starts_with('<') => {
                    let tag = t.trim_start_matches(['<', '/']);
                    let name = tag.split(|c: char| c.is_whitespace() || matches!(c, '/' | '>')).next().unwrap_or_default();
                    let name = name.rsplit(':').next().unwrap_or(name).to_string();
                    if t.starts_with("</") {
                        if let Some(i) = open.iter().rposition(|n| *n == name) {
                            open.truncate(i);
                        }
                    } else if !t.ends_with("/>") && !t.starts_with("<?") && !t.starts_with("<!") {
                        open.push(name);
                    }
                    out.push_str(t);
                    continue;
                }
                None => ("", t, ""),
            };
            let shown = self.instead(&open, text).unwrap_or_else(|| self.within(text));
            out.push_str(before);
            out.push_str(&shown);
            out.push_str(after);
        }
        out
    }

    /// Change values (and keys) of JSON, leaving everything else as it was written. Also reads what does not parse:
    /// cut off at the end, several objects in a row, text before the first one.
    fn json(&self, s: &str, on_value: OnValue, on_key: &dyn Fn(&str) -> Option<String>) -> String {
        struct Level {
            object: bool,
            key: Option<String>,
            wants_key: bool,
        }
        let b = s.as_bytes();
        let mut levels: Vec<Level> = vec![];
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while i < b.len() {
            let start = i;
            match b[i] {
                b'{' | b'[' => {
                    levels.push(Level { object: b[i] == b'{', key: None, wants_key: b[i] == b'{' });
                    i += 1;
                }
                b'}' | b']' => {
                    levels.pop();
                    i += 1;
                }
                b',' => {
                    if let Some(l) = levels.last_mut() {
                        l.wants_key = l.object;
                    }
                    i += 1;
                }
                b':' => i += 1,
                c if c.is_ascii_whitespace() => i += 1,
                c => {
                    let string = c == b'"';
                    let mut closed = false;
                    if string {
                        i += 1;
                        while i < b.len() && !closed {
                            match b[i] {
                                b'\\' => i += 1,
                                b'"' => closed = true,
                                _ => {}
                            }
                            i += 1;
                        }
                        i = i.min(b.len());
                    } else {
                        while i < b.len() && !b[i].is_ascii_whitespace() && !b"{}[],:\"".contains(&b[i]) {
                            i += 1;
                        }
                    }
                    let token = &s[start..i];
                    let value = if string {
                        serde_json::from_str::<String>(token)
                            .unwrap_or_else(|_| token[1..token.len() - usize::from(closed && token.len() > 1)].to_string())
                    } else {
                        token.to_string()
                    };
                    let inside = !levels.is_empty();
                    let new = match levels.last_mut().filter(|l| l.wants_key) {
                        Some(l) => {
                            l.wants_key = false;
                            let new = on_key(&value);
                            l.key = Some(value.clone());
                            new
                        }
                        None => {
                            let path: Vec<String> = levels.iter().map(|l| l.key.clone().unwrap_or_default()).collect();
                            on_value(&path, &value, string)
                        }
                    };
                    match new.filter(|n| *n != value) {
                        Some(n) if string || inside => out.push_str(&serde_json::to_string(&n).unwrap_or_default()),
                        Some(n) => out.push_str(&n),
                        None => out.push_str(token),
                    }
                    continue;
                }
            }
            out.push_str(&s[start..i]);
        }
        out
    }

    // ------------------------------------------------------------------ by value

    fn repeats_in_body(&self, body: &str) -> String {
        if self.found.borrow().is_empty() {
            return body.to_string();
        }
        let (s, cut) = split_cut(body);
        let out = if looks_json(s.trim()) && !is_multipart(s) {
            self.json(
                s,
                &|_, v, string| (string || unmistakable(v)).then(|| self.repeats(v)),
                // (A key that is a plain word is a field's name.)
                &|k| (!k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))).then(|| self.repeats(k)),
            )
        } else {
            self.repeats(s)
        };
        out + cut
    }

    /// The text with every value that was found replaced.
    fn repeats(&self, s: &str) -> String {
        let found = self.found.borrow();
        if found.is_empty() || s.len() < 4 {
            return s.to_string();
        }
        let lower = s.to_ascii_lowercase();
        let mut found: Vec<(&String, &Found)> = found.iter().filter(|(v, _)| lower.contains(v.as_str())).collect();
        // The longest first: a full name before a part of it.
        found.sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        // (text, may it still change)
        let mut parts: Vec<(String, bool)> = vec![];
        let mut at = 0;
        for m in marks().find_iter(s) {
            parts.push((s[at..m.start()].to_string(), true));
            parts.push((m.as_str().to_string(), false));
            at = m.end();
        }
        parts.push((s[at..].to_string(), true));
        for (value, f) in found {
            let mut next = Vec::with_capacity(parts.len());
            for (text, open) in parts {
                if !open {
                    next.push((text, open));
                    continue;
                }
                let lower = text.to_ascii_lowercase();
                let (mut from, mut look) = (0, 0);
                while let Some(i) = lower[look..].find(value.as_str()).map(|i| i + look) {
                    let end = i + value.len();
                    if f.whole && !(starts_word(&lower, i) && ends_word(&lower, end)) {
                        look = i + lower[i..].chars().next().map_or(1, char::len_utf8);
                        continue;
                    }
                    next.push((text[from..i].to_string(), true));
                    next.push((f.shown.clone(), false));
                    (from, look) = (end, end);
                }
                next.push((text[from..].to_string(), true));
            }
            parts = next;
        }
        parts.into_iter().map(|(t, _)| t).collect()
    }
}

/// An email address or a long number: the same text elsewhere is the same person's.
fn unmistakable(v: &str) -> bool {
    (v.contains('@') && v.chars().count() >= 6) || v.chars().filter(char::is_ascii_digit).count() >= 8
}

/// Is this place in a text among the parameters of a link?
fn in_link(s: &str, at: usize) -> bool {
    s[..at].chars().rev().take(2000).take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>')).any(|c| c == '?')
}

fn starts_word(s: &str, i: usize) -> bool {
    // (`%20alex`: the space before it is encoded.)
    let encoded = i >= 3 && s.as_bytes()[i - 3] == b'%' && s.as_bytes()[i - 2..i].iter().all(u8::is_ascii_hexdigit);
    encoded || !s[..i].chars().next_back().is_some_and(char::is_alphanumeric)
}

fn ends_word(s: &str, i: usize) -> bool {
    !s[i..].chars().next().is_some_and(char::is_alphanumeric)
}

fn keys(name: &str) -> Vec<String> {
    name.split(['.', '[', ']']).filter(|k| !k.is_empty()).map(String::from).collect()
}

/// The note that `body_text` ends a long body with.
fn split_cut(s: &str) -> (&str, &str) {
    match s.rfind("\n…[") {
        Some(i) if s.ends_with(" more bytes]") => s.split_at(i),
        _ => (s, ""),
    }
}

fn is_multipart(s: &str) -> bool {
    s.trim_start().starts_with("--") && s.to_ascii_lowercase().contains("content-disposition:")
}

fn looks_json(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    s.starts_with(['{', '[', '"']) || RE.get_or_init(|| Regex::new(r#"[{,]\s*"[^"]*"\s*:"#).unwrap()).is_match(s)
}

/// `%40` and `+` in a parameter.
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(x) => {
                out.push(x);
                i += 2;
            }
            None => out.push(if b[i] == b'+' { b' ' } else { b[i] }),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The text as a parameter, leaving what graphene wrote in place of a value readable.
fn encode(s: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    let add = |t: &str, out: &mut String| {
        for b in t.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    };
    for m in marks().find_iter(s) {
        add(&s[at..m.start()], &mut out);
        out.push_str(m.as_str());
        at = m.end();
    }
    add(&s[at..], &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(fields: &[&str]) -> NetworkConfig {
        NetworkConfig { redact_fields: fields.iter().map(|f| f.to_string()).collect(), ..Default::default() }
    }

    fn body(fields: &[&str], body: &str) -> String {
        clean(&Exchange { req_body: body.into(), ..Default::default() }, &cfg(fields)).req_body
    }

    fn header(fields: &[&str], name: &str, value: &str) -> String {
        let ex = Exchange { req_headers: vec![(name.into(), value.into())], ..Default::default() };
        clean(&ex, &cfg(fields)).req_headers[0].1.clone()
    }

    /// `<email-12>` → `<email>`: numbers depend on what other tests did.
    fn unnumbered(s: &str) -> String {
        Regex::new(r"-\d+>").unwrap().replace_all(s, ">").into_owned()
    }

    #[test]
    fn passwords_are_masked_in_bodies_of_every_kind() {
        let long = format!(r#"{{"items": ["{}"], "password": "hunter-22", "note": "x"#, "a".repeat(300));
        for b in [
            r#"{"user": {"password": "hunter-22", "city": "Pune"}}"#,
            "password=hunter-22&city=Pune",
            "user%5Bpassword%5D=hunter-22&city=Pune",
            "user[password]=hunter-22",
            "--b1\r\nContent-Disposition: form-data; name=\"city\"\r\n\r\nPune\r\n--b1\r\nContent-Disposition: form-data; name=\"password\"\r\n\r\nhunter-22\r\n--b1--\r\n",
            "<login><city>Pune</city><password>hunter-22</password></login>",
            "<s:Body><ns:password type=\"text\">hunter-22</ns:password></s:Body>",
            "<login><password><![CDATA[hunter-22]]></password></login>",
            "<login password=\"hunter-22\"/>",
            // Cut off, several in a row, inside a string, in a query's text.
            &long,
            "{\"password\": \"hunter-22\", \"items\": [1, 2\n…[4096 more bytes]",
            "{\"city\": \"Pune\", \"password\": \"hunter-22",
            "{\"city\": \"Pune\"}\n{\"password\": \"hunter-22\"}",
            ")]}',\n{\"password\": \"hunter-22\"}",
            r#"{"payload": "{\"password\": \"hunter-22\"}"}"#,
            r#"{"query": "mutation { login(city: \"Pune\", password: \"hunter-22\") { id } }"}"#,
            r#"data=%7B%22password%22%3A%22hunter-22%22%7D"#,
            r#"{"credential": {"kind": "basic", "value": "hunter-22"}}"#,
            r#"{"otp": ["hunter-22"]}"#,
            "login failed for password=hunter-22 at 10:02",
        ] {
            let out = body(&[], b);
            assert!(!out.contains("hunter-22") && out.contains(MASK), "{b}\n→ {out}");
            assert_eq!(b.matches("Pune").count(), out.matches("Pune").count(), "{b}\n→ {out}");
            assert_eq!(b.ends_with("more bytes]"), out.ends_with("more bytes]"), "{out}");
            if serde_json::from_str::<serde_json::Value>(b).is_ok() {
                assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok(), "{out}");
            }
        }
    }

    #[test]
    fn a_body_with_nothing_to_hide_is_kept_as_it_was() {
        for b in [
            "",
            "{ \"amount\": 6000.50, \"id\": 12345678901234567890, \"ok\": true, \"tags\": [\"a\", null], \"t\": \"caf\\u00e9\" }",
            "a=1&b=two+words&c=%2Fx%3D1&d",
            "<a href=\"x?y=1&amp;z=2\">Terms &amp; conditions</a>",
            "Database connection refused\nat line 5",
            "<1234 bytes binary>",
            "eyJhbGciOi==",
            "keyboard=qwerty&shipping=fast",
        ] {
            assert_eq!(body(&["email", "name"], b), b);
        }
        // Whether a field was empty or missing says why the call failed; so does what is wrong with it.
        let b = r#"{"password": "", "email": null, "errors": {"email": ["is not valid"], "password": "too short"}}"#;
        assert_eq!(body(&["email"], b), b);
    }

    #[test]
    fn personal_fields_become_the_same_placeholder_everywhere() {
        let ex = Exchange {
            method: "POST".into(),
            url: "https://api.example.com/customers/alex%40example.com/orders?email=alex%40example.com&page=2".into(),
            status: 422,
            req_headers: vec![("Referer".into(), "https://shop.example.com/pay?email=alex@example.com".into())],
            req_body: r#"{"email": "alex@example.com", "phone": 5550102030, "amount": 6000}"#.into(),
            resp_body: r#"{"message": "Alex@Example.com is blocked, call 5550102030", "customer": {"email": "alex@example.com"}, "alex@example.com": 1}"#.into(),
            ..Default::default()
        };
        let c = clean(&ex, &cfg(&["email", "phone"]));
        let all = format!("{} {:?} {} {}", c.url, c.req_headers, c.req_body, c.resp_body);
        assert!(!all.to_lowercase().contains("alex") && !all.contains("5550102030"), "{all}");
        let mark = placeholder("email", "alex@example.com");
        assert_eq!(all.matches(&mark).count(), 7, "{all}");
        assert!(c.req_body.contains("6000") && c.url.ends_with("&page=2"), "{all}");
        assert_ne!(mark, placeholder("email", "sam@example.com"));
        assert_eq!(without_numbers(&c.url), "https://api.example.com/customers/{email}/orders?email={email}&page=2");
        assert_eq!(in_markdown("Is <email-3> blocked?"), "Is `<email-3>` blocked?");
        // Going over it again changes nothing.
        let again = clean(&c, &cfg(&["email", "phone"]));
        assert_eq!((again.url, again.req_body, again.resp_body), (c.url, c.req_body, c.resp_body));
    }

    #[test]
    fn which_fields_an_entry_means() {
        let b = r#"{"billing_email": "desk-A1", "customer": {"address": {"line1": "12 Main Street", "city": "Pune"}}, "shop": {"address": {"line1": "9 Side Road"}}}"#;
        let has = |fields: &[&str]| {
            let out = body(fields, b);
            ["desk-A1", "12 Main Street", "Pune", "9 Side Road"].map(|v| !out.contains(v))
        };
        assert_eq!(has(&["billingEmail"]), [true, false, false, false], "however it is written");
        assert_eq!(has(&["email"]), [false, false, false, false], "a name is the whole name");
        assert_eq!(has(&["*email"]), [true, false, false, false]);
        assert_eq!(has(&["address"]), [false, true, true, true], "everything in it");
        assert_eq!(has(&["customer.address"]), [false, true, true, false], "a path");
        assert_eq!(has(&["customer.address.line1"]), [false, true, false, false]);
        assert_eq!(has(&["", ".", " "]), [false, false, false, false]);
        assert_eq!(
            unnumbered(&body(&["address"], r#"{"address": {"city": "Pune", "lines": ["12 Main"]}}"#)),
            r#"{"address": {"city": "<address.city>", "lines": ["<address.lines>"]}}"#
        );
        // In lists, forms and XML too.
        assert_eq!(unnumbered(&body(&["phone"], r#"{"people": [{"phone": 5550102031}]}"#)), r#"{"people": [{"phone": "<phone>"}]}"#);
        assert_eq!(unnumbered(&body(&["name"], "name=Alex+Morgan&size=9")), "name=<name>&size=9");
        assert_eq!(
            unnumbered(&body(&["name"], "<c><name>Alex Morgan</name><size>9</size></c>")),
            "<c><name><name></name><size>9</size></c>"
        );
    }

    #[test]
    fn repeats_are_replaced_without_harming_other_words() {
        let out = body(&["name"], r#"{"name": "Anna", "text": "Dear Anna, Annapurna Road is closed", "link": "/s?q=hi%20Anna"}"#);
        assert_eq!(unnumbered(&out), r#"{"name": "<name>", "text": "Dear <name>, Annapurna Road is closed", "link": "/s?q=hi%20<name>"}"#);
        // The name of a field is not a person's.
        let b = r#"{"errors": [{"name": "email", "message": "email is required"}]}"#;
        assert_eq!(body(&["name", "email"], b), b);
        // A password in the server's words; an ordinary word that a `key` holds stays elsewhere.
        assert_eq!(
            body(&[], r#"{"password": "hunter-22", "message": "hunter-22 is wrong"}"#),
            format!(r#"{{"password": "{MASK}", "message": "{MASK} is wrong"}}"#)
        );
        assert_eq!(
            body(&[], r#"{"key": "total", "message": "total is wrong"}"#),
            format!(r#"{{"key": "{MASK}", "message": "total is wrong"}}"#)
        );
    }

    #[test]
    fn a_value_seen_in_one_call_is_known_in_the_next() {
        let c = cfg(&["email"]);
        learn(&Exchange { resp_body: r#"{"email": "kim@example.com"}"#.into(), ..Default::default() }, &c);
        let ex = Exchange { url: "https://api.example.com/customers/kim@example.com".into(), ..Default::default() };
        assert_eq!(unnumbered(&clean_url(&ex, &c)), "https://api.example.com/customers/<email>");
        assert_eq!(clean_url(&ex, &cfg(&[])), ex.url, "only when it is asked for");
    }

    #[test]
    fn headers_keep_nothing_of_a_credential() {
        assert_eq!(header(&[], "Authorization", "Bearer abcdefghij-SECRET"), "Bearer [redacted]");
        assert_eq!(header(&[], "Authorization", "abcdefghij-SECRET"), "[redacted]");
        assert_eq!(header(&[], "Authorization", "Acme abcdefghij"), "[redacted]");
        for h in ["Cookie", "X-Api-Key", "X-Auth-Token", "X-Client-Tkn", "X-Session-Id", "X-Signature"] {
            assert_eq!(header(&[], h, "abcdefghij-SECRET"), "[redacted]", "{h}");
        }
        assert_eq!(header(&[], "Accept-Language", "en-IN"), "en-IN");
        assert_eq!(header(&[], "WWW-Authenticate", "Bearer error=\"invalid_token\""), "Bearer error=\"invalid_token\"");
        assert_eq!(unnumbered(&header(&["email"], "X-Email", "alex@example.com")), "<email>");
        assert_eq!(header(&[], "Location", "/home?access_token=abcd1234&x=1"), format!("/home?access_token={MASK}&x=1"));
    }

    #[test]
    fn secrets_in_addresses_are_masked() {
        let url = |u: &str| clean_url(&Exchange { url: u.into(), ..Default::default() }, &cfg(&[]));
        assert_eq!(
            url("https://a.example.com/v1/items?id=7&access_token=abcd1234"),
            format!("https://a.example.com/v1/items?id=7&access_token={MASK}")
        );
        assert_eq!(url("https://a.example.com/cb#access_token=abcd1234"), format!("https://a.example.com/cb#access_token={MASK}"));
        assert_eq!(url("https://sam:abcd1234@a.example.com/v1"), "https://[redacted]@a.example.com/v1");
        for same in
            ["https://a.example.com/items?page_token=abcd1234&key=maps5678", "https://a.example.com/x?a=b%20c&d", "https://a.example.com/"]
        {
            assert_eq!(url(same), same);
        }
    }

    #[test]
    fn odd_bodies_end_and_do_not_crash() {
        let mut all: Vec<String> = [
            "{",
            "[",
            "\"",
            "\\",
            "\"\\",
            "{\"",
            "{\"a",
            "{\"a\":",
            "{\"password\":",
            "{\"password\":\"",
            "{\"password\":\"é\\",
            "--",
            "--b",
            "=",
            "a=",
            "&&",
            "<",
            "<!",
            "<![CDATA[",
            "%",
            "a=%",
            "a=%é",
            "é=é",
            "?",
            "://",
            "}{",
            "]]]",
        ]
        .map(String::from)
        .to_vec();
        for unit in ["a=", "{\"a\":", "[", "<a>", "\"a\":\"b\",", "password=x&", "%25", "--b\r\n\r\n"] {
            all.push(unit.repeat(super::super::MAX_BODY / unit.len()));
        }
        let c = cfg(&["name", "*mail*", "*"]);
        for b in all {
            let ex = Exchange { url: b.clone(), req_body: b.clone(), resp_body: b.clone(), error: Some(b.clone()), ..Default::default() };
            let t = std::time::Instant::now();
            clean(&ex, &c);
            assert!(t.elapsed().as_secs() < 20, "{:.20}: {:?}", b, t.elapsed());
        }
    }
}
