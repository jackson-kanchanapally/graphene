//! API traffic capture and triage.
//!
//! Sources: the built-in MITM proxy (full bodies, any platform) or OkHttp
//! logcat output (Android, zero setup). Every exchange is classified to
//! decide whether a failure belongs to the client or the backend.

pub mod diagnose;
pub mod logcat;
pub mod macproxy;
#[cfg(feature = "proxy")]
pub mod proxy;
pub mod redact;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::config::{CaptureMode, NetworkConfig};
use crate::device::{Device, Platform};
use crate::findings::{BackendEvidence, Category, Owner, Severity};

/// The source of an exchange that fetched a file of a web page: a picture, a script.
pub const PAGE_FILE: &str = "browser, page file";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Exchange {
    pub id: u64,
    pub started_ms: u64,
    pub duration_ms: u64,
    pub method: String,
    pub url: String,
    pub req_headers: Vec<(String, String)>,
    pub req_body: String,
    /// 0 = no response (connection error / timeout).
    pub status: u16,
    pub resp_headers: Vec<(String, String)>,
    pub resp_body: String,
    pub error: Option<String>,
    pub source: String,
    /// The address of the web page that asked (empty: not a browser).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub page: String,
    /// Answered by graphene itself to simulate a failure (`network: { fail: … }`, offline): never a finding.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub injected: bool,
}

impl Exchange {
    pub fn host(&self) -> &str {
        let rest = self.url.split("://").nth(1).unwrap_or(&self.url);
        rest.split(['/', '?']).next().unwrap_or(rest)
    }
    pub fn path(&self) -> &str {
        let rest = self.url.split("://").nth(1).unwrap_or(&self.url);
        rest.find('/').map(|i| &rest[i..]).unwrap_or("/")
    }
    pub fn header(&self, h: &[(String, String)], name: &str) -> Option<String> {
        h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    }
}

/// Body text kept per exchange (bytes).
pub const MAX_BODY: usize = 64 * 1024;

pub fn body_text(bytes: &[u8]) -> String {
    let cut = &bytes[..bytes.len().min(MAX_BODY)];
    if cut.iter().take(512).filter(|b| **b == 0).count() > 0 {
        return format!("<{} bytes binary>", bytes.len());
    }
    let mut s = String::from_utf8_lossy(cut).to_string();
    if bytes.len() > MAX_BODY {
        s.push_str(&format!("\n…[{} more bytes]", bytes.len() - MAX_BODY));
    }
    s
}

#[derive(Debug, Clone)]
pub struct ApiVerdict {
    pub category: Category,
    pub severity: Severity,
    pub owner: Owner,
    pub title: String,
    pub reason: String,
    /// What the request and response bodies say about the failure.
    pub diagnosis: diagnose::Diagnosis,
}

pub fn is_relevant(ex: &Exchange, cfg: &NetworkConfig) -> bool {
    let host = ex.host().to_lowercase();
    if cfg.ignore_hosts.iter().any(|h| ex.url.to_lowercase().contains(&h.to_lowercase())) {
        return false;
    }
    cfg.backend_hosts.is_empty() || cfg.backend_hosts.iter().any(|h| host.ends_with(&h.to_lowercase()))
}

/// The part of a host that one owner has: `shop.example.com` → `example.com`, `me.github.io` as it is. The names of this
/// computer and network are all one.
fn site(host: &str) -> String {
    let host = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h).to_lowercase();
    let ip = host.starts_with('[') || host.chars().all(|c| c.is_ascii_digit() || c == '.');
    let labels: Vec<&str> = host.split('.').collect();
    if ip || labels.len() < 2 || ["local", "localhost", "test", "internal"].contains(&labels[labels.len() - 1]) {
        return "here".into();
    }
    // Where everybody has a name of their own under another's.
    const SHARED: [&str; 12] = [
        "github.io",
        "gitlab.io",
        "vercel.app",
        "netlify.app",
        "pages.dev",
        "workers.dev",
        "web.app",
        "firebaseapp.com",
        "herokuapp.com",
        "azurewebsites.net",
        "onrender.com",
        "fly.dev",
    ];
    let two = labels[labels.len() - 2..].join(".");
    let country =
        labels[labels.len() - 1].len() == 2 && ["co", "com", "org", "net", "gov", "ac", "edu"].contains(&labels[labels.len() - 2]);
    if labels.len() > 2 && (country || SHARED.contains(&two.as_str())) { labels[labels.len() - 3..].join(".") } else { two }
}

/// Does a page only tell another company's service something with this call: a crash, a click, how fast it was? Nothing on
/// the page depends on the answer. Known by its host, which is not on the page's own site and says what it is for. (What
/// a path says is not enough: "/events" may well be the app's own.) `network.backend_hosts` says which hosts are the app's.
pub fn is_report_elsewhere(ex: &Exchange, cfg: &NetworkConfig) -> bool {
    const FOR: [&str; 14] = [
        "log",
        "logs",
        "analytics",
        "telemetry",
        "metrics",
        "rum",
        "beacon",
        "collector",
        "collect",
        "ingest",
        "pixel",
        "errors",
        "crash",
        "crashes",
    ];
    let page = Exchange { url: ex.page.clone(), ..Default::default() };
    if ex.page.is_empty() || site(page.host()) == site(ex.host()) || !cfg.backend_hosts.is_empty() {
        return false;
    }
    ex.host().to_lowercase().split(['.', '-', '_']).any(|w| FOR.contains(&w))
}

/// Decide whether an exchange is a problem, and whose, reading the bodies for the reason. What it says about it is
/// without secrets and personal data (`network.redact_fields`).
pub fn classify(ex: &Exchange, cfg: &NetworkConfig) -> Option<ApiVerdict> {
    if ex.injected {
        return None;
    }
    if !is_relevant(ex, cfg) {
        return None;
    }
    redact::learn(ex, cfg);
    let found = by_status(ex, cfg, &diagnose::diagnose(ex))?;
    if is_report_elsewhere(ex, cfg) {
        // (How long it took made nobody wait.)
        return (found.category != Category::Performance).then(|| ApiVerdict {
            category: Category::Api,
            severity: Severity::Low,
            owner: Owner::Unknown,
            title: format!(
                "Another company's service did not take a report: {} {}{} ({})",
                ex.method,
                ex.host(),
                ex.path().split('?').next().unwrap_or("/"),
                if ex.status == 0 { "no answer".into() } else { ex.status.to_string() }
            ),
            reason: "The page reports crashes, clicks or timings to this service, which is not on the app's own site: nothing on the \
                     page depends on it. Its key or address may be out of date. If it is part of your app, name your hosts in \
                     network.backend_hosts; to leave it out, add it to network.ignore_hosts."
                .into(),
            diagnosis: Default::default(),
        });
    }
    let shown = redact::clean(ex, cfg);
    let d = diagnose::diagnose(&shown);
    // (Judged by the call as it was; only worded without the values.)
    let (title, reason) = match by_status(&shown, cfg, &d) {
        Some(v) => (v.title, v.reason),
        None => (format!("Failed call: {} {}", shown.method, shown.path().split('?').next().unwrap_or("/")), String::new()),
    };
    let mut verdict = ApiVerdict { title, reason, ..found };
    // The server's own words make the title specific.
    if let Some(m) = &d.message {
        verdict.title = format!("{}: \"{}\"", verdict.title, crate::util::truncate(m, 70));
    }
    verdict.diagnosis = d;
    Some(verdict)
}

fn by_status(ex: &Exchange, cfg: &NetworkConfig, d: &diagnose::Diagnosis) -> Option<ApiVerdict> {
    let ep = format!("{} {}", ex.method, ex.path().split('?').next().unwrap_or("/"));
    let v = |cat, sev, owner, title: String, reason: &str| {
        Some(ApiVerdict { category: cat, severity: sev, owner, title, reason: reason.into(), diagnosis: Default::default() })
    };
    let ctype = ex.header(&ex.resp_headers, "content-type").unwrap_or_default();
    let has_auth = ex.header(&ex.req_headers, "authorization").is_some() || ex.header(&ex.req_headers, "cookie").is_some();
    let path_bug = ["null", "undefined", "NaN", "%7B", "{", "}"].iter().any(|t| ex.path().contains(t));

    match ex.status {
        0 => {
            let err = ex.error.clone().unwrap_or_else(|| "no response".into());
            let client_side =
                err.contains("UnknownHost") || err.contains("Cleartext") || err.contains("SSL") || err.contains("certificate");
            if client_side {
                v(
                    Category::Api,
                    Severity::High,
                    Owner::Client,
                    format!("Request failed before reaching server: {ep}"),
                    &format!("{err} — DNS, cleartext-traffic policy or TLS configuration in the app."),
                )
            } else {
                v(
                    Category::Api,
                    Severity::High,
                    Owner::Backend,
                    format!("No response / timeout: {ep}"),
                    &format!("{err} — server unreachable or too slow."),
                )
            }
        }
        s if s >= 500 && d.bad_input() && !d.server_fault() => v(
            Category::Api,
            Severity::High,
            Owner::Client,
            format!("Server error {s} on incomplete request: {ep}"),
            "The error names a field the app did not send (or sent empty), so the app built the request wrong. The server should also answer 4xx instead of 5xx for this.",
        ),
        s if s >= 500 => v(
            Category::Api,
            if s == 501 { Severity::Medium } else { Severity::High },
            Owner::Backend,
            format!("Server error {s}: {ep}"),
            "5xx responses are server-side failures.",
        ),
        429 => v(
            Category::Api,
            Severity::Medium,
            Owner::Backend,
            format!("Rate limited (429): {ep}"),
            "Server throttled the app during a normal test flow; check limits (or the app is retrying too aggressively).",
        ),
        401 | 403 if !has_auth => v(
            Category::Api,
            Severity::High,
            Owner::Client,
            format!("Unauthenticated request ({}): {ep}", ex.status),
            "The app sent no Authorization/Cookie header to a protected endpoint.",
        ),
        401 | 403 => v(
            Category::Api,
            Severity::High,
            Owner::Backend,
            format!("Credentials rejected ({}): {ep}", ex.status),
            "The app sent credentials but the server rejected them. Verify the token is valid; if it is expired the client should refresh it.",
        ),
        404 | 410 if ex.source == PAGE_FILE => v(
            Category::Functional,
            Severity::Medium,
            Owner::Client,
            format!("Missing file ({}): {ep}", ex.status),
            "The page refers to a picture, script, style or font that is not there: check the path and that the file is deployed.",
        ),
        404 if path_bug => v(
            Category::Api,
            Severity::High,
            Owner::Client,
            format!("Malformed URL (404): {ep}"),
            "The request path contains an unresolved value (null/undefined/template), so the client built the URL wrong.",
        ),
        404 => v(
            Category::Api,
            Severity::Medium,
            Owner::Backend,
            format!("Endpoint not found (404): {ep}"),
            "Endpoint missing on this backend/environment, or the app targets an old API version.",
        ),
        405 => v(
            Category::Api,
            Severity::Medium,
            Owner::Client,
            format!("Wrong HTTP method (405): {ep}"),
            "The app uses an HTTP method the endpoint does not accept.",
        ),
        400 | 409 | 422 if d.server_fault() && !d.bad_input() => v(
            Category::Api,
            Severity::High,
            Owner::Backend,
            format!("Request failed on the server ({}): {ep}", ex.status),
            "The status is 4xx, but the server's message describes a failure on its side, not a problem with the request.",
        ),
        400 | 409 | 413 | 415 | 422 => v(
            Category::Api,
            Severity::Medium,
            Owner::Client,
            format!("Request rejected ({}): {ep}", ex.status),
            "The server rejected the request payload; the client sends invalid or incomplete data (see the response body for the validation message).",
        ),
        s if (400..500).contains(&s) => {
            v(Category::Api, Severity::Medium, Owner::Unknown, format!("Client error {s}: {ep}"), "Unexpected 4xx response.")
        }
        s if (200..300).contains(&s) && d.body_error => {
            let owner = if d.server_fault() {
                Owner::Backend
            } else if d.bad_input() {
                Owner::Client
            } else {
                Owner::Unknown
            };
            v(
                Category::Api,
                Severity::Medium,
                owner,
                format!("API reported a failure ({s}): {ep}"),
                "The HTTP status is success, but the response body reports a failure. If this was expected (a negative test), ignore it; otherwise the screen may show success for a failed operation.",
            )
        }
        s if (200..300).contains(&s) => {
            let body = ex.resp_body.trim();
            if ctype.contains("json")
                && !body.is_empty()
                && !body.starts_with('<')
                && serde_json::from_str::<serde_json::Value>(body).is_err()
                && !body.contains("…[")
            {
                return v(
                    Category::Api,
                    Severity::High,
                    Owner::Backend,
                    format!("Invalid JSON in response: {ep}"),
                    "Server declared JSON but returned an unparsable body.",
                );
            }
            if ctype.contains("json") && body.starts_with('<') {
                return v(
                    Category::Api,
                    Severity::High,
                    Owner::Backend,
                    format!("HTML returned instead of JSON: {ep}"),
                    "Likely an error page from a proxy/gateway.",
                );
            }
            if ex.duration_ms > cfg.slow_ms {
                return v(
                    Category::Performance,
                    Severity::Low,
                    Owner::Backend,
                    format!("Slow response ({} ms): {ep}", ex.duration_ms),
                    &format!("Above the {} ms threshold.", cfg.slow_ms),
                );
            }
            None
        }
        _ => None,
    }
}

/// The request as text. Like the others below, of a call that `redact::clean` has been over.
fn request_text(ex: &Exchange) -> String {
    let mut s = format!("{} {}\n", ex.method, ex.url);
    for (k, v) in &ex.req_headers {
        let _ = writeln!(s, "{k}: {v}");
    }
    if !ex.req_body.is_empty() {
        let _ = write!(s, "\n{}\n", pretty(&ex.req_body));
    }
    s
}

fn response_text(ex: &Exchange) -> String {
    let mut s = if ex.status == 0 {
        format!("NO RESPONSE: {}\n", ex.error.clone().unwrap_or_default())
    } else {
        format!("HTTP {} ({} ms)\n", ex.status, ex.duration_ms)
    };
    for (k, v) in &ex.resp_headers {
        let _ = writeln!(s, "{k}: {v}");
    }
    if !ex.resp_body.is_empty() {
        let _ = write!(s, "\n{}\n", pretty(&ex.resp_body));
    }
    s
}

fn pretty(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| body.to_string())
}

fn curl(ex: &Exchange) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut s = format!(
        "#!/bin/sh\n# Reproduce the failing call. Values that graphene took out must be filled in.\ncurl -i -X {} {}",
        ex.method,
        q(&ex.url)
    );
    for (k, v) in &ex.req_headers {
        if ["host", "content-length", "connection", "accept-encoding"].contains(&k.to_lowercase().as_str()) {
            continue;
        }
        let _ = write!(s, " \\\n  -H {}", q(&format!("{k}: {v}")));
    }
    if !ex.req_body.is_empty() {
        let _ = write!(s, " \\\n  --data-raw {}", q(&ex.req_body));
    }
    s.push('\n');
    s
}

/// Save request/response/curl/json for a finding; returns evidence for it.
pub fn save_evidence(
    run_dir: &Path,
    finding_id: &str,
    ex: &Exchange,
    cfg: &NetworkConfig,
    excerpt_chars: usize,
) -> Result<BackendEvidence> {
    let ex = &redact::clean(ex, cfg);
    let rel = format!("api/{finding_id}");
    let dir = run_dir.join(&rel);
    std::fs::create_dir_all(&dir)?;
    let req = request_text(ex);
    let resp = response_text(ex);
    std::fs::write(dir.join("request.http"), &req)?;
    std::fs::write(dir.join("response.http"), &resp)?;
    std::fs::write(dir.join("curl.sh"), curl(ex))?;
    let why = diagnose::diagnose(ex).explain();
    if !why.is_empty() {
        std::fs::write(
            dir.join("why.txt"),
            format!("{} {} → {}\n\n{why}\n", ex.method, ex.url, if ex.status == 0 { "no response".into() } else { ex.status.to_string() }),
        )?;
    }
    std::fs::write(dir.join("exchange.json"), serde_json::to_vec_pretty(ex)?)?;
    Ok(BackendEvidence {
        method: ex.method.clone(),
        url: ex.url.clone(),
        status: ex.status,
        duration_ms: ex.duration_ms,
        request_file: format!("{rel}/request.http"),
        response_file: format!("{rel}/response.http"),
        curl_file: format!("{rel}/curl.sh"),
        request_excerpt: crate::util::truncate(&req, excerpt_chars),
        response_excerpt: crate::util::truncate(&resp, excerpt_chars),
    })
}

enum Source {
    Off,
    Logcat {
        tags: Vec<String>,
    },
    /// The browser's own reports (web).
    Browser,
    #[cfg(feature = "proxy")]
    Proxy(proxy::ProxyHandle),
}

/// A network condition for the rest of a test (`network:` step).
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Normal,
    Offline,
    /// Latency per request and response bandwidth in KB/s.
    Slow {
        latency_ms: u64,
        kbps: u64,
    },
    /// Requests whose URL contains the text get this answer, and never reach the server (one more rule each time; of two
    /// that fit, the later one counts).
    Fail(Answer),
}

/// What graphene answers instead of the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Answer {
    pub url_contains: String,
    pub status: u16,
    /// Without one: an error in graphene's words.
    pub body: Option<String>,
}

impl Answer {
    pub fn body(&self) -> String {
        self.body.clone().unwrap_or_else(|| format!("{{\"error\":\"simulated by graphene\",\"status\":{}}}", self.status))
    }

    pub fn content_type(&self) -> &'static str {
        let json = serde_json::from_str::<serde_json::Value>(&self.body()).is_ok();
        if json { "application/json" } else { "text/plain; charset=utf-8" }
    }

    /// The one of `rules` for this address.
    pub fn to<'a>(rules: &'a [Answer], url: &str) -> Option<&'a Answer> {
        rules.iter().rev().find(|a| url.contains(a.url_contains.as_str()))
    }
}

impl Condition {
    pub fn describe(&self) -> String {
        match self {
            Condition::Normal => "Network back to normal".into(),
            Condition::Offline => "Network offline".into(),
            Condition::Slow { latency_ms, kbps } => format!("Slow network ({latency_ms} ms latency, {kbps} KB/s)"),
            Condition::Fail(a) if a.body.is_none() => format!("Requests to {} fail with {}", a.url_contains, a.status),
            Condition::Fail(a) => format!("Requests to {} get the test's own answer, not the server's ({})", a.url_contains, a.status),
        }
    }
}

/// Start the proxy on `proxy_port`, or the next free port when another graphene run (or anything else) has it.
#[cfg(feature = "proxy")]
fn start_proxy(cfg: &NetworkConfig, store: Arc<Mutex<Vec<Exchange>>>) -> Result<(proxy::ProxyHandle, u16)> {
    let mut last = None;
    for port in cfg.proxy_port..cfg.proxy_port.saturating_add(40) {
        match proxy::start(port, cfg.mitm, cfg.passthrough_hosts.clone(), store.clone()) {
            Ok(h) => return Ok((h, port)),
            Err(e) if format!("{e:#}").contains("is busy") => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no free proxy port")))
}

/// Live capture attached to a session.
pub struct NetworkCapture {
    source: Source,
    store: Arc<Mutex<Vec<Exchange>>>,
    seen: usize,
    pub mode: String,
    pub notes: Vec<String>,
    /// iOS simulator: this run is the one capturing its simulator (other runs' proxies hand it its connections).
    registration: Option<macproxy::Registration>,
    /// iOS simulator while another run has the Mac's proxy: waits to take it over.
    standby: Option<Standby>,
}

/// Waits for the run that has the Mac's proxy to finish, then points the proxy at this run's port. Meanwhile the
/// owner hands this run's simulator connections over, so nothing is missed but the second or so in between.
struct Standby {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Standby {
    #[cfg(feature = "proxy")]
    fn start(port: u16, service: String, simulators_only: Arc<std::sync::atomic::AtomicBool>) -> Standby {
        use std::sync::atomic::Ordering;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let quit = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut held = None;
            while !quit.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if held.is_none() && macproxy::owner().is_none() {
                    if let Ok(sp) = macproxy::SystemProxy::enable(port, &service) {
                        // Now the Mac's apps and other simulators reach this proxy too: keep to our own.
                        simulators_only.store(true, Ordering::SeqCst);
                        held = Some(sp);
                    }
                }
            }
            drop(held); // puts the Mac's settings back
        });
        Standby { stop, thread: Some(thread) }
    }
}

impl Drop for Standby {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl NetworkCapture {
    pub fn off() -> Self {
        NetworkCapture {
            source: Source::Off,
            store: Default::default(),
            seen: 0,
            mode: "off".into(),
            notes: vec![],
            registration: None,
            standby: None,
        }
    }

    pub fn start(cfg: &NetworkConfig, device: &mut dyn Device) -> Result<Self> {
        let platform = device.platform();
        let mode = match cfg.capture {
            CaptureMode::Auto => match platform {
                Platform::Android => CaptureMode::Logcat,
                Platform::Ios if cfg.ios_system_proxy || macproxy::ca_marker(&device.info().id).is_file() => CaptureMode::Proxy,
                Platform::Ios => CaptureMode::Off,
                Platform::Web => CaptureMode::Off,
            },
            m => m,
        };
        let mut nc = NetworkCapture::off();
        if platform == Platform::Web {
            if cfg.capture != CaptureMode::Off {
                nc.source = Source::Browser;
                nc.mode = "browser".into();
            }
            return Ok(nc);
        }
        match mode {
            CaptureMode::Off | CaptureMode::Auto => {
                nc.notes.push("Network capture is off (set `network.capture: proxy` to capture API calls).".into());
            }
            CaptureMode::Logcat => {
                if platform != Platform::Android {
                    nc.notes.push("logcat capture is Android-only; network capture disabled.".into());
                } else {
                    device.clear_logs()?;
                    nc.source = Source::Logcat { tags: cfg.logcat_tags.clone() };
                    nc.mode = "logcat".into();
                }
            }
            CaptureMode::Proxy => {
                #[cfg(feature = "proxy")]
                {
                    let sim = device.info().kind == "simulator";
                    let (handle, port) = start_proxy(cfg, nc.store.clone())?;
                    if port != cfg.proxy_port {
                        nc.notes
                            .push(format!("Proxy port {} is in use (another graphene run?): capturing on port {port}.", cfg.proxy_port));
                    }
                    let udid = device.info().id.clone();
                    if platform == Platform::Ios && !sim {
                        nc.notes.push("Proxy running but a physical iPhone's traffic is not routed through it: set the iPhone's Wi-Fi proxy to this Mac (port {}) and trust the CA (`graphene ca`).".replace("{}", &port.to_string()));
                    } else if platform != Platform::Ios {
                        if let Err(e) = device.set_proxy(Some(port), &cfg.macos_network_service) {
                            nc.notes.push(format!("Could not set device proxy: {e:#}"));
                        }
                    } else {
                        // Simulators share the Mac's one system proxy. This run records its own simulator's calls
                        // only; the run that has the proxy hands this one its simulator's connections.
                        *handle.simulator.lock().unwrap() = Some(udid.clone());
                        nc.registration = macproxy::register(&udid, port).ok();
                        let took = match macproxy::owner() {
                            None => device.set_proxy(Some(port), &cfg.macos_network_service),
                            Some(pid) => Err(anyhow::anyhow!("another graphene run (process {pid}) has the Mac's proxy")),
                        };
                        match (took, macproxy::owner()) {
                            // The Mac's own traffic now goes through graphene too: leave it alone.
                            (Ok(()), _) => handle.simulators_only.store(true, std::sync::atomic::Ordering::SeqCst),
                            // Another run has it (or took it just now): its proxy sends this simulator's calls here,
                            // and this run takes the proxy over when that run ends.
                            (Err(_), Some(pid)) if nc.registration.is_some() => {
                                nc.notes.push(format!(
                                    "Another graphene run (process {pid}) has the Mac's proxy: it passes this simulator's API calls on to this run."
                                ));
                                nc.standby = Some(Standby::start(port, cfg.macos_network_service.clone(), handle.simulators_only.clone()));
                            }
                            (Err(e), _) => nc.notes.push(format!("Could not set device proxy: {e:#}")),
                        }
                        if !macproxy::ca_marker(&udid).is_file() {
                            nc.notes.push(
                                "HTTPS calls show up only once the simulator trusts graphene's CA: run `graphene setup-capture` once."
                                    .into(),
                            );
                        }
                    }
                    nc.source = Source::Proxy(handle);
                    nc.mode = "proxy".into();
                }
                #[cfg(not(feature = "proxy"))]
                nc.notes.push("graphene was built without the `proxy` feature.".into());
            }
        }
        Ok(nc)
    }

    /// New exchanges since the last poll.
    pub fn poll(&mut self, device: &mut dyn Device) -> Vec<Exchange> {
        if let Source::Logcat { tags } = &self.source {
            if let Ok(text) = device.read_logs(tags) {
                let parsed = logcat::parse(&text);
                let mut st = self.store.lock().unwrap();
                if parsed.len() >= st.len() {
                    *st = parsed;
                }
            }
        }
        if matches!(self.source, Source::Browser) {
            let calls = device.calls();
            self.store.lock().unwrap().extend(calls);
        }
        let st = self.store.lock().unwrap();
        let new = st[self.seen.min(st.len())..].to_vec();
        self.seen = st.len();
        new
    }

    /// Apply a network condition through the proxy. `false` when capture is not running through the proxy.
    pub fn set_condition(&mut self, c: &Condition) -> bool {
        #[cfg(feature = "proxy")]
        if let Source::Proxy(h) = &self.source {
            let mut f = h.faults.lock().unwrap();
            match c {
                Condition::Normal => *f = proxy::Faults::default(),
                Condition::Offline => f.offline = true,
                Condition::Slow { latency_ms, kbps } => {
                    f.offline = false;
                    f.latency_ms = *latency_ms;
                    f.kbps = *kbps;
                }
                Condition::Fail(a) => f.fail.push(a.clone()),
            }
            return true;
        }
        let _ = c;
        false
    }

    /// The port calls are captured on, when capture runs through the proxy.
    pub fn proxy_port(&self) -> Option<u16> {
        #[cfg(feature = "proxy")]
        if let Source::Proxy(h) = &self.source {
            return Some(h.port);
        }
        None
    }

    pub fn all(&self) -> Vec<Exchange> {
        self.store.lock().unwrap().clone()
    }

    pub fn stop(&mut self, device: &mut dyn Device) {
        self.standby = None;
        self.registration = None;
        #[cfg(feature = "proxy")]
        if let Source::Proxy(h) = &mut self.source {
            let _ = device.set_proxy(None, "");
            h.stop();
        }
        let _ = device;
        self.source = Source::Off;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(status: u16, path: &str) -> Exchange {
        Exchange { method: "POST".into(), url: format!("https://api.x.com{path}"), status, duration_ms: 120, ..Default::default() }
    }

    #[cfg(feature = "proxy")]
    #[test]
    fn the_proxy_moves_to_the_next_port_when_its_port_is_taken() {
        // Another run's proxy on the configured port.
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let cfg = NetworkConfig { proxy_port: port, ..Default::default() };
        let (mut h, got) = start_proxy(&cfg, Default::default()).unwrap();
        assert_ne!(got, port);
        assert!(got > port && u32::from(got) < u32::from(port) + 40);
        h.stop();
    }

    #[test]
    fn a_report_to_another_company_is_told_from_a_call_of_the_app() {
        let cfg = NetworkConfig::default();
        let call = |page: &str, method: &str, url: &str| Exchange {
            method: method.into(),
            url: url.into(),
            page: page.into(),
            status: 401,
            ..Default::default()
        };
        let shop = "https://www.shop.example/cart";
        let report = call(shop, "POST", "https://telemetry.watcher.example/v1/submit?token=abc");
        let v = classify(&report, &cfg).unwrap();
        assert_eq!((v.severity, v.owner), (Severity::Low, Owner::Unknown));
        assert!(v.title.starts_with("Another company's service") && !v.title.contains("token"), "{}", v.title);
        // The app's own: on the page's site, by what `backend_hosts` says, or with a name that says nothing of reports.
        for own in [
            call(shop, "POST", "https://telemetry.shop.example/v1/submit"),
            call(shop, "POST", "https://api.payments.example/v1/events"),
            call("http://localhost:3000/", "POST", "https://api.shop.example/logs"),
            call("http://localhost:3000/", "POST", "http://127.0.0.1:4000/metrics"),
            call("", "POST", "https://telemetry.watcher.example/v1/submit"),
        ] {
            assert!(!is_report_elsewhere(&own, &cfg), "{} from {}", own.url, own.page);
            assert_ne!(classify(&own, &cfg).unwrap().severity, Severity::Low, "{}", own.url);
        }
        let named = NetworkConfig { backend_hosts: vec!["watcher.example".into()], ..Default::default() };
        assert!(!is_report_elsewhere(&report, &named));
        // One that only took long made nobody wait.
        assert!(classify(&Exchange { status: 200, duration_ms: 60_000, ..report }, &cfg).is_none());
    }

    #[test]
    fn a_site_is_the_part_of_a_host_with_one_owner() {
        for (a, b, same) in [
            ("www.shop.example", "api.shop.example:8443", true),
            ("www.shop.co.uk", "www.bank.co.uk", false),
            ("me.github.io", "you.github.io", false),
            ("localhost:3000", "127.0.0.1:4000", true),
            ("localhost:3000", "shop.example", false),
        ] {
            assert_eq!(site(a) == site(b), same, "{a} and {b}");
        }
    }

    #[test]
    fn triage() {
        let cfg = NetworkConfig::default();
        assert_eq!(classify(&ex(500, "/login"), &cfg).unwrap().owner, Owner::Backend);
        assert_eq!(classify(&ex(422, "/login"), &cfg).unwrap().owner, Owner::Client);
        assert_eq!(classify(&ex(404, "/users/null"), &cfg).unwrap().owner, Owner::Client);
        assert_eq!(classify(&ex(401, "/me"), &cfg).unwrap().owner, Owner::Client);
        let mut authed = ex(401, "/me");
        authed.req_headers.push(("Authorization".into(), "Bearer x".into()));
        assert_eq!(classify(&authed, &cfg).unwrap().owner, Owner::Backend);
        assert!(classify(&ex(200, "/ok"), &cfg).is_none());
        let mut bad = ex(200, "/feed");
        bad.resp_headers.push(("Content-Type".into(), "application/json".into()));
        bad.resp_body = "{\"items\": [".into();
        assert_eq!(classify(&bad, &cfg).unwrap().owner, Owner::Backend);
        let mut ignored = ex(500, "/collect");
        ignored.url = "https://www.google-analytics.com/collect".into();
        assert!(classify(&ignored, &cfg).is_none());
    }

    #[test]
    fn reads_bodies_to_explain_failures() {
        let cfg = NetworkConfig::default();
        let with = |status, req: &str, resp: &str| {
            let mut e = ex(status, "/orders");
            e.req_body = req.into();
            e.resp_body = resp.into();
            classify(&e, &cfg)
        };
        // A 200 whose body says it failed is still a failure, with the server's words in the title.
        let v = with(200, r#"{"amount": 10}"#, r#"{"status": "FAILURE", "message": "Daily limit reached"}"#).unwrap();
        assert!(v.title.ends_with("\"Daily limit reached\""), "{}", v.title);
        assert!(with(200, "{}", r#"{"status": "SUCCESS"}"#).is_none());
        // 4xx whose message blames the server belongs to the backend.
        assert_eq!(with(400, "{}", r#"{"message": "Internal error while saving"}"#).unwrap().owner, Owner::Backend);
        // 5xx caused by a field the app never sent belongs to the client.
        let v = with(500, r#"{"name": "A"}"#, r#"{"errors": [{"field": "deliveryAddress", "message": "is required"}]}"#).unwrap();
        assert_eq!(v.owner, Owner::Client);
        assert!(v.diagnosis.explain().contains("did not include deliveryAddress"));
    }

    #[test]
    fn saved_evidence_explains_and_masks() {
        let cfg = NetworkConfig::default();
        let mut e = ex(422, "/pay");
        e.req_body = r#"{"amount": 6000, "pin": "123456"}"#.into();
        e.resp_body = r#"{"code": "LIMIT", "message": "amount must not exceed 5000"}"#.into();
        let dir = std::env::temp_dir().join(format!("graphene-evidence-test-{}", std::process::id()));
        save_evidence(&dir, "GF-001", &e, &cfg, 400).unwrap();
        let why = std::fs::read_to_string(dir.join("api/GF-001/why.txt")).unwrap();
        assert!(why.contains("amount must not exceed 5000") && why.contains("amount = 6000"), "{why}");
        for f in ["request.http", "curl.sh", "exchange.json"] {
            assert!(!std::fs::read_to_string(dir.join("api/GF-001").join(f)).unwrap().contains("123456"), "{f} shows the PIN");
        }
        // A login sent as a form, and personal data that the app was told about.
        let cfg = NetworkConfig { redact_fields: vec!["email".into()], ..Default::default() };
        let mut e = ex(422, "/customers/lee@example.com");
        e.req_headers.push(("Authorization".into(), "Bearer abcdefghij-SECRET".into()));
        e.req_body = "email=lee%40example.com&password=hunter-22".into();
        e.resp_body = r#"{"message": "email lee@example.com is not allowed"}"#.into();
        let b = save_evidence(&dir, "GF-002", &e, &cfg, 400).unwrap();
        let mut texts: Vec<(String, String)> = ["request.http", "response.http", "curl.sh", "exchange.json", "why.txt"]
            .map(|f| (f.to_string(), std::fs::read_to_string(dir.join("api/GF-002").join(f)).unwrap()))
            .to_vec();
        texts.push(("evidence".into(), format!("{b:?}")));
        let v = classify(&e, &cfg).unwrap();
        texts.push(("finding".into(), format!("{v:?}")));
        for (f, t) in &texts {
            assert!(t.contains("<email-"), "{f}: {t}");
            assert!(!["lee", "hunter", "abcdefghij"].iter().any(|s| t.contains(s)), "{f}: {t}");
        }
        assert!(texts[4].1.contains("The request sent email = <email-"), "{}", texts[4].1);
        // Whose fault it is does not depend on the setting.
        let plain = classify(&e, &NetworkConfig::default()).unwrap();
        assert_eq!((plain.owner, plain.severity, plain.category), (v.owner, v.severity, v.category));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
