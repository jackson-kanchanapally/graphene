//! Security checks a screenshot can't show: the app writing PINs, passwords, tokens or card numbers to the
//! device log or its console, secrets in request URLs, and plain-HTTP API calls.
//!
//! Every line saved as evidence has the secret masked: the report proves the leak without repeating it.

use regex_lite::Regex;
use std::sync::OnceLock;

use crate::findings::Severity;
use crate::network::Exchange;

#[derive(Debug, Clone, PartialEq)]
pub struct Leak {
    /// What leaked: "the PIN or password typed in this test", "a JWT", "a card number"…
    pub what: String,
    pub severity: Severity,
    /// Log lines with the secret masked (at most a few).
    pub lines: Vec<String>,
    pub count: usize,
}

const MASK: &str = "••••";
/// Words that make a short or simple value (a PIN like 111111) count as leaked when they are on the same line.
const SECRET_WORDS: &[&str] = &["pin", "pass", "pwd", "otp", "secret", "cvv", "token", "credential", "mpin", "passcode"];

/// Short, repeated or sequential values (`0000`, `123456`) appear in logs by chance: only count them next to a
/// word like "pin" or "password".
fn weak(v: &str) -> bool {
    let cs: Vec<char> = v.chars().collect();
    let same = cs.windows(2).all(|w| w[0] == w[1]);
    let seq = cs.iter().all(char::is_ascii_digit)
        && (cs.windows(2).all(|w| w[1] as i32 - w[0] as i32 == 1) || cs.windows(2).all(|w| w[0] as i32 - w[1] as i32 == 1));
    cs.len() < 6 || same || seq || (cs.iter().all(char::is_ascii_digit) && cs.len() <= 6)
}

/// `value` appears as a whole token (not inside a longer number or word).
fn token_at(line: &str, value: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = line[from..].find(value) {
        let at = from + i;
        let before = line[..at].chars().next_back();
        let after = line[at + value.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        if edge(before) && edge(after) {
            return Some(at);
        }
        from = at + value.len();
    }
    None
}

fn near_secret_word(line: &str) -> bool {
    let l = line.to_lowercase();
    SECRET_WORDS.iter().any(|w| l.contains(w))
}

struct Pattern {
    what: &'static str,
    severity: Severity,
    re: Regex,
}

fn patterns() -> &'static [Pattern] {
    static P: OnceLock<Vec<Pattern>> = OnceLock::new();
    P.get_or_init(|| {
        let p = |what, severity, re: &str| Pattern { what, severity, re: Regex::new(re).unwrap() };
        vec![
            p("a private key", Severity::Critical, r"-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----"),
            p("a JWT (session or access token)", Severity::High, r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{8,}"),
            p("a bearer token", Severity::High, r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{20,}"),
            p("an AWS access key", Severity::High, r"\bAKIA[0-9A-Z]{16}\b"),
            p(
                "a password, PIN or OTP value",
                Severity::High,
                r#"(?i)\b(password|passwd|pwd|pin|mpin|otp|passcode|cvv)\b["']?\s*[:=]\s*["']?([^\s"',;}{)\]]{3,})"#,
            ),
        ]
    })
}

/// Placeholders that mean the value was not logged.
fn masked_value(v: &str) -> bool {
    let l = v.to_lowercase();
    matches!(
        l.as_str(),
        "null" | "nil" | "none" | "true" | "false" | "undefined" | "empty" | "required" | "invalid" | "<private>" | "redacted"
    ) || l.starts_with('<')
        || l.chars().all(|c| matches!(c, '*' | '•' | 'x' | '#' | '.'))
        || l.contains("****")
}

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 =
        digits.iter().rev().enumerate().map(|(i, &d)| if i % 2 == 1 { if d * 2 > 9 { d * 2 - 9 } else { d * 2 } } else { d }).sum();
    sum % 10 == 0
}

/// Card numbers in a line: a card prefix, a valid checksum, and the way cards are written: grouped 4-4-4-4 or
/// 4-6-5 with one kind of separator, or 13-19 digits in a row next to a word like "card" (bare long numbers are
/// usually ids).
fn card_numbers(line: &str) -> Vec<String> {
    static RE: OnceLock<[Regex; 3]> = OnceLock::new();
    let [bare, grouped, amex] = RE.get_or_init(|| {
        [
            Regex::new(r"\b[3-6]\d{12,18}\b").unwrap(),
            Regex::new(r"\b[3-6]\d{3}([ -])\d{4}[ -]\d{4}[ -]\d{1,7}\b").unwrap(),
            Regex::new(r"\b3\d{3}([ -])\d{6}[ -]\d{5}\b").unwrap(),
        ]
    });
    let lower = line.to_lowercase();
    let card_word = lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| matches!(w, "card" | "cards" | "pan" | "debit" | "credit" | "cc" | "ccnum" | "cardnumber" | "cardno"));
    let mut out = vec![];
    for (re, needs_word) in [(grouped, false), (amex, false), (bare, true)] {
        for m in re.find_iter(line) {
            let s = m.as_str();
            let seps: std::collections::BTreeSet<char> = s.chars().filter(|c| !c.is_ascii_digit()).collect();
            let d: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
            if seps.len() <= 1
                && (!needs_word || card_word)
                && (13..=19).contains(&d.len())
                && !d.windows(2).all(|w| w[0] == w[1])
                && luhn(&d)
                && !out.iter().any(|o: &String| o.contains(s) || s.contains(o.as_str()))
            {
                out.push(s.to_string());
            }
        }
    }
    out
}

fn mask_all(line: &str, values: &[&str]) -> String {
    let mut out = line.to_string();
    for v in values {
        if !v.is_empty() {
            out = out.replace(v, MASK);
        }
    }
    crate::util::short(out.trim(), 240)
}

/// Leaks in log text. `secrets` are the values typed in this test (PINs, passwords): they are never written out.
pub fn scan_logs(text: &str, secrets: &[String]) -> Vec<Leak> {
    let mut leaks: Vec<Leak> = vec![];
    let mut add = |what: &str, severity: Severity, line: String| {
        if let Some(l) = leaks.iter_mut().find(|l| l.what == what) {
            l.count += 1;
            if l.lines.len() < 5 && !l.lines.contains(&line) {
                l.lines.push(line);
            }
        } else {
            leaks.push(Leak { what: what.into(), severity, lines: vec![line], count: 1 });
        }
    };
    let secrets: Vec<&str> = secrets.iter().map(|s| s.as_str()).filter(|s| s.chars().count() >= 4).collect();
    for line in text.lines() {
        if line.len() > 4000 {
            continue;
        }
        let mut hit = false;
        for s in &secrets {
            if token_at(line, s).is_some() && (!weak(s) || near_secret_word(line)) {
                add("the PIN or password typed in this test", Severity::Critical, mask_all(line, &secrets));
                hit = true;
                break;
            }
        }
        if hit {
            continue;
        }
        for p in patterns() {
            if let Some(c) = p.re.captures(line) {
                let whole = c.get(0).map(|m| m.as_str()).unwrap_or("");
                let value = c.get(2).map(|m| m.as_str()).unwrap_or(whole);
                if c.get(2).is_some() && masked_value(value) {
                    continue;
                }
                add(p.what, p.severity, mask_all(line, &[value]));
                hit = true;
                break;
            }
        }
        if hit {
            continue;
        }
        let cards = card_numbers(line);
        if !cards.is_empty() {
            let refs: Vec<&str> = cards.iter().map(String::as_str).collect();
            add("a card number", Severity::High, mask_all(line, &refs));
        }
    }
    leaks
}

/// API calls sent over plain HTTP to anything but the local machine.
pub fn plain_http(exs: &[Exchange]) -> Vec<&Exchange> {
    exs.iter()
        .filter(|e| !e.injected && e.url.starts_with("http://"))
        .filter(|e| {
            let h = e.host();
            !(h.starts_with("localhost") || h.starts_with("127.") || h.starts_with("10.0.2.2") || h.ends_with(".local"))
        })
        .collect()
}

/// API calls whose URL carries a value typed as a secret in this test (it ends up in server and proxy logs).
pub fn secrets_in_urls<'a>(exs: &'a [Exchange], secrets: &[String]) -> Vec<&'a Exchange> {
    exs.iter()
        .filter(|e| !e.injected)
        .filter(|e| {
            secrets
                .iter()
                .filter(|s| s.chars().count() >= 4)
                .any(|s| token_at(&e.url, s).is_some() && (!weak(s) || near_secret_word(&e.url)))
        })
        .collect()
}

/// The name of a URL parameter (`name=value`) that holds a password, code or access token, going by its name.
fn secret_param(pair: &str) -> Option<&str> {
    // Marks a place in a list, a device or a form.
    const NO_SECRET: &[&str] = &["page", "next", "prev", "cursor", "sync", "continuation", "csrf", "xsrf", "push", "device", "fcm", "apns"];
    let (name, value) = pair.split_once('=')?;
    let lower = name.to_lowercase();
    // A map or analytics key in a URL is public by design.
    let public = lower.contains("key") || NO_SECRET.iter().any(|w| lower.contains(w));
    (value.len() >= 4 && !public && crate::network::diagnose::is_secret(name)).then_some(name)
}

/// API calls whose URL has a secret as a parameter: the call, and the parameter's name.
pub fn secret_params(exs: &[Exchange]) -> Vec<(&Exchange, String)> {
    exs.iter()
        .filter(|e| !e.injected)
        .filter_map(|e| {
            let query = e.url.split_once('?')?.1.split('#').next()?;
            Some((e, query.split('&').find_map(secret_param)?.to_string()))
        })
        .collect()
}

/// A URL with the values of its secret parameters masked, as it may be written to results and reports.
pub fn mask_params(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else { return url.to_string() };
    let (query, fragment) = query.split_once('#').map_or((query, None), |(q, f)| (q, Some(f)));
    let masked: Vec<String> =
        query.split('&').map(|p| secret_param(p).map_or_else(|| p.to_string(), |name| format!("{name}={}", crate::flow::MASK))).collect();
    format!("{base}?{}{}", masked.join("&"), fragment.map(|f| format!("#{f}")).unwrap_or_default())
}

/// A URL with every typed secret masked.
pub fn masked_url(url: &str, secrets: &[String]) -> String {
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    mask_all(url, &refs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_secrets_are_found_and_masked() {
        let log = "12-09 10:00:01.000  123  123 D Auth: verifying user with pin 482913\n\
                   12-09 10:00:02.000  123  123 D Net: request id 482913000 sent\n\
                   12-09 10:00:03.000  123  123 D Pay: amount 111111 cents\n\
                   12-09 10:00:04.000  123  123 D Pay: mpin=111111";
        let leaks = scan_logs(log, &["482913".into(), "111111".into()]);
        assert_eq!(leaks.len(), 1, "{leaks:?}");
        assert_eq!(leaks[0].count, 2, "the strong PIN anywhere, the weak one only next to a PIN word");
        assert!(leaks[0].lines.iter().all(|l| !l.contains("482913") && !l.contains("111111")), "{:?}", leaks[0].lines);
    }

    #[test]
    fn tokens_cards_and_password_fields() {
        let log = "Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123\n\
                   token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U\n\
                   card 4111 1111 1111 1111 saved\n\
                   order 4111111111111112 placed\n\
                   origID:5519-5516-13972 payload 4111111111111111 sent\n\
                   {\"password\": \"hunter22\"}\n\
                   password: <private>\n\
                   pin=null";
        let leaks = scan_logs(log, &[]);
        let what: Vec<&str> = leaks.iter().map(|l| l.what.as_str()).collect();
        assert_eq!(what, ["a bearer token", "a JWT (session or access token)", "a card number", "a password, PIN or OTP value"]);
        assert!(leaks.iter().all(|l| l.count == 1), "{leaks:?}");
        assert!(leaks.iter().all(|l| l.lines.iter().all(|x| !x.contains("hunter22") && !x.contains("4111 1111"))));
    }

    #[test]
    fn secrets_in_urls_by_parameter_name() {
        let ex = |q: &str| Exchange { url: format!("https://api.example.com/v1/items?{q}"), method: "GET".into(), ..Default::default() };
        let exs: Vec<Exchange> =
            ["id=7&access_token=abcd1234", "password=hunter22", "page_token=abcd1234", "key=AIzaSyA1234", "otp=", "shipping=express"]
                .map(ex)
                .into();
        let names: Vec<String> = secret_params(&exs).into_iter().map(|(_, n)| n).collect();
        assert_eq!(names, ["access_token", "password"]);
        assert_eq!(mask_params(&exs[0].url), format!("https://api.example.com/v1/items?id=7&access_token={}", crate::flow::MASK));
        assert_eq!(mask_params(&exs[2].url), exs[2].url);
    }

    #[test]
    fn plain_http_and_secret_urls() {
        let ex = |url: &str| Exchange { url: url.into(), method: "GET".into(), ..Default::default() };
        let exs =
            vec![ex("http://api.example.com/v1/me"), ex("http://10.0.2.2:8080/dev"), ex("https://api.example.com/v1/login?pin=482913")];
        assert_eq!(plain_http(&exs).len(), 1);
        let s = vec!["482913".to_string()];
        assert_eq!(secrets_in_urls(&exs, &s).len(), 1);
        assert_eq!(masked_url(&exs[2].url, &s), "https://api.example.com/v1/login?pin=••••");
    }
}
