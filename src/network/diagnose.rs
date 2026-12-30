//! Why an API call failed: what the server said (message, code), which request fields that points at and what
//! the app sent for them, and hints from headers. Also spots 2xx responses whose body reports a failure.

use serde_json::Value;

use super::Exchange;

/// A request field the failure points at, and what the app sent for it.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldNote {
    pub name: String,
    /// `None` when the request did not contain the field.
    pub sent: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Diagnosis {
    /// The server's own explanation (from the body).
    pub message: Option<String>,
    /// An error code from the body.
    pub code: Option<String>,
    /// Request fields named by the error, with what was sent.
    pub fields: Vec<FieldNote>,
    /// The body reports a failure (used for 2xx responses).
    pub body_error: bool,
    /// Header hints and capture notes.
    pub hints: Vec<String>,
}

const MESSAGE_KEYS: &[&str] = &[
    "message",
    "msg",
    "error_description",
    "errorMessage",
    "error_message",
    "errorDescription",
    "errorDesc",
    "errMsg",
    "detail",
    "details",
    "description",
    "reason",
    "responseMessage",
    "respMessage",
    "statusMessage",
    "displayMessage",
    "userMessage",
    "title",
    "error",
];
const CODE_KEYS: &[&str] =
    &["code", "error_code", "errorCode", "errCode", "responseCode", "respCode", "statusCode", "status_code", "reasonCode"];
const NESTED_KEYS: &[&str] = &["error", "errors", "data", "result", "response", "body", "fault"];
const FAILURE_WORDS: &[&str] = &["error", "fail", "failed", "failure", "declined", "rejected", "denied", "invalid"];
/// Words in a server message that point at the server itself rather than the request.
const SERVER_FAULT_WORDS: &[&str] = &[
    "internal",
    "exception",
    "unavailable",
    "timeout",
    "timed out",
    "try again later",
    "something went wrong",
    "database",
    "null pointer",
    "nullpointer",
    "stack trace",
    "upstream",
    "gateway",
    "service down",
];
/// Field names whose values are never shown (word match, so "shipping" is not a PIN).
const SECRET_WORDS: &[&str] =
    &["pin", "mpin", "password", "passwd", "passcode", "pwd", "otp", "cvv", "cvc", "secret", "token", "credential", "cred", "key"];

impl Diagnosis {
    /// Lines explaining the failure, for findings and reports. Empty when nothing useful was found.
    pub fn explain(&self) -> String {
        let mut out = vec![];
        match (&self.message, &self.code) {
            (Some(m), Some(c)) => out.push(format!("The server said: \"{m}\" (code {c})")),
            (Some(m), None) => out.push(format!("The server said: \"{m}\"")),
            (None, Some(c)) => out.push(format!("The server returned error code {c}")),
            (None, None) => {}
        }
        for f in &self.fields {
            out.push(match &f.sent {
                Some(v) => format!("The request sent {} = {v}", f.name),
                None => format!("The request did not include {}", f.name),
            });
        }
        out.extend(self.hints.iter().cloned());
        out.join("\n")
    }

    /// Does the server's message blame the server itself?
    pub fn server_fault(&self) -> bool {
        self.message.as_deref().is_some_and(|m| {
            let m = m.to_lowercase();
            SERVER_FAULT_WORDS.iter().any(|w| m.contains(w))
        })
    }

    /// The error names a request field that was missing or empty.
    pub fn bad_input(&self) -> bool {
        self.fields.iter().any(|f| f.sent.as_deref().is_none_or(empty))
    }
}

/// Look at a captured exchange and work out why it failed.
pub fn diagnose(ex: &Exchange) -> Diagnosis {
    let mut d = Diagnosis::default();
    let body = ex.resp_body.trim();
    let json = serde_json::from_str::<Value>(body).ok();
    if let Some(v) = &json {
        d.message = find_string(v, MESSAGE_KEYS, 0);
        d.code = find_code(v, 0);
        d.body_error = reports_failure(v);
    } else if body.starts_with('<') {
        d.message = html_title(body);
    } else {
        // Plain text: the first line, if it is short enough to be a message.
        let line = body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        if !line.is_empty() && line.len() <= 300 {
            d.message = Some(line.to_string());
        }
    }

    // Request fields the error points at.
    let sent = request_fields(ex);
    let mut named: Vec<String> = vec![];
    if let Some(v) = &json {
        collect_error_fields(v, &mut named, 0);
    }
    if let Some(m) = &d.message {
        for word in m.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).filter(|w| w.len() >= 3) {
            let w = word.trim_matches('.');
            let known = sent.iter().any(|(k, _)| leaf(k).eq_ignore_ascii_case(w) || k.eq_ignore_ascii_case(w));
            // Unknown words count only when they look like identifiers (camelCase or snake_case), and the server says that
            // it lacks them: "worker_pool is exhausted" names a part of the server.
            let ident =
                w.contains('_') || (w.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && w.chars().any(|c| c.is_ascii_uppercase()));
            if known || ident && lacks(m, w) {
                named.push(w.to_string());
            }
        }
    }
    for name in named {
        let hit = sent.iter().find(|(k, _)| k.eq_ignore_ascii_case(&name) || leaf(k).eq_ignore_ascii_case(leaf(&name)));
        let note = FieldNote {
            name: hit.map(|(k, _)| k.clone()).unwrap_or(name.clone()),
            sent: hit.map(|(k, v)| if is_secret(k) && !empty(v) { crate::flow::MASK.to_string() } else { crate::util::truncate(v, 80) }),
        };
        if !d.fields.iter().any(|f| f.name.eq_ignore_ascii_case(&note.name)) && d.fields.len() < 5 {
            d.fields.push(note);
        }
    }

    // Header hints.
    if let Some(h) = ex.header(&ex.resp_headers, "www-authenticate") {
        d.hints.push(format!("WWW-Authenticate: {}", crate::util::truncate(&h, 160)));
    }
    if ex.status == 429 {
        if let Some(h) = ex.header(&ex.resp_headers, "retry-after") {
            d.hints.push(format!("The server asks to retry after {h}"));
        }
    }
    if ex.status >= 400 && body.is_empty() {
        d.hints.push(if ex.source == "logcat" {
            "The response body was not captured (OkHttp logs bodies only at Level.BODY), or it was empty.".into()
        } else {
            "The response body was empty.".into()
        });
    }
    d
}

/// Does the message say that the request lacks `name`, or has a wrong value for it?
fn lacks(message: &str, name: &str) -> bool {
    // (Not by the name's own words: `invalid_grant`.)
    let rest = message.replace(name, " ").to_lowercase();
    let says = |list: &[&str]| list.iter().any(|w| rest.contains(w));
    says(&["required", "mandatory", "missing", "invalid", "not valid", "malformed", "not provided", "not supplied", "not specified"])
        || says(&["not present", "not-null", "not null", "be null", "is null", "be blank", "be empty", "is empty", "is undefined"])
        || says(&["must be", "must have", "must contain", "should be", " expected", "unknown field", "unrecognized field", "default value"])
        || says(&["parameter"])
        // (The same in other languages.)
        || says(&["obligatori", "obrigat", "requerid", "falta", "requis", "manquant", "erforderlich", "fehlt", "pflichtfeld"])
}

fn empty(sent: &str) -> bool {
    sent.is_empty() || sent == "null" || sent == "\"\""
}

fn leaf(path: &str) -> &str {
    path.rsplit(['.', '[']).next().unwrap_or(path).trim_end_matches(']')
}

/// The first non-empty string under one of `keys`, looking into common wrapper objects too.
fn find_string(v: &Value, keys: &[&str], depth: usize) -> Option<String> {
    if depth > 3 {
        return None;
    }
    match v {
        Value::Object(m) => {
            for k in keys {
                if let Some((_, val)) = m.iter().find(|(mk, _)| mk.eq_ignore_ascii_case(k)) {
                    if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 300) {
                        return Some(s.to_string());
                    }
                }
            }
            NESTED_KEYS.iter().filter_map(|k| m.get(*k)).find_map(|n| find_string(n, keys, depth + 1))
        }
        Value::Array(a) => a.iter().take(3).find_map(|n| find_string(n, keys, depth + 1)),
        _ => None,
    }
}

fn find_code(v: &Value, depth: usize) -> Option<String> {
    if depth > 3 {
        return None;
    }
    match v {
        Value::Object(m) => {
            for k in CODE_KEYS {
                if let Some((_, val)) = m.iter().find(|(mk, _)| mk.eq_ignore_ascii_case(k)) {
                    let s = match val {
                        Value::String(s) => s.trim().to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => continue,
                    };
                    if !s.is_empty() && s.len() <= 60 {
                        return Some(s);
                    }
                }
            }
            NESTED_KEYS.iter().filter_map(|k| m.get(*k)).find_map(|n| find_code(n, depth + 1))
        }
        Value::Array(a) => a.iter().take(3).find_map(|n| find_code(n, depth + 1)),
        _ => None,
    }
}

/// A body that says the call failed even though the HTTP status is 2xx.
fn reports_failure(v: &Value) -> bool {
    let Value::Object(m) = v else { return false };
    let get = |k: &str| m.iter().find(|(mk, _)| mk.eq_ignore_ascii_case(k)).map(|(_, v)| v);
    if ["success", "ok", "isSuccess", "is_success", "succeeded", "successful"].iter().any(|k| get(k) == Some(&Value::Bool(false))) {
        return true;
    }
    if ["status", "result", "outcome", "state"]
        .iter()
        .any(|k| get(k).and_then(Value::as_str).is_some_and(|s| FAILURE_WORDS.contains(&s.trim().to_lowercase().as_str())))
    {
        return true;
    }
    let present = |v: Option<&Value>| match v {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Bool(b)) => *b,
        _ => false,
    };
    if present(get("error")) || present(get("errors")) {
        return true;
    }
    ["errorCode", "error_code", "errCode"].iter().any(|k| {
        get(k).is_some_and(|c| {
            let s = c.as_str().map(str::to_string).unwrap_or_else(|| c.to_string());
            !["", "0", "00", "000", "null", "none", "ok", "success"].contains(&s.trim().to_lowercase().as_str())
        })
    })
}

/// Field names given by structured validation errors (`errors[].field`, `param`, `path`, `loc`, …).
fn collect_error_fields(v: &Value, out: &mut Vec<String>, depth: usize) {
    if depth > 3 {
        return;
    }
    match v {
        Value::Object(m) => {
            for k in ["field", "param", "parameter", "path", "property", "pointer", "loc", "attribute"] {
                match m.get(k) {
                    Some(Value::String(s)) if !s.is_empty() => out.push(s.trim_start_matches('/').replace('/', ".")),
                    Some(Value::Array(a)) => {
                        if let Some(s) = a.iter().rev().find_map(Value::as_str) {
                            out.push(s.to_string());
                        }
                    }
                    _ => {}
                }
            }
            for k in ["errors", "error", "fieldErrors", "field_errors", "violations", "details"] {
                if let Some(n) = m.get(k) {
                    if let Value::Object(fields) = n {
                        // {"errors": {"email": ["is invalid"]}}
                        if fields.values().all(|x| x.is_array() || x.is_string()) && !fields.contains_key("message") {
                            out.extend(fields.keys().cloned());
                        }
                    }
                    collect_error_fields(n, out, depth + 1);
                }
            }
        }
        Value::Array(a) => a.iter().take(10).for_each(|n| collect_error_fields(n, out, depth + 1)),
        _ => {}
    }
}

/// Every field the request carried, as (dotted path, value): JSON body, form body and query string.
pub fn request_fields(ex: &Exchange) -> Vec<(String, String)> {
    let mut out = vec![];
    if let Some(q) = ex.url.split_once('?').map(|(_, q)| q) {
        form_pairs(q, &mut out);
    }
    let body = ex.req_body.trim();
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        flatten("", &v, &mut out);
    } else if body.contains('=') && !body.contains(' ') && !body.starts_with('<') {
        form_pairs(body, &mut out);
    }
    out
}

fn form_pairs(s: &str, out: &mut Vec<(String, String)>) {
    for pair in s.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.push((super::redact::decode(k), super::redact::decode(v)));
    }
}

fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let p = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&p, x, out);
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate().take(20) {
                flatten(&format!("{prefix}[{i}]"), x, out);
            }
        }
        Value::String(s) => out.push((prefix.to_string(), format!("\"{s}\""))),
        o => out.push((prefix.to_string(), o.to_string())),
    }
}

fn html_title(body: &str) -> Option<String> {
    let lower = body.to_lowercase();
    let start = lower.find("<title>")? + "<title>".len();
    let end = lower[start..].find("</title>")? + start;
    let t = body[start..end].trim();
    (!t.is_empty()).then(|| format!("HTML page: {}", crate::util::truncate(t, 120)))
}

/// Is this field name one whose value must never be shown? Matches whole words of the name, so `cardPin`,
/// `new_password` and `accessToken` are secret but `shipping` is not.
pub fn is_secret(name: &str) -> bool {
    let name = leaf(name);
    let mut words: Vec<String> = vec![];
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            words.push(std::mem::take(&mut cur));
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        cur.push(c.to_ascii_lowercase());
    }
    words.push(cur);
    let whole = name.to_ascii_lowercase().replace(['_', '-'], "");
    words.iter().any(|w| SECRET_WORDS.contains(&w.as_str())) || SECRET_WORDS.contains(&whole.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(status: u16, req: &str, resp: &str) -> Exchange {
        Exchange {
            method: "POST".into(),
            url: "https://api.example.com/orders?coupon=SAVE10".into(),
            status,
            req_body: req.into(),
            resp_body: resp.into(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_the_servers_reason_and_the_request_field() {
        let d = diagnose(&ex(
            422,
            r#"{"amount": 6000, "currency": "INR"}"#,
            r#"{"error": {"code": "AMOUNT_LIMIT", "message": "amount must not exceed 5000"}}"#,
        ));
        assert_eq!(d.message.as_deref(), Some("amount must not exceed 5000"));
        assert_eq!(d.code.as_deref(), Some("AMOUNT_LIMIT"));
        assert_eq!(d.fields, [FieldNote { name: "amount".into(), sent: Some("6000".into()) }]);
        assert!(d.explain().contains("The request sent amount = 6000"));
    }

    #[test]
    fn spots_missing_fields_from_validation_errors() {
        let d = diagnose(&ex(400, r#"{"name": "A"}"#, r#"{"errors": [{"field": "deliveryAddress", "msg": "is required"}]}"#));
        assert!(d.fields.contains(&FieldNote { name: "deliveryAddress".into(), sent: None }));
        assert!(d.bad_input());
        let rails = diagnose(&ex(422, r#"{"user": {"name": ""}}"#, r#"{"errors": {"email": ["can't be blank"]}}"#));
        assert!(rails.fields.iter().any(|f| f.name == "email" && f.sent.is_none()));
    }

    /// A name in the message is not always a field: tables, pools and queues are the server's own.
    #[test]
    fn a_part_of_the_server_is_not_a_field_the_app_left_out() {
        let says = |m: &str| diagnose(&ex(500, r#"{"item": 4}"#, &serde_json::json!({"error": m}).to_string()));
        for m in [
            "orders_table is locked",
            "worker_pool is exhausted",
            "could not connect to orderStore",
            "relation orders_v2 does not exist",
            "job_queue is full",
            "Unexpected error in orderService",
            "Cannot read property 'userId' of undefined",
        ] {
            assert!(!says(m).bad_input() && says(m).fields.is_empty(), "{m}: {:?}", says(m).fields);
        }
        for m in [
            "user_id is required",
            "Missing parameter: userId",
            "null value in column \"user_id\" violates not-null constraint",
            "user_id cannot be empty",
            "Field 'user_id' doesn't have a default value",
            "user_id es obligatorio",
        ] {
            assert!(says(m).bad_input(), "{m}");
        }
    }

    #[test]
    fn finds_failures_hidden_in_200_responses() {
        assert!(diagnose(&ex(200, "", r#"{"success": false, "message": "Invalid beneficiary"}"#)).body_error);
        assert!(diagnose(&ex(200, "", r#"{"status": "FAILURE", "responseMessage": "Limit exceeded"}"#)).body_error);
        assert!(diagnose(&ex(200, "", r#"{"data": null, "errors": [{"message": "Not authorised"}]}"#)).body_error);
        assert!(!diagnose(&ex(200, "", r#"{"status": "SUCCESS", "errors": [], "errorCode": "00"}"#)).body_error);
        assert!(!diagnose(&ex(200, "", r#"{"items": []}"#)).body_error);
    }

    #[test]
    fn html_and_text_bodies() {
        let d = diagnose(&ex(502, "", "<html><head><title>502 Bad Gateway</title></head></html>"));
        assert_eq!(d.message.as_deref(), Some("HTML page: 502 Bad Gateway"));
        assert!(d.server_fault());
        assert_eq!(diagnose(&ex(500, "", "Database connection refused\nat ...")).message.as_deref(), Some("Database connection refused"));
    }

    #[test]
    fn never_shows_secrets() {
        let d = diagnose(&ex(400, r#"{"cardPin": "123456", "amount": 5}"#, r#"{"message": "cardPin is incorrect"}"#));
        assert_eq!(d.fields[0].sent.as_deref(), Some(crate::flow::MASK));
        assert!(is_secret("new_password") && is_secret("accessToken") && is_secret("otp") && is_secret("MPIN"));
        assert!(!is_secret("shipping") && !is_secret("keyboardType") && !is_secret("opinion"));
        // That it was sent empty is why the call failed.
        let d = diagnose(&ex(400, r#"{"password": ""}"#, r#"{"message": "password is required"}"#));
        assert!(d.bad_input() && d.explain().contains("The request sent password = \"\""), "{}", d.explain());
    }
}
