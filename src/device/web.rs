//! Web apps, in Chrome, Edge, Brave or Chromium: graphene starts the browser that is installed with an empty profile
//! of its own and drives it over the DevTools protocol (see cdp.rs). No driver, extension or Node is needed.
//!
//! A page is read as a list of elements (web.js), like a phone's screen. Coordinates are CSS pixels of the window.

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::cdp::Cdp;
use super::{CrashReport, Device, DeviceInfo, Element, Key, Platform, Rect, Revealed, Setting};
use crate::config::{Config, NetworkConfig, WebApp};
use crate::network::{self, Condition, Exchange, body_text};
use crate::util;

const READ: &str = include_str!("web.js");
/// The phone that `chrome-phone` is: a mid-size one. (width, height, pixels per CSS pixel)
const PHONE: (i32, i32, f64) = (390, 844, 2.0);
const PHONE_SUFFIX: &str = "-phone";
/// How long a page may take to answer.
const ANSWER: Duration = Duration::from_secs(20);
/// Elements that something lies over are this far to the left of where they are (ASIDE in web.js).
pub const COVERED: i32 = -50_000;
/// Two clicks at the same place are a double click when they come this soon after one another.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// Frames of other sites that are looked into (advertisements can be many).
const MAX_FRAMES: usize = 12;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Browsers in order of preference: id, name, and where each system keeps them.
fn known_browsers() -> Vec<(&'static str, &'static str, Vec<PathBuf>)> {
    let found = |mac: &str, linux: &[&str], windows: &str| -> Vec<PathBuf> {
        if cfg!(target_os = "macos") {
            let app = format!("Applications/{mac}.app/Contents/MacOS/{mac}");
            let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(&app));
            [Some(Path::new("/").join(&app)), home].into_iter().flatten().collect()
        } else if cfg!(windows) {
            let vars = ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"];
            vars.iter().filter_map(|v| Some(PathBuf::from(std::env::var_os(v)?).join(windows))).collect()
        } else {
            linux.iter().filter_map(|n| util::which(n)).collect()
        }
    };
    vec![
        ("chrome", "Chrome", found("Google Chrome", &["google-chrome", "google-chrome-stable"], r"Google\Chrome\Application\chrome.exe")),
        ("edge", "Edge", found("Microsoft Edge", &["microsoft-edge", "microsoft-edge-stable"], r"Microsoft\Edge\Application\msedge.exe")),
        ("chromium", "Chromium", found("Chromium", &["chromium", "chromium-browser"], r"Chromium\Application\chrome.exe")),
        ("brave", "Brave", found("Brave Browser", &["brave-browser", "brave"], r"BraveSoftware\Brave-Browser\Application\brave.exe")),
    ]
}

/// The browsers that are installed: id, name, program. `CHROME_PATH` names one that is somewhere else.
fn browsers() -> Vec<(&'static str, &'static str, PathBuf)> {
    let own = std::env::var_os("CHROME_PATH").map(PathBuf::from).filter(|p| p.is_file());
    let mut v: Vec<_> = known_browsers()
        .into_iter()
        .filter_map(|(id, name, paths)| Some((id, name, paths.into_iter().find(|p| p.is_file())?)))
        .filter(|(id, ..)| own.is_none() || *id != "chrome")
        .collect();
    if let Some(p) = own {
        v.insert(0, ("chrome", "Chrome", p));
    }
    v
}

/// Every browser, each with a window as on a computer and as on a phone.
pub fn list() -> Vec<DeviceInfo> {
    let one = |id: String, name: String, os: &str| DeviceInfo {
        id,
        platform: Platform::Web,
        name,
        os_version: os.into(),
        kind: "browser".into(),
    };
    let found = browsers();
    let computer = found.iter().map(|(id, name, _)| one(id.to_string(), name.to_string(), "computer"));
    let phone = found.iter().map(|(id, name, _)| one(format!("{id}{PHONE_SUFFIX}"), format!("{name} (phone)"), "phone size"));
    computer.chain(phone).collect()
}

/// Another copy of a browser, to run flows side by side.
pub fn copy(d: &DeviceInfo, n: &str) -> DeviceInfo {
    DeviceInfo { id: format!("{}#{n}", d.id), name: format!("{} {n}", d.name), ..d.clone() }
}

pub fn is_copy(d: &DeviceInfo) -> bool {
    d.platform == Platform::Web && d.id.contains('#')
}

/// Is this the address of a web app, and not an app id?
pub fn is_address(app: &str) -> bool {
    ["http://", "https://", "file://", "localhost:", "127.0.0.1:"].iter().any(|s| app.starts_with(s))
        // (A page of the project. No app is called that.)
        || [".html", ".htm"].iter().any(|s| app.ends_with(s))
}

/// The address to open, as people write it: `localhost:3000`, `shop.example.com`, or a page in the project.
pub fn address(url: &str, root: &Path) -> String {
    let url = url.trim();
    if url.contains("://") || url.is_empty() {
        return url.to_string();
    }
    let file = root.join(url);
    if file.is_file() || url.ends_with(".html") && !url.contains(':') {
        let p = file.canonicalize().unwrap_or(file).to_string_lossy().replace('\\', "/");
        let p = p.trim_start_matches("//?/").replace('%', "%25").replace(' ', "%20").replace('#', "%23");
        return format!("file://{}{p}", if p.starts_with('/') { "" } else { "/" });
    }
    let host = url.split(['/', ':', '?']).next().unwrap_or_default();
    format!("http{}://{url}", if is_local(host) || url.contains(':') { "" } else { "s" })
}

fn is_local(host: &str) -> bool {
    host == "localhost"
        || [".localhost", ".local", ".test"].iter().any(|s| host.ends_with(s))
        || host == "0.0.0.0"
        || host == "[::1]"
        || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback() || ip.is_private())
}

/// (scheme, host, port) of an `http(s)` address.
fn parts(url: &str) -> Option<(&str, String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let usual = match scheme {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let (name, port) = match host.rsplit_once(':') {
        Some((h, p)) if !p.ends_with(']') => (h, p.parse().ok()?),
        _ => (host, usual),
    };
    Some((scheme, name.to_string(), port))
}

/// What a link on the page `base` leads to.
fn join(base: &str, link: &str) -> String {
    if link.contains("://") || link.starts_with("about:") || link.starts_with("data:") {
        return link.to_string();
    }
    let page = base.split('#').next().unwrap_or(base);
    if link.starts_with('#') {
        return format!("{page}{link}");
    }
    let page = page.split('?').next().unwrap_or(page);
    if link.starts_with('?') {
        return format!("{page}{link}");
    }
    let after = page.find("://").map_or(0, |i| i + 3);
    let root = page[after..].find('/').map_or(page.len(), |i| after + i);
    let folder = page[root..].rfind('/').map_or(page.len(), |i| root + i);
    // (A page opened as a file has no root of its own but its folder.)
    match link.strip_prefix('/') {
        Some(l) if !page.starts_with("file:") => format!("{}/{l}", &page[..root]),
        Some(l) => format!("{}/{l}", &page[..folder]),
        None => format!("{}/{link}", &page[..folder]),
    }
}

/// Does something answer at this address?
fn answers(url: &str) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Some((_, host, port)) = parts(url) else { return true };
    let host = host.trim_matches(['[', ']']);
    (host, port).to_socket_addrs().is_ok_and(|mut a| a.any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(1000)).is_ok()))
}

/// A program and everything it starts, ended together: when this is dropped, and (not on Windows) also when graphene
/// is killed.
pub struct Group {
    child: Child,
    watch: Option<Child>,
}

impl Group {
    fn spawn(cmd: &mut Command, folder: Option<&Path>) -> Result<Group> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(cmd, 0);
        let child = cmd.stdin(Stdio::null()).spawn()?;
        // It waits for its input to end, which it does when graphene does.
        let watch = cfg!(unix).then(|| {
            let script = "cat >/dev/null; kill -TERM -$1 2>/dev/null; sleep 2; kill -KILL -$1 2>/dev/null; [ -n \"$2\" ] && rm -rf \"$2\"";
            let mut w = Command::new("sh");
            w.args(["-c", script, "graphene", &child.id().to_string()]).args(folder);
            w.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut w, 0);
            w.spawn().ok()
        });
        Ok(Group { child, watch: watch.flatten() })
    }

    fn ended(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|s| s.is_some())
    }

    /// Give it `wait` to end by itself.
    fn wait(&mut self, wait: Duration) {
        let until = Instant::now() + wait;
        while !self.ended() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if cfg!(windows) && !self.ended() {
            let _ = util::run("taskkill", &["/PID", &self.child.id().to_string(), "/T", "/F"]);
        }
        if let Some(w) = &mut self.watch {
            drop(w.stdin.take());
        }
        self.wait(Duration::from_secs(3));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The app's own server, for several runs at once: none of them ends it for the others.
pub fn shared_server(cfg: &Config) -> Result<Option<Group>> {
    let Some(app) = &cfg.app.web else { return Ok(None) };
    start_server(app, &cfg.root, &address(&app.url, &cfg.root))
}

/// A log file only this user can read, written afresh; a link left in its place is removed, not followed.
fn private_log(path: &Path) -> std::io::Result<std::fs::File> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::remove_file(path)?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        o.mode(0o600);
        let f = o.open(path)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        return Ok(f);
    }
    #[allow(unreachable_code)]
    o.open(path)
}

/// Start the app's own server (`app.web.start`) when nothing answers at its address.
fn start_server(app: &WebApp, root: &Path, url: &str) -> Result<Option<Group>> {
    let local = parts(url).is_some_and(|(_, host, _)| is_local(&host));
    if !local || answers(url) {
        return Ok(None);
    }
    let Some(start) = app.start.as_ref().filter(|s| !s.trim().is_empty()) else {
        return Err(super::NotRunning(format!(
            "nothing answers at {url}: start your web app first, or have graphene do it with `start: npm run dev` under app.web in \
             graphene.yaml"
        ))
        .into());
    };
    eprintln!("  starting your web app: {start}");
    // In the project's own folder, not the shared temporary one, where another user could set the name up first.
    let ws = root.join(crate::config::WORKSPACE);
    crate::config::ensure_workspace_dir(&ws);
    let log = ws.join("web-server.log");
    let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    cmd.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(start).current_dir(root);
    let out = private_log(&log).with_context(|| format!("writing {}", log.display()))?;
    cmd.stdout(out.try_clone()?).stderr(out);
    let mut server = Group::spawn(&mut cmd, None).with_context(|| format!("starting `{start}`"))?;
    let until = Instant::now() + Duration::from_secs(app.start_timeout_s);
    while !answers(url) {
        let ended = server.ended();
        if ended || Instant::now() > until {
            let said = std::fs::read_to_string(&log).unwrap_or_default();
            let lines: Vec<&str> = said.lines().filter(|l| !l.trim().is_empty()).collect();
            let last = lines[lines.len().saturating_sub(8)..].join("\n  ");
            let why = if ended { "ended".into() } else { format!("did not answer within {} s", app.start_timeout_s) };
            return Err(super::NotRunning(format!("`{start}` {why} before anything answered at {url}. It said:\n  {last}")).into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(Some(server))
}

struct Browser {
    cdp: Arc<Cdp>,
    group: Group,
    profile: PathBuf,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.cdp.send("", "Browser.close", json!({}));
        self.group.wait(Duration::from_secs(3));
        if cfg!(windows) {
            let _ = util::run("taskkill", &["/PID", &self.group.child.id().to_string(), "/T", "/F"]);
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }
}

#[derive(Clone)]
struct Tab {
    session: String,
    target: String,
    crashed: bool,
}

/// A frame with a page of another site, which the browser keeps apart.
#[derive(Clone)]
struct Frame {
    session: String,
    target: String,
    parent: String,
}

struct Dialog {
    session: String,
    kind: String,
    text: String,
    typed: String,
}

impl Dialog {
    /// What it looks like: the browser draws it outside the page.
    fn elements(&self, (w, h): (i32, i32)) -> Vec<Element> {
        let (x, y) = (w / 2 - 150, h / 2 - 70);
        let one = |class: &str, text: &str, x1: i32, y1: i32, w: i32, h: i32| Element {
            text: text.into(),
            class: format!("web.{class}"),
            bounds: Rect { x1, y1, x2: x1 + w, y2: y1 + h },
            enabled: true,
            clickable: class == "Button",
            editable: class == "TextField",
            focused: class == "TextField",
            ..Default::default()
        };
        let mut v = vec![one("Text", &self.text, x, y, 300, 40)];
        if self.kind == "prompt" {
            v.push(one("TextField", &self.typed, x, y + 45, 300, 40));
        }
        if self.kind != "alert" {
            v.push(one("Button", "Cancel", x, y + 92, 140, 48));
        }
        v.push(one("Button", "OK", x + 160, y + 92, 140, 48));
        v
    }
}

/// How the window looks and what the browser makes believe; every tab gets it.
#[derive(Clone)]
struct Look {
    size: (i32, i32),
    pixels: f64,
    phone: bool,
    zoom: f64,
    dark: bool,
    place: Option<(f64, f64)>,
    offline: bool,
    latency_ms: u64,
    kbps: u64,
    /// What is answered instead of the server.
    fail: Vec<crate::network::Answer>,
    agent: String,
}

struct Asked {
    ex: Exchange,
    kind: String,
    /// On the browser's clock, and on this one.
    since: f64,
    asked: Instant,
}

impl Asked {
    /// May the page change once it is answered? (Not for pictures, fonts and what is only reported to somebody.)
    fn awaited(&self) -> bool {
        matches!(self.kind.as_str(), "Document" | "XHR" | "Fetch" | "Script" | "Stylesheet")
    }
}

#[derive(Default)]
struct State {
    tabs: Vec<Tab>,
    frames: Vec<Frame>,
    /// Where the scripts of each frame run: (session, context, frame)
    contexts: Vec<(String, i64, String)>,
    dialog: Option<Dialog>,
    asked: HashMap<(String, String), Asked>,
    /// Finished requests, whose answers have yet to be fetched: (session, request, request wanted)
    done: Vec<(String, String, bool, Exchange)>,
    errors: Vec<CrashReport>,
    logs: Vec<(u64, String)>,
    media: Vec<String>,
    drag: Option<Value>,
    origins: BTreeSet<String>,
    look: Option<Look>,
    /// When a request that a page may be waiting for last ended.
    ended: Option<Instant>,
}

impl State {
    fn headers(v: &Value) -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
        v.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), text(v))).collect()).unwrap_or_default()
    }

    fn answered(&mut self, key: &(String, String), r: &Value) {
        if let Some(a) = self.asked.get_mut(key) {
            a.ex.status = r["status"].as_u64().unwrap_or(0) as u16;
            a.ex.resp_headers = Self::headers(&r["headers"]);
        }
    }

    /// A request that is no longer under way.
    fn given_up(&mut self, key: &(String, String)) -> Option<Asked> {
        let a = self.asked.remove(key)?;
        if a.awaited() {
            self.ended = Some(Instant::now());
        }
        Some(a)
    }

    fn finished(&mut self, key: (String, String), at: f64, body: bool) {
        let Some(mut a) = self.given_up(&key) else { return };
        a.ex.duration_ms = ((at - a.since).max(0.0) * 1000.0) as u64;
        let call = matches!(a.kind.as_str(), "XHR" | "Fetch" | "Document");
        let failed = a.ex.status >= 400 || a.ex.error.is_some();
        if matches!(a.kind.as_str(), "Image" | "Script" | "Stylesheet" | "Font" | "Media") {
            a.ex.source = crate::network::PAGE_FILE.into();
        }
        // (Pictures, scripts and styles only matter when they are missing; browsers ask for an icon by themselves.)
        if call || failed && !a.ex.path().starts_with("/favicon") {
            self.done.push((key.0, key.1, body && (call && a.kind != "Document" || failed), a.ex));
        }
    }
}

/// Make a tab or frame that has just been opened look and report like the others.
fn set_up(cdp: &Cdp, session: &str, look: Option<&Look>, page: bool) {
    cdp.send(session, "Runtime.enable", json!({}));
    cdp.send(session, "Network.enable", json!({"maxPostDataSize": crate::network::MAX_BODY}));
    cdp.send(session, "Page.enable", json!({}));
    cdp.send(session, "DOM.enable", json!({}));
    cdp.send(session, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}));
    cdp.send(session, "Page.setInterceptFileChooserDialog", json!({"enabled": true}));
    if page {
        cdp.send(session, "Performance.enable", json!({}));
        cdp.send(session, "Page.setBypassCSP", json!({"enabled": false}));
    }
    if let Some(l) = look {
        dress(cdp, session, l, page);
    }
}

fn dress(cdp: &Cdp, session: &str, l: &Look, page: bool) {
    if page {
        let css = |v: i32| (f64::from(v) / l.zoom).round() as i64;
        cdp.send(
            session,
            "Emulation.setDeviceMetricsOverride",
            json!({"width": css(l.size.0), "height": css(l.size.1), "deviceScaleFactor": l.pixels * l.zoom, "mobile": l.phone}),
        );
    }
    cdp.send(session, "Emulation.setTouchEmulationEnabled", json!({"enabled": l.phone, "maxTouchPoints": if l.phone { 5 } else { 1 }}));
    let scheme = if l.dark { "dark" } else { "light" };
    cdp.send(session, "Emulation.setEmulatedMedia", json!({"features": [{"name": "prefers-color-scheme", "value": scheme}]}));
    if l.phone && !l.agent.is_empty() {
        let version = l.agent.split("Chrome/").nth(1).and_then(|v| v.split('.').next()).unwrap_or("140");
        let agent = format!(
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{version}.0.0.0 Mobile Safari/537.36"
        );
        let brand = json!([{"brand": "Chromium", "version": version}]);
        let about =
            json!({"brands": brand, "platform": "Android", "platformVersion": "10", "architecture": "", "model": "K", "mobile": true});
        cdp.send(session, "Emulation.setUserAgentOverride", json!({"userAgent": agent, "userAgentMetadata": about}));
    }
    if let Some((lat, lon)) = l.place {
        cdp.send(session, "Emulation.setGeolocationOverride", json!({"latitude": lat, "longitude": lon, "accuracy": 10}));
    }
    let speed = if l.kbps == 0 { -1.0 } else { l.kbps as f64 * 125.0 };
    cdp.send(
        session,
        "Network.emulateNetworkConditions",
        json!({"offline": l.offline, "latency": l.latency_ms, "downloadThroughput": speed, "uploadThroughput": speed}),
    );
    if l.fail.is_empty() {
        cdp.send(session, "Fetch.disable", json!({}));
    } else {
        cdp.send(session, "Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]}));
    }
}

/// What the browser reports by itself. Runs on the connection's thread: nothing here may wait for an answer.
fn on_event(cdp: &Arc<Cdp>, state: &Mutex<State>, session: &str, method: &str, p: &Value) {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let key = || (session.to_string(), s(&p["requestId"]));
    let at = || p["timestamp"].as_f64().unwrap_or(0.0);
    let mut st = lock(state);
    match method {
        "Target.attachedToTarget" => {
            let (id, info) = (s(&p["sessionId"]), &p["targetInfo"]);
            let target = s(&info["targetId"]);
            match info["type"].as_str() {
                Some("page") => {
                    set_up(cdp, &id, st.look.as_ref(), true);
                    st.tabs.push(Tab { session: id.clone(), target, crashed: false });
                }
                Some("iframe") => {
                    set_up(cdp, &id, st.look.as_ref(), false);
                    st.frames.push(Frame { session: id.clone(), target, parent: session.to_string() });
                }
                _ => {}
            }
            cdp.send(&id, "Runtime.runIfWaitingForDebugger", json!({}));
        }
        "Target.detachedFromTarget" => {
            let id = s(&p["sessionId"]);
            st.tabs.retain(|t| t.session != id);
            st.frames.retain(|f| f.session != id);
            st.contexts.retain(|c| c.0 != id);
            if st.dialog.as_ref().is_some_and(|d| d.session == id) {
                st.dialog = None;
            }
        }
        "Inspector.targetCrashed" => {
            if let Some(t) = st.tabs.iter_mut().find(|t| t.session == session) {
                t.crashed = true;
                st.errors.push(CrashReport {
                    kind: "crash".into(),
                    summary: "The page crashed (the browser ended its process: out of memory, or a fault in the browser)".into(),
                    details: String::new(),
                    at_ms: None,
                });
            }
        }
        "Page.frameNavigated" => {
            let origin = s(&p["frame"]["securityOrigin"]);
            if origin.contains("://") && origin != "://" {
                st.origins.insert(origin);
            }
        }
        "Page.javascriptDialogOpening" => {
            let kind = s(&p["type"]);
            if kind == "beforeunload" {
                cdp.send(session, "Page.handleJavaScriptDialog", json!({"accept": true}));
                return;
            }
            st.dialog = Some(Dialog { session: session.into(), kind, text: s(&p["message"]), typed: s(&p["defaultPrompt"]) });
        }
        "Page.javascriptDialogClosed" => st.dialog = None,
        "Page.fileChooserOpened" => {
            let one = p["mode"] == "selectSingle";
            let files: Vec<String> = st.media.iter().rev().take(if one { 1 } else { usize::MAX }).cloned().collect();
            if !files.is_empty() {
                cdp.send(session, "DOM.setFileInputFiles", json!({"files": files, "backendNodeId": p["backendNodeId"]}));
            }
        }
        "Runtime.executionContextCreated" => {
            let c = &p["context"];
            if let (Some(id), true) = (c["id"].as_i64(), c["auxData"]["isDefault"] == true) {
                st.contexts.push((session.into(), id, s(&c["auxData"]["frameId"])));
            }
        }
        "Runtime.executionContextDestroyed" => {
            let id = p["executionContextId"].as_i64();
            st.contexts.retain(|c| c.0 != session || Some(c.1) != id);
        }
        "Runtime.executionContextsCleared" => st.contexts.retain(|c| c.0 != session),
        "Runtime.exceptionThrown" => {
            if let Some(e) = script_error(&p["exceptionDetails"], p["timestamp"].as_f64()) {
                st.errors.push(e);
            }
        }
        "Runtime.consoleAPICalled" => {
            let one = |a: &Value| a["value"].as_str().map_or_else(|| s(&a["description"]), str::to_string);
            let plain = |a: &Value| if a["value"].is_string() || a["value"].is_null() { one(a) } else { a["value"].to_string() };
            let line = p["args"].as_array().map(|a| a.iter().map(plain).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            let now = util::now_ms();
            st.logs.push((now, line));
            // (A page that logs without end does not fill the memory.)
            if st.logs.len() > 20_000 {
                st.logs.drain(..10_000);
            }
        }
        "Network.requestWillBeSent" => {
            if p["redirectResponse"].is_object() {
                st.answered(&key(), &p["redirectResponse"]);
                st.finished(key(), at(), false);
            }
            let r = &p["request"];
            let url = s(&r["url"]);
            if !url.starts_with("http") {
                return;
            }
            let ex = Exchange {
                started_ms: p["wallTime"].as_f64().map_or_else(util::now_ms, |t| (t * 1000.0) as u64),
                method: s(&r["method"]),
                url: url + r["urlFragment"].as_str().unwrap_or_default(),
                req_headers: State::headers(&r["headers"]),
                req_body: s(&r["postData"]),
                source: "browser".into(),
                page: s(&p["documentURL"]),
                ..Default::default()
            };
            st.asked.insert(key(), Asked { ex, kind: s(&p["type"]), since: at(), asked: Instant::now() });
        }
        "Network.responseReceived" => {
            st.answered(&key(), &p["response"]);
            // An answer that never ends (server-sent events).
            if p["response"]["mimeType"] == "text/event-stream" {
                st.finished(key(), at(), false);
            }
        }
        "Network.loadingFinished" => st.finished(key(), at(), true),
        "Network.loadingFailed" => {
            // (Given up by the page itself, which went somewhere else.)
            if p["canceled"] == true {
                st.given_up(&key());
                return;
            }
            let offline = st.look.as_ref().is_some_and(|l| l.offline);
            if let Some(a) = st.asked.get_mut(&key()) {
                let cors = p["corsErrorStatus"]["corsError"].as_str();
                a.ex.error = Some(match cors {
                    Some(c) => format!("the browser blocked the answer: the server does not allow this page to read it (CORS: {c})"),
                    None => s(&p["errorText"]),
                });
                a.ex.injected |= offline;
                if cors.is_some() {
                    a.ex.status = 0;
                }
            }
            st.finished(key(), at(), false);
        }
        "Fetch.requestPaused" => {
            let url = s(&p["request"]["url"]);
            let id = &p["requestId"];
            match st.look.as_ref().and_then(|l| crate::network::Answer::to(&l.fail, &url)).cloned() {
                Some(own) => {
                    if let Some(a) = p["networkId"].as_str().and_then(|n| st.asked.get_mut(&(session.to_string(), n.to_string()))) {
                        a.ex.injected = true;
                    }
                    let body = base64::engine::general_purpose::STANDARD.encode(own.body());
                    let mut headers = vec![json!({"name": "content-type", "value": own.content_type()})];
                    for what in ["origin", "headers", "methods"] {
                        headers.push(json!({"name": format!("access-control-allow-{what}"), "value": "*"}));
                    }
                    let answer = json!({"requestId": id, "responseCode": own.status, "responseHeaders": headers, "body": body});
                    cdp.send(session, "Fetch.fulfillRequest", answer);
                }
                None => cdp.send(session, "Fetch.continueRequest", json!({"requestId": id})),
            }
        }
        "Input.dragIntercepted" => st.drag = Some(p["data"].clone()),
        _ => {}
    }
}

/// An error that no code on the page caught.
fn script_error(d: &Value, at: Option<f64>) -> Option<CrashReport> {
    let said = d["exception"]["description"].as_str().or(d["exception"]["value"].as_str()).unwrap_or_default();
    let what = said.lines().next().unwrap_or_default().trim();
    let what = if what.is_empty() { d["text"].as_str().unwrap_or("Uncaught error") } else { what };
    // Harmless, and browsers report it all the same. ("Script error.": one of another site, without any detail.)
    if what.contains("ResizeObserver loop") || what == "Script error." {
        return None;
    }
    let rejected = d["text"].as_str().is_some_and(|t| t.contains("in promise"));
    let mut lines = vec![said.lines().next().unwrap_or(what).to_string()];
    for f in d["stackTrace"]["callFrames"].as_array().into_iter().flatten().take(20) {
        let url = f["url"].as_str().unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
        let name = f["functionName"].as_str().filter(|n| !n.is_empty()).unwrap_or("(anonymous)");
        let (line, col) = (f["lineNumber"].as_u64().unwrap_or(0) + 1, f["columnNumber"].as_u64().unwrap_or(0) + 1);
        lines.push(format!("    at {name} ({url}:{line}:{col})"));
    }
    if lines.len() == 1 {
        if let Some(u) = d["url"].as_str() {
            lines.push(format!("    at {u}:{}", d["lineNumber"].as_u64().unwrap_or(0) + 1));
        }
    }
    Some(CrashReport {
        kind: "script".into(),
        summary: format!("{}{what}", if rejected { "(in a promise) " } else { "" }),
        details: lines.join("\n"),
        at_ms: at.map(|t| t as u64),
    })
}

/// A page or frame whose elements were read: where its scripts run, and where it is in the window.
#[derive(Clone, Debug)]
struct Place {
    session: String,
    context: Option<i64>,
    at: (i32, i32),
    /// The size of a frame.
    size: Option<(i32, i32)>,
}

pub struct Web {
    info: DeviceInfo,
    cfg: WebApp,
    net: NetworkConfig,
    root: PathBuf,
    exe: PathBuf,
    /// The address of the app.
    start: String,
    browser: Option<Browser>,
    state: Arc<Mutex<State>>,
    server: Option<Group>,
    /// The elements last read, with the page each is in and its number there.
    seen: Vec<(Element, usize, usize)>,
    places: Vec<Place>,
    /// On a phone: the window in the page's own pixels, and how much the page is shrunk to fit in.
    fits: Option<((i32, i32), f64)>,
    open: bool,
    /// Added to the address of the next launch.
    args: String,
    shot: Option<Vec<u8>>,
    /// The last click: when, where, and the how manieth it was there in a row (a page is told of a double click by that).
    clicked: Option<(Instant, (i32, i32), u8)>,
}

impl Web {
    pub fn new(info: DeviceInfo, cfg: &Config) -> Result<Web> {
        let id = info.id.split('#').next().unwrap_or_default();
        let phone = id.ends_with(PHONE_SUFFIX);
        let id = id.trim_end_matches(PHONE_SUFFIX);
        let exe = browsers().into_iter().find(|(b, ..)| *b == id).map(|(.., p)| p).context("that browser is not installed")?;
        let app = cfg.app.web.clone().unwrap_or_default();
        let size = match app.viewport.as_deref().filter(|_| !phone) {
            Some(v) => {
                let (w, h) = v.split_once(['x', 'X']).with_context(|| format!("app.web.viewport is WIDTHxHEIGHT, not `{v}`"))?;
                (w.trim().parse().context("app.web.viewport")?, h.trim().parse().context("app.web.viewport")?)
            }
            None if phone => (PHONE.0, PHONE.1),
            None => (1280, 800),
        };
        let look = Look {
            size,
            pixels: if phone { PHONE.2 } else { 1.0 },
            phone,
            zoom: 1.0,
            dark: false,
            place: None,
            offline: false,
            latency_ms: 0,
            kbps: 0,
            fail: vec![],
            agent: String::new(),
        };
        let mut web = Web {
            net: cfg.network.clone(),
            info,
            start: address(&app.url, &cfg.root),
            cfg: app,
            root: cfg.root.clone(),
            exe,
            browser: None,
            state: Arc::new(Mutex::new(State { look: Some(look), ..Default::default() })),
            server: None,
            seen: vec![],
            places: vec![],
            fits: None,
            open: false,
            args: String::new(),
            shot: None,
            clicked: None,
        };
        web.browse()?;
        Ok(web)
    }

    /// The running browser, started when there is none.
    fn browse(&mut self) -> Result<Arc<Cdp>> {
        if let Some(b) = self.browser.as_ref().filter(|b| !b.cdp.closed()) {
            return Ok(b.cdp.clone());
        }
        self.browser = None;
        self.run_browser(None)
    }

    fn run_browser(&mut self, with: Option<&Path>) -> Result<Arc<Cdp>> {
        // (On a busy computer a browser now and then ends as it starts, without a word. The next one starts.)
        self.run_browser_once(with).or_else(|_| self.run_browser_once(with))
    }

    fn run_browser_once(&mut self, with: Option<&Path>) -> Result<Arc<Cdp>> {
        // A new folder only this user can open: a profile someone else set up first could bring its own settings.
        let profile = crate::util::private_dir("graphene-web")?;
        std::fs::create_dir_all(profile.join("Default"))?;
        std::fs::write(profile.join("Default/Preferences"), preferences().to_string())?;
        for (name, from) in with.into_iter().flat_map(|w| STORES.iter().map(move |s| (s, w.join(s)))).filter(|(_, p)| p.is_dir()) {
            super::copy_tree(&from, &profile.join("Default").join(name))?;
        }
        let look = lock(&self.state).look.clone().expect("set when it was made");
        let headless = self.cfg.headless && std::env::var_os("GRAPHENE_HEADED").is_none();
        let mut cmd = Command::new(&self.exe);
        cmd.arg(format!("--user-data-dir={}", profile.display())).arg(format!("--window-size={},{}", look.size.0, look.size.1));
        cmd.args(ARGS);
        let mut off = "Translate,OptimizationHints,MediaRouter,HttpsUpgrades,HttpsFirstBalancedModeAutoEnable".to_string();
        if look.phone {
            // (In a window made to look like a phone's, Chrome misplaces pages of other sites that it runs apart.)
            off.push_str(",IsolateOrigins,site-per-process");
            cmd.arg("--disable-site-isolation-trials");
        }
        cmd.arg(format!("--disable-features={off}"));
        if headless {
            cmd.args(["--headless=new", "--hide-scrollbars", "--mute-audio"]);
        }
        // (Chrome's sandbox refuses to run as root, which is who runs tests in most containers.)
        #[cfg(target_os = "linux")]
        if util::run_str("id", &["-u"]).is_ok_and(|u| u.trim() == "0") {
            cmd.args(["--no-sandbox", "--disable-dev-shm-usage"]);
        }
        let local = parts(&self.start).is_some_and(|(_, host, _)| is_local(&host));
        if self.cfg.ignore_https_errors.unwrap_or(local) {
            cmd.arg("--ignore-certificate-errors");
        }
        cmd.args(&self.cfg.args).arg("about:blank");
        let log = profile.join("graphene-browser.log");
        cmd.stdout(Stdio::null()).stderr(std::fs::File::create(&log).map_or_else(|_| Stdio::null(), Stdio::from));
        let mut group =
            Group::spawn(&mut cmd, Some(&profile)).with_context(|| format!("starting {} ({})", self.info.name, self.exe.display()))?;
        // It writes down the port it listens on.
        let (port_file, until) = (profile.join("DevToolsActivePort"), Instant::now() + Duration::from_secs(30));
        let (port, path) = loop {
            let text = std::fs::read_to_string(&port_file).unwrap_or_default();
            if let Some((port, path)) = text.split_once('\n').and_then(|(p, path)| Some((p.trim().parse::<u16>().ok()?, path.trim()))) {
                if !path.is_empty() {
                    break (port, path.to_string());
                }
            }
            if group.ended() || Instant::now() > until {
                let said = std::fs::read_to_string(&log).unwrap_or_default();
                let why = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no reason given");
                let hint = if said.contains("sandbox") { ". In a container, add `args: [\"--no-sandbox\"]` to app.web" } else { "" };
                bail!("{} did not start: {}{hint}", self.info.name, util::short(why, 300));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        {
            let mut st = lock(&self.state);
            *st = State {
                look: st.look.take(),
                media: std::mem::take(&mut st.media),
                done: std::mem::take(&mut st.done),
                ..Default::default()
            };
        }
        let state = self.state.clone();
        let cdp = Cdp::connect(port, &path, Box::new(move |c, session, method, p| on_event(c, &state, session, method, p)))?;
        let downloads = profile.join("Downloads");
        self.browser = Some(Browser { cdp: cdp.clone(), group, profile });
        self.open = false;
        let v = cdp.call("", "Browser.getVersion", json!({}), ANSWER)?;
        let product = v["product"].as_str().unwrap_or_default();
        let number = product.rsplit('/').next().unwrap_or_default().split('.').next().unwrap_or_default();
        self.info.os_version = format!("{number}{}", if look.phone { ", phone size" } else { "" });
        if let Some(l) = &mut lock(&self.state).look {
            l.agent = v["userAgent"].as_str().unwrap_or_default().to_string();
        }
        cdp.send("", "Browser.setDownloadBehavior", json!({"behavior": "allow", "downloadPath": downloads}));
        cdp.call("", "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}), ANSWER)?;
        Ok(cdp)
    }

    fn serve(&mut self, url: &str) -> Result<()> {
        if let Some(server) = start_server(&self.cfg, &self.root, url)? {
            self.server = Some(server);
        }
        Ok(())
    }

    /// The tab that a person would be looking at: the newest.
    fn tab(&self) -> Result<Tab> {
        lock(&self.state).tabs.last().cloned().context("the browser has no page open")
    }

    fn cdp(&self) -> Result<Arc<Cdp>> {
        Ok(self.browser.as_ref().context("the browser is not running")?.cdp.clone())
    }

    /// Call something that the page answers; `None` when a dialog keeps it from doing so.
    fn ask(&self, session: &str, method: &str, params: Value, wait: Duration) -> Result<Option<Value>> {
        let state = &self.state;
        self.cdp()?.call_unless(session, method, params, wait, &|| lock(state).dialog.is_some())
    }

    fn eval(&self, place: &Place, code: &str) -> Result<Value> {
        let mut p = json!({"expression": code, "returnByValue": true, "userGesture": true});
        if let Some(c) = place.context {
            p["contextId"] = json!(c);
        }
        let r = self.ask(&place.session, "Runtime.evaluate", p, ANSWER)?.context("a dialog is open")?;
        if let Some(e) = r["exceptionDetails"].as_object() {
            bail!("{}", e["exception"]["description"].as_str().or(e["text"].as_str()).unwrap_or("the page failed to answer"));
        }
        Ok(r["result"]["value"].clone())
    }

    fn page(&self) -> Result<Place> {
        Ok(Place { session: self.tab()?.session, context: None, at: (0, 0), size: None })
    }

    /// The frames of other sites in this tab, outer ones first.
    fn foreign_frames(&self, tab: &Tab) -> Vec<Place> {
        let (frames, contexts) = {
            let st = lock(&self.state);
            (st.frames.clone(), st.contexts.clone())
        };
        let mut out: Vec<Place> = vec![Place { session: tab.session.clone(), context: None, at: (0, 0), size: None }];
        let mut i = 0;
        while i < out.len() && out.len() <= MAX_FRAMES {
            let here = out[i].clone();
            i += 1;
            if here.context.is_some() {
                continue;
            }
            // In this process: frames of the same site, at another address of it. In others: frames of other sites.
            let top = if here.session == tab.session { Some(&tab.target) } else { None };
            let own = frames.iter().find(|f| f.session == here.session).map(|f| &f.target);
            let near = contexts.iter().filter(|c| c.0 == here.session && Some(&c.2) != top && Some(&c.2) != own);
            let near = near.map(|c| (c.2.clone(), c.0.clone(), Some(c.1)));
            let far = frames.iter().filter(|f| f.parent == here.session).map(|f| (f.target.clone(), f.session.clone(), None));
            for (frame, session, context) in near.chain(far).collect::<Vec<_>>() {
                let wait = Duration::from_secs(3);
                let Ok(Some(owner)) = self.ask(&here.session, "DOM.getFrameOwner", json!({"frameId": frame}), wait) else { continue };
                let node = json!({"backendNodeId": owner["backendNodeId"]});
                let Ok(Some(o)) = self.ask(&here.session, "DOM.resolveNode", node, wait) else { continue };
                let code = "function(){const r=this.getBoundingClientRect();return [r.left+this.clientLeft,r.top+this.clientTop,this.clientWidth,this.clientHeight]}";
                let call = json!({"objectId": o["object"]["objectId"], "functionDeclaration": code, "returnByValue": true});
                let Ok(Some(b)) = self.ask(&here.session, "Runtime.callFunctionOn", call, wait) else { continue };
                let q = |i: usize| b["result"]["value"][i].as_f64().unwrap_or(0.0).round() as i32;
                let size = (q(2), q(3));
                if size.0 < 20 || size.1 < 10 {
                    continue;
                }
                out.push(Place { session, context, at: (here.at.0 + q(0), here.at.1 + q(1)), size: Some(size) });
            }
        }
        out.remove(0);
        out
    }

    fn read(&mut self) -> Result<Vec<Element>> {
        let tab = self.tab()?;
        if tab.crashed {
            bail!("the page has crashed");
        }
        let page = self.page()?;
        let first = self.eval(&page, READ)?;
        let about = first.as_array().into_iter().flatten().find(|r| r[3] == "web.Page").and_then(|r| r[0].as_str()).unwrap_or_default();
        let about: Vec<f64> = about.split(' ').filter_map(|v| v.parse().ok()).collect();
        let mut corner = (0, 0);
        if let (true, &[w, h, scale, x, y]) = (self.phone(), about.as_slice()) {
            self.fits = Some(((w as i32, h as i32), if scale > 0.0 { scale } else { 1.0 }));
            corner = (x.round() as i32, y.round() as i32);
        }
        let mut places = vec![page];
        places.extend(self.foreign_frames(&tab).into_iter().map(|p| Place { at: (p.at.0 - corner.0, p.at.1 - corner.1), ..p }));
        let mut seen = vec![];
        let mut first = Some(first);
        for (i, place) in places.iter().enumerate() {
            // (A frame that the page around it can look into has been read with it.)
            let rows = match first.take() {
                Some(r) => r,
                None => match self.eval(place, &format!("window.frameElement ? [] : {READ}")) {
                    Ok(r) => r,
                    Err(_) => continue,
                },
            };
            for (n, row) in rows.as_array().into_iter().flatten().enumerate() {
                let mut e = element(row);
                if e.class == "web.Page" {
                    e.text.clear();
                }
                if let Some((fw, fh)) = place.size {
                    let (w, h) = self.screen_size()?;
                    // Scrolled out of the frame: out of the window too, on the same side.
                    let b = &mut e.bounds;
                    let dy = if b.y1 >= fh {
                        h
                    } else if b.y2 <= 0 {
                        -h
                    } else {
                        0
                    };
                    let dx = if b.x1 >= fw {
                        w
                    } else if b.x2 <= 0 {
                        -w
                    } else {
                        0
                    };
                    let (dx, dy) = (dx + place.at.0, dy + place.at.1);
                    *b = Rect { x1: b.x1 + dx, y1: b.y1 + dy, x2: b.x2 + dx, y2: b.y2 + dy };
                }
                seen.push((e, i, n));
            }
        }
        self.places = places;
        self.seen = seen;
        Ok(self.seen.iter().map(|(e, ..)| e.clone()).collect())
    }

    /// The page or frame at a point, and the point in it.
    fn at(&self, x: i32, y: i32) -> Option<(&Place, i32, i32)> {
        let on = |p: &&Place| p.size.is_none_or(|(w, h)| (0..w).contains(&(x - p.at.0)) && (0..h).contains(&(y - p.at.1)));
        self.places.iter().rev().find(on).map(|p| (p, x - p.at.0, y - p.at.1))
    }

    /// Ask the page's helper (see web.js) something about a point.
    fn helper(&self, name: &str, x: i32, y: i32) -> bool {
        let Some((p, x, y)) = self.at(x, y) else { return false };
        self.eval(p, &format!("!!(window.__graphene && window.__graphene.{name}({x}, {y}))")).is_ok_and(|v| v == true)
    }

    /// Ask the helper of the page or frame that has the focus.
    fn with_focus(&self, call: &str) -> Result<Value> {
        for (i, p) in self.places.iter().enumerate() {
            if i > 0 && !self.eval(p, "!window.frameElement && document.hasFocus()").is_ok_and(|v| v == true) {
                continue;
            }
            let v = self.eval(p, &format!("window.__graphene ? window.__graphene.{call} : ''"))?;
            if v != "frame" {
                return Ok(v);
            }
        }
        Ok(Value::Null)
    }

    fn mouse(&self, session: &str, kind: &str, (x, y): (i32, i32), down: bool) -> Result<()> {
        let button = if kind == "mouseMoved" && !down { "none" } else { "left" };
        let p = json!({"type": kind, "x": x, "y": y, "button": button, "buttons": u8::from(down), "clickCount": if kind == "mouseMoved" { 0 } else { self.clicked.map_or(1, |(.., n)| n) }});
        self.ask(session, "Input.dispatchMouseEvent", p, ANSWER).map(|_| ())
    }

    fn finger(&self, session: &str, kind: &str, at: Option<(i32, i32)>) -> Result<()> {
        let points: Vec<Value> = at.into_iter().map(|(x, y)| json!({"x": x, "y": y})).collect();
        self.ask(session, "Input.dispatchTouchEvent", json!({"type": kind, "touchPoints": points}), ANSWER).map(|_| ())
    }

    /// A tap at a point while a dialog is open. `false` when there is none.
    fn answer_dialog(&mut self, at: Option<(i32, i32)>, accept: bool) -> Result<bool> {
        let size = self.screen_size()?;
        let (session, reply) = {
            let st = lock(&self.state);
            let Some(d) = &st.dialog else { return Ok(false) };
            let mut accept = accept;
            if let Some((x, y)) = at {
                let inside = |e: &Element| (e.bounds.x1..e.bounds.x2).contains(&x) && (e.bounds.y1..e.bounds.y2).contains(&y);
                match d.elements(size).into_iter().find(|e| e.clickable && inside(e)) {
                    Some(e) => accept = e.text == "OK",
                    None => return Ok(true),
                }
            }
            (d.session.clone(), json!({"accept": accept, "promptText": d.typed}))
        };
        self.cdp()?.call(&session, "Page.handleJavaScriptDialog", reply, ANSWER)?;
        lock(&self.state).dialog = None;
        Ok(true)
    }

    fn shrunk(&self) -> f64 {
        self.fits.map_or(1.0, |(_, s)| s)
    }

    fn phone(&self) -> bool {
        self.look().phone
    }

    fn key(&self, key: &str, code: &str, number: u32, text: &str) -> Result<()> {
        let session = self.tab()?.session;
        let kind = if text.is_empty() { "rawKeyDown" } else { "keyDown" };
        let mut p = json!({"type": kind, "key": key, "code": code, "windowsVirtualKeyCode": number});
        if !text.is_empty() {
            p["text"] = json!(text);
        }
        self.ask(&session, "Input.dispatchKeyEvent", p.clone(), ANSWER)?;
        p["type"] = json!("keyUp");
        self.ask(&session, "Input.dispatchKeyEvent", p, ANSWER).map(|_| ())
    }

    /// Open an address in the tab and wait until there is something of it.
    fn go(&mut self, url: &str) -> Result<()> {
        let session = self.tab()?.session;
        let r = self.ask(&session, "Page.navigate", json!({"url": url}), Duration::from_secs(60))?.unwrap_or_default();
        // (Aborted: a download, or the page went on to another one by itself.)
        if let Some(e) = r["errorText"].as_str().filter(|e| !e.is_empty() && !e.contains("ERR_ABORTED") && !e.contains("OFFLINE")) {
            let offline = lock(&self.state).look.as_ref().is_some_and(|l| l.offline);
            if !offline {
                bail!("{url} could not be opened: {}", explain(e));
            }
        }
        self.wait_loaded();
        Ok(())
    }

    fn wait_loaded(&self) {
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until && lock(&self.state).dialog.is_none() {
            let ready = self.page().and_then(|p| self.eval(&p, "document.readyState !== 'loading' && !!document.body"));
            if ready.is_ok_and(|v| v == true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// A fresh tab in place of all others.
    fn new_tab(&mut self) -> Result<()> {
        let cdp = self.browse()?;
        let old: Vec<String> = lock(&self.state).tabs.iter().map(|t| t.target.clone()).collect();
        let t = cdp.call("", "Target.createTarget", json!({"url": "about:blank"}), ANSWER)?;
        let id = t["targetId"].as_str().unwrap_or_default().to_string();
        let until = Instant::now() + ANSWER;
        while !lock(&self.state).tabs.iter().any(|t| t.target == id) {
            if Instant::now() > until {
                bail!("the browser did not open a tab");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        for t in old {
            let _ = cdp.call("", "Target.closeTarget", json!({"targetId": t}), ANSWER);
        }
        let until = Instant::now() + Duration::from_secs(2);
        while lock(&self.state).tabs.len() > 1 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.seen.clear();
        self.fits = None;
        self.places = vec![self.page()?];
        Ok(())
    }

    fn change_look(&mut self, f: impl FnOnce(&mut Look)) -> Result<()> {
        let cdp = self.browse()?;
        self.fits = None;
        let mut st = lock(&self.state);
        let look = {
            let l = st.look.as_mut().context("no window")?;
            f(l);
            l.clone()
        };
        let sessions = st.tabs.iter().map(|t| (t.session.clone(), true));
        let sessions: Vec<_> = sessions.chain(st.frames.iter().map(|f| (f.session.clone(), false))).collect();
        drop(st);
        for (s, page) in &sessions {
            dress(&cdp, s, &look, *page);
        }
        // (Answered once the changes before it are made.)
        if let Some((s, _)) = sessions.iter().rfind(|(_, page)| *page) {
            let drawn = "new Promise((r) => { setTimeout(r, 300); requestAnimationFrame(() => requestAnimationFrame(r)); })";
            let _ = self.ask(s, "Runtime.evaluate", json!({"expression": drawn, "awaitPromise": true}), ANSWER);
            if look.phone {
                // (Turned around, a page is fitted to the window anew.)
                let wide = json!({"expression": "document.documentElement.clientWidth"});
                let wide = self.ask(s, "Runtime.evaluate", wide, ANSWER)?.and_then(|r| r["result"]["value"].as_f64()).unwrap_or(1.0);
                let fit = (f64::from(look.size.0) / look.zoom / wide.max(1.0)).min(1.0);
                let _ = self.ask(s, "Emulation.setPageScaleFactor", json!({"pageScaleFactor": fit}), ANSWER);
            }
        }
        Ok(())
    }

    fn look(&self) -> Look {
        lock(&self.state).look.clone().expect("set when it was made")
    }
}

/// Kept for signing in once: what sites store, besides cookies.
const STORES: [&str; 4] = ["Local Storage", "IndexedDB", "File System", "WebStorage"];

/// Settings of the empty profile. After a login with a password that is on a list of leaked ones, as those of test accounts
/// often are, the browser opens a window of its own ("Change your password") over the page: no tap reaches the page then,
/// and nothing on it says why.
fn preferences() -> Value {
    json!({
        "credentials_enable_service": false,
        "profile": { "password_manager_enabled": false, "password_manager_leak_detection": false },
    })
}

const ARGS: [&str; 18] = [
    "--remote-debugging-port=0",
    "--no-first-run",
    "--no-default-browser-check",
    "--no-service-autorun",
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-breakpad",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-extensions",
    "--disable-popup-blocking",
    "--disable-search-engine-choice-screen",
    "--disable-smooth-scrolling",
    "--disable-sync",
    // (No password of the user's keychain is needed, or asked for.)
    "--password-store=basic",
    "--use-mock-keychain",
];

/// The browser's word for what went wrong, in plain words.
fn explain(error: &str) -> String {
    let why = [
        ("CONNECTION_REFUSED", "nothing answers there. Is your web app running?"),
        ("NAME_NOT_RESOLVED", "there is no such host. Check the address, and that you are online."),
        ("INTERNET_DISCONNECTED", "this computer is offline."),
        ("CERT", "its certificate is not trusted. For a test server, set `ignore_https_errors: true` under app.web."),
        ("FILE_NOT_FOUND", "there is no such file."),
        ("TIMED_OUT", "it did not answer in time."),
    ];
    why.iter().find(|(k, _)| error.contains(k)).map_or_else(|| error.to_string(), |(_, w)| format!("{w} ({error})"))
}

fn element(row: &Value) -> Element {
    let s = |i: usize| row[i].as_str().unwrap_or_default().to_string();
    let n = |i: usize| row[i].as_i64().unwrap_or(0) as i32;
    let flag = |bit: i32| n(8) & bit != 0;
    Element {
        text: s(0),
        id: s(1),
        desc: s(2),
        class: s(3),
        bounds: Rect { x1: n(4), y1: n(5), x2: n(6), y2: n(7) },
        clickable: flag(1),
        enabled: !flag(2),
        editable: flag(4),
        scrollable: flag(8),
        focused: flag(16),
        selected: flag(32),
        password: flag(64),
        in_scroll: flag(128),
        depth: n(9).max(0) as usize,
        checked: row[10].as_bool(),
        joins: n(11).max(0) as usize,
    }
}

impl Device for Web {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn screen_size(&mut self) -> Result<(i32, i32)> {
        if let Some((size, _)) = self.fits {
            return Ok(size);
        }
        let l = self.look();
        let css = |v: i32| (f64::from(v) / l.zoom).round() as i32;
        Ok((css(l.size.0), css(l.size.1)))
    }

    fn density(&mut self) -> f32 {
        1.0
    }

    fn screenshot_scale(&mut self) -> f32 {
        let l = self.look();
        (l.pixels * l.zoom * self.shrunk()) as f32
    }

    fn hierarchy(&mut self) -> Result<Vec<Element>> {
        if !self.open {
            // Asked for before any test opened it (`graphene inspect`).
            if self.start.is_empty() {
                bail!("no web app is open: set app.web.url in graphene.yaml, or pass --app with its address");
            }
            let start = self.start.clone();
            self.launch(&start, false)?;
            // (A page built by scripts has nothing on it at first.)
            let until = Instant::now() + Duration::from_secs(5);
            let mut last = vec![];
            while Instant::now() < until {
                std::thread::sleep(Duration::from_millis(300));
                let now: Vec<_> = self.read()?.into_iter().map(|e| (e.text, e.bounds)).collect();
                if !now.is_empty() && now == last {
                    break;
                }
                last = now;
            }
        }
        let mut tries = 0;
        loop {
            let size = self.screen_size()?;
            if let Some(d) = &lock(&self.state).dialog {
                return Ok(d.elements(size));
            }
            match self.read() {
                // The page is being replaced by the next one, or a dialog has just opened.
                Err(_) if tries < 8 && !self.tab().is_ok_and(|t| t.crashed) && !self.cdp()?.closed() => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(40));
                }
                r => return r,
            }
        }
    }

    fn unanswered(&mut self, since: Instant) -> Vec<String> {
        let st = lock(&self.state);
        let here = |session: &str| self.places.iter().any(|p| p.session == session);
        let asks = |a: &Asked| matches!(a.kind.as_str(), "Document" | "XHR" | "Fetch") && a.asked >= since;
        let calls = st.asked.iter().filter(|((session, _), a)| here(session) && asks(a));
        calls
            .map(|(_, a)| &a.ex)
            .filter(|ex| network::is_relevant(ex, &self.net) && !network::is_report_elsewhere(ex, &self.net))
            .map(|ex| format!("{} {}{}", ex.method, ex.host(), ex.path().split('?').next().unwrap_or("/")))
            .collect()
    }

    fn at_rest(&mut self) -> bool {
        let Ok(tab) = self.tab() else { return false };
        {
            let st = lock(&self.state);
            // (The browser draws a dialog itself, at once.)
            if st.dialog.is_some() {
                return true;
            }
            let here = |session: &str| self.places.iter().any(|p| p.session == session);
            if tab.crashed
                || !here(&tab.session)
                || st.ended.is_some_and(|t| t.elapsed() < Duration::from_millis(100))
                || st.asked.iter().any(|((session, _), a)| here(session) && a.awaited())
            {
                return false;
            }
        }
        // (A frame that the page around it can look into is watched with it.)
        let ask = "!!(window.frameElement || window.__graphene && window.__graphene.atRest && window.__graphene.atRest())";
        self.places.iter().all(|p| self.eval(p, ask).is_ok_and(|v| v == true))
    }

    fn screenshot(&mut self) -> Result<Vec<u8>> {
        let session = self.tab()?.session;
        let p = json!({"format": "png", "optimizeForSpeed": true, "captureBeyondViewport": false});
        // (A page that a dialog blocks is not drawn anew: what it looked like last.)
        if let Some(r) = self.ask(&session, "Page.captureScreenshot", p, ANSWER)? {
            let png = base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap_or_default())?;
            self.shot = Some(png);
        }
        if self.shot.is_none() {
            let (w, h) = self.look().size;
            let mut png = std::io::Cursor::new(vec![]);
            image::RgbImage::from_pixel(w as u32, h as u32, image::Rgb([255; 3])).write_to(&mut png, image::ImageFormat::Png)?;
            return Ok(png.into_inner());
        }
        self.shot.clone().context("no picture")
    }

    fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        if self.answer_dialog(Some((x, y)), true)? || self.helper("tapped", x, y) {
            return Ok(());
        }
        let session = self.tab()?.session;
        if self.phone() {
            self.finger(&session, "touchStart", Some((x, y)))?;
            return self.finger(&session, "touchEnd", None);
        }
        let again = self.clicked.filter(|(at, place, _)| *place == (x, y) && at.elapsed() < DOUBLE_CLICK);
        self.clicked = Some((Instant::now(), (x, y), again.map_or(1, |(.., n)| n.saturating_add(1))));
        self.mouse(&session, "mouseMoved", (x, y), false)?;
        self.mouse(&session, "mousePressed", (x, y), true)?;
        self.mouse(&session, "mouseReleased", (x, y), false)
    }

    fn long_press(&mut self, x: i32, y: i32, ms: u64) -> Result<()> {
        let session = self.tab()?.session;
        if self.phone() {
            self.finger(&session, "touchStart", Some((x, y)))?;
            std::thread::sleep(Duration::from_millis(ms));
            return self.finger(&session, "touchEnd", None);
        }
        self.clicked = None;
        self.mouse(&session, "mouseMoved", (x, y), false)?;
        self.mouse(&session, "mousePressed", (x, y), true)?;
        std::thread::sleep(Duration::from_millis(ms));
        self.mouse(&session, "mouseReleased", (x, y), false)
    }

    fn styles(&mut self, at: &[super::Rect]) -> Result<Option<super::Styles>> {
        // For each element: what is at its middle, through shadow roots and frames of the same site, and of that the
        // element whose box is the one asked about (not a header drawn over it, nor an icon in it). Its text's colour
        // and font come from the element holding the text. A transparent background shows the one behind it; the
        // page's own is the body's, or the root's.
        let code = format!(
            r#"(() => {{
  const alpha = c => {{ const m = /rgba?\(([^)]*)\)/.exec(c || ''); if (!m) return c === 'transparent' ? 0 : 1;
    const p = m[1].split(/[\s,\/]+/).filter(Boolean); if (p.length < 4) return 1;
    return p[3].endsWith('%') ? parseFloat(p[3]) / 100 : parseFloat(p[3]); }};
  const clear = c => !c || alpha(c) < 0.05;
  const up = e => e.parentElement || (e.getRootNode && e.getRootNode().host) || null;
  const behind = e => {{ for (; e; e = up(e)) {{ const b = getComputedStyle(e).backgroundColor; if (!clear(b)) return b; }} return null; }};
  const root = getComputedStyle(document.documentElement).backgroundColor;
  const page = behind(document.body) || (clear(root) ? null : root);
  const pierce = (r, x, y) => {{ const out = [];
    for (const e of r.elementsFromPoint(x, y)) {{
      if (e.shadowRoot && e.shadowRoot !== r) for (const s of pierce(e.shadowRoot, x, y)) if (s !== e && !out.includes(s)) out.push(s);
      if (!out.includes(e)) out.push(e); }}
    return out; }};
  const stack = (x, y) => {{ let doc = document, ox = 0, oy = 0;
    for (let depth = 0; depth < 5; depth++) {{
      const list = pierce(doc, x - ox, y - oy).map(e => [e, ox, oy]);
      const f = list.length && list[0][0];
      let inner = null; try {{ inner = f && f.tagName === 'IFRAME' && f.contentDocument; }} catch (_) {{}}
      if (!inner) return list;
      const r = f.getBoundingClientRect(); ox += r.left + f.clientLeft; oy += r.top + f.clientTop; doc = inner; }}
    return []; }};
  const own = e => [...e.childNodes].some(n => n.nodeType === 3 && n.textContent.trim());
  return {{ page, at: {rects}.map(([x1, y1, x2, y2]) => {{
    const list = stack((x1 + x2) / 2, (y1 + y2) / 2);
    if (!list.length) return null;
    const box = ([e, ox, oy]) => {{ const r = e.getBoundingClientRect(); return [r.left + ox, r.top + oy, r.right + ox, r.bottom + oy]; }};
    const near = b => Math.abs(b[0] - x1) <= 3 && Math.abs(b[1] - y1) <= 3 && Math.abs(b[2] - x2) <= 3 && Math.abs(b[3] - y2) <= 3;
    const within = b => b[0] >= x1 - 3 && b[1] >= y1 - 3 && b[2] <= x2 + 3 && b[3] <= y2 + 3;
    const el = (list.find(p => near(box(p))) || list.find(p => within(box(p))) || list[0])[0];
    let ink = el;
    if (!own(el)) {{ const w = el.ownerDocument.createTreeWalker(el, 1); for (let n = w.nextNode(); n; n = w.nextNode()) if (own(n)) {{ ink = n; break; }} }}
    const s = getComputedStyle(el), t = getComputedStyle(ink);
    // (A control the browser draws itself, appearance auto, has a border and corners of its own, not its style's.)
    const drawn = (s.appearance || s.webkitAppearance || 'none') === 'none';
    // (Of a border on some sides only, a line under a field, the widest side's colour; of corners rounded unalike, the
    // roundest.)
    const side = ['Top', 'Right', 'Bottom', 'Left'].map(k => [parseFloat(s['border' + k + 'Width']) || 0, s['border' + k + 'Color']])
      .filter(([w, c]) => w > 0 && !clear(c)).sort((a, b) => b[0] - a[0])[0];
    const border = drawn && side ? side[1] : null;
    const round = Math.max(...['TopLeft', 'TopRight', 'BottomRight', 'BottomLeft'].map(k => parseFloat(s['border' + k + 'Radius']) || 0));
    return {{ color: t.color, background: behind(el) || page, size: parseFloat(t.fontSize), weight: parseInt(t.fontWeight, 10),
      family: t.fontFamily, align: t.textAlign, radius: drawn ? round : null, border }};
  }}) }};
}})()"#,
            rects = serde_json::to_string(&at.iter().map(|r| [r.x1, r.y1, r.x2, r.y2]).collect::<Vec<_>>())?
        );
        let v = self.eval(&self.page()?, &code)?;
        let at: Vec<Option<super::Style>> = serde_json::from_value(v["at"].clone()).unwrap_or_default();
        Ok(Some(super::Styles { page: v["page"].as_str().map(str::to_string), at }))
    }

    fn hover(&mut self, x: i32, y: i32) -> Result<()> {
        if self.phone() {
            bail!("a phone has no mouse to hover with: tap instead");
        }
        self.mouse(&self.tab()?.session, "mouseMoved", (x, y), false)
    }

    fn swipe(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()> {
        let session = self.tab()?.session;
        let grab = self.helper("draggable", from.0, from.1);
        if !self.phone() && !grab {
            return self.drag(from, to).map(|_| ());
        }
        let steps = (ms / 16).clamp(5, 40) as i32;
        let at = |i: i32| (from.0 + (to.0 - from.0) * i / steps, from.1 + (to.1 - from.1) * i / steps);
        // (Things to drag and drop are lifted by a long press, which a mouse press stands for.)
        if self.phone() && !self.helper("lifted", from.0, from.1) {
            self.finger(&session, "touchStart", Some(from))?;
            for i in 1..=steps {
                self.finger(&session, "touchMove", Some(at(i)))?;
                std::thread::sleep(Duration::from_millis(8));
            }
            return self.finger(&session, "touchEnd", None);
        }
        // With the mouse: a slider, or something that is dragged somewhere else and dropped there.
        let cdp = self.cdp()?;
        lock(&self.state).drag = None;
        cdp.send(&session, "Input.setInterceptDrags", json!({"enabled": true}));
        self.clicked = None;
        self.mouse(&session, "mouseMoved", from, false)?;
        self.mouse(&session, "mousePressed", from, true)?;
        for i in 1..=steps {
            let (x, y) = at(i);
            let data = lock(&self.state).drag.clone();
            match data {
                Some(d) => {
                    let kind = if i == steps { "dragOver" } else { "dragEnter" };
                    for kind in [kind, "dragOver"] {
                        let p = json!({"type": kind, "x": x, "y": y, "data": d});
                        self.ask(&session, "Input.dispatchDragEvent", p, ANSWER)?;
                    }
                }
                None => self.mouse(&session, "mouseMoved", (x, y), true)?,
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        let data = lock(&self.state).drag.take();
        if let Some(d) = data {
            let p = |kind: &str| json!({"type": kind, "x": to.0, "y": to.1, "data": d});
            self.ask(&session, "Input.dispatchDragEvent", p("dragEnter"), ANSWER)?;
            self.ask(&session, "Input.dispatchDragEvent", p("dragOver"), ANSWER)?;
            self.ask(&session, "Input.dispatchDragEvent", p("drop"), ANSWER)?;
        }
        self.mouse(&session, "mouseReleased", to, false)?;
        cdp.send(&session, "Input.setInterceptDrags", json!({"enabled": false}));
        Ok(())
    }

    /// With the wheel: exactly that far, and no gliding on.
    fn drag(&mut self, from: (i32, i32), to: (i32, i32)) -> Result<bool> {
        let session = self.tab()?.session;
        let p = json!({"type": "mouseWheel", "x": from.0, "y": from.1, "deltaX": from.0 - to.0, "deltaY": from.1 - to.1});
        self.ask(&session, "Input.dispatchMouseEvent", p, ANSWER)?;
        Ok(true)
    }

    fn input_text(&mut self, text: &str) -> Result<()> {
        if let Some(d) = &mut lock(&self.state).dialog {
            d.typed = text.to_string();
            return Ok(());
        }
        let put = self.with_focus(&format!("type({})", json!(text)))?;
        match put.as_str() {
            Some("done") => return Ok(()),
            Some("") | None => {}
            Some(why) => bail!("{why}"),
        }
        let session = self.tab()?.session;
        // Keys one by one, as a person types: fields that format what is typed or jump to the next one need them.
        if text.chars().count() > 300 {
            return self.ask(&session, "Input.insertText", json!({"text": text}), ANSWER).map(|_| ());
        }
        for (n, c) in text.chars().enumerate() {
            // (Keys without a field act on the page: a space scrolls it, or presses the button that has the focus.)
            if n > 0 {
                match self.with_focus("typing()").unwrap_or_default().as_str() {
                    Some("gone") => bail!(
                        "the page took the field away while it was being typed into (after {n} of {} characters)",
                        text.chars().count()
                    ),
                    Some("left") if c.is_whitespace() => {
                        bail!("the field lost the focus while it was being typed into (after {n} of {} characters)", text.chars().count())
                    }
                    _ => {}
                }
            }
            match c {
                '\n' => self.press(Key::Enter)?,
                '\t' => self.press(Key::Tab)?,
                c if c.is_ascii() => {
                    let up = c.to_ascii_uppercase();
                    let (code, number) = match up {
                        'A'..='Z' => (format!("Key{up}"), up as u32),
                        '0'..='9' => (format!("Digit{up}"), up as u32),
                        ' ' => ("Space".into(), 32),
                        _ => (String::new(), 0),
                    };
                    self.key(&c.to_string(), &code, number, &c.to_string())?;
                }
                c => {
                    self.ask(&session, "Input.insertText", json!({"text": c.to_string()}), ANSWER)?;
                }
            }
        }
        Ok(())
    }

    fn field_has_focus(&mut self) -> Result<bool> {
        Ok(lock(&self.state).dialog.is_some() || self.with_focus("focus()")? != false)
    }

    fn clear_text(&mut self, chars: usize) -> Result<()> {
        if let Some(d) = &mut lock(&self.state).dialog {
            d.typed.clear();
            return Ok(());
        }
        if self.with_focus(&format!("erase({chars})"))? == true { self.press(Key::Delete) } else { Ok(()) }
    }

    fn press(&mut self, key: Key) -> Result<()> {
        if matches!(key, Key::Enter | Key::Escape) && self.answer_dialog(None, key == Key::Enter)? {
            return Ok(());
        }
        match key {
            Key::Back => {
                // (Before the app's first page there is only the empty one graphene started the tab with.)
                let session = self.tab()?.session;
                let past = self.ask(&session, "Page.getNavigationHistory", json!({}), ANSWER)?.unwrap_or_default();
                let before =
                    past["currentIndex"].as_u64().map(|i| i.checked_sub(1).map(|i| past["entries"][i as usize]["url"] == "about:blank"));
                if matches!(before, Some(None | Some(true))) {
                    return Ok(());
                }
                let p = self.page()?;
                let _ = self.eval(&p, "history.back()");
                std::thread::sleep(Duration::from_millis(50));
                self.wait_loaded();
                Ok(())
            }
            Key::Home => {
                let start = self.start.clone();
                self.go(&start)
            }
            Key::Reload => {
                let session = self.tab()?.session;
                self.ask(&session, "Page.reload", json!({}), Duration::from_secs(60))?;
                std::thread::sleep(Duration::from_millis(50));
                self.wait_loaded();
                Ok(())
            }
            Key::Enter => self.key("Enter", "Enter", 13, "\r"),
            Key::Delete => self.key("Backspace", "Backspace", 8, ""),
            Key::Tab => self.key("Tab", "Tab", 9, ""),
            Key::Escape => self.key("Escape", "Escape", 27, ""),
            Key::Remote(19) => self.key("ArrowUp", "ArrowUp", 38, ""),
            Key::Remote(20) => self.key("ArrowDown", "ArrowDown", 40, ""),
            Key::Remote(21) => self.key("ArrowLeft", "ArrowLeft", 37, ""),
            Key::Remote(22) => self.key("ArrowRight", "ArrowRight", 39, ""),
            k => bail!("there is no key `{}` in a browser", k.name()),
        }
    }

    /// Opens the app's address in a new tab, as someone who visits it again: cookies and what it stored stay.
    fn launch(&mut self, app: &str, clear_state: bool) -> Result<()> {
        let url = address(app, &self.root);
        self.start = url.clone();
        self.serve(&url)?;
        if clear_state {
            self.clear_data(app)?;
        }
        let args = std::mem::take(&mut self.args);
        let (page, part) = url.split_once('#').map_or((url.as_str(), String::new()), |(p, h)| (p, format!("#{h}")));
        let sep = if page.contains('?') { "&" } else { "?" };
        let first = if args.is_empty() { url.clone() } else { format!("{page}{sep}{args}{part}") };
        self.launch_at(&first)
    }

    /// Values for the next launch become part of the address: `?name=value`.
    fn next_launch(&mut self, args: &[(String, super::Arg)]) {
        let safe = |s: &str| -> String {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
            s.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
        };
        self.args = args.iter().map(|(k, v)| format!("{}={}", safe(k), safe(&v.to_string()))).collect::<Vec<_>>().join("&");
    }

    fn stop(&mut self, _app: &str) -> Result<()> {
        if self.open {
            self.new_tab()?;
        }
        self.open = false;
        Ok(())
    }

    fn install(&mut self, _path: &str) -> Result<()> {
        bail!("a web app is not installed: its address is app.web.url")
    }

    fn open_link(&mut self, url: &str) -> Result<()> {
        let url = join(&self.start, url);
        self.serve(&url)?;
        if self.open { self.go(&url) } else { self.launch_at(&url) }
    }

    fn gone(&mut self) -> Option<String> {
        // (A page that crashes takes only its own tab along.)
        let closed = self.browser.as_ref().is_some_and(|b| b.cdp.closed());
        closed.then(|| "the browser was closed in the middle of the test, by somebody or for want of memory".into())
    }

    fn is_running(&mut self, _app: &str) -> Result<bool> {
        Ok(self.tab().is_ok_and(|t| !t.crashed) && !self.cdp()?.closed())
    }

    /// (A link to another site is nothing unusual on the web.)
    fn in_foreground(&mut self, _app: &str) -> Result<Option<bool>> {
        Ok(None)
    }

    fn begin_crash_watch(&mut self, _app: &str) -> Result<()> {
        lock(&self.state).errors.clear();
        Ok(())
    }

    fn memory_mb(&mut self, _app: &str) -> Result<Option<f64>> {
        let session = self.tab()?.session;
        let Some(m) = self.ask(&session, "Performance.getMetrics", json!({}), ANSWER)? else { return Ok(None) };
        let used = m["metrics"].as_array().and_then(|a| a.iter().find(|x| x["name"] == "JSHeapUsedSize")?["value"].as_f64());
        Ok(used.map(|b| b / 1_048_576.0))
    }

    fn app_logs(&mut self, _app: &str, since_ms: u64) -> Result<String> {
        Ok(lock(&self.state).logs.iter().filter(|(t, _)| *t >= since_ms).map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n"))
    }

    fn setting(&mut self, s: Setting) -> Result<String> {
        let l = self.look();
        Ok(match s {
            Setting::Appearance => if l.dark { "dark" } else { "light" }.into(),
            Setting::TextSize => l.zoom.to_string(),
            Setting::Orientation => if l.size.0 > l.size.1 { "landscape" } else { "portrait" }.into(),
        })
    }

    fn set_setting(&mut self, s: Setting, value: &str) -> Result<()> {
        let zoom = if s == Setting::TextSize { value.parse::<f64>().context("text size")? } else { 1.0 };
        self.change_look(|l| match s {
            Setting::Appearance => l.dark = value == "dark",
            // What browsers do for larger text: everything on the page grows, and less of it fits.
            Setting::TextSize => l.zoom = zoom,
            Setting::Orientation => {
                let (a, b) = (l.size.0.min(l.size.1), l.size.0.max(l.size.1));
                l.size = if value == "landscape" { (b, a) } else { (a, b) };
            }
        })
    }

    fn set_offline(&mut self, offline: bool) -> Result<()> {
        self.change_look(|l| l.offline = offline)
    }

    fn simulate(&mut self, c: &Condition) -> Result<bool> {
        self.change_look(|l| match c {
            Condition::Normal => {
                (l.offline, l.latency_ms, l.kbps) = (false, 0, 0);
                l.fail.clear();
            }
            Condition::Offline => l.offline = true,
            Condition::Slow { latency_ms, kbps } => (l.offline, l.latency_ms, l.kbps) = (false, *latency_ms, *kbps),
            Condition::Fail(a) => l.fail.push(a.clone()),
        })?;
        Ok(true)
    }

    fn calls(&mut self) -> Vec<Exchange> {
        let done = std::mem::take(&mut lock(&self.state).done);
        done.into_iter()
            .map(|(session, id, body, mut ex)| {
                let wait = Duration::from_secs(3);
                if body {
                    if let Ok(Some(r)) = self.ask(&session, "Network.getResponseBody", json!({"requestId": id}), wait) {
                        let text = r["body"].as_str().unwrap_or_default();
                        ex.resp_body = match r["base64Encoded"].as_bool() {
                            Some(true) => base64::engine::general_purpose::STANDARD.decode(text).map(|b| body_text(&b)).unwrap_or_default(),
                            _ => body_text(text.as_bytes()),
                        };
                    }
                }
                ex
            })
            .collect()
    }

    fn reads_wait_for_app(&self) -> bool {
        true
    }

    fn save_app_data(&mut self, _app: &str, to: &Path) -> Result<bool> {
        let cdp = self.browse()?;
        let cookies = cdp.call("", "Storage.getCookies", json!({}), ANSWER)?;
        let profile = self.browser.as_ref().context("the browser is not running")?.profile.clone();
        // What pages store is written down when the browser closes.
        cdp.send("", "Browser.close", json!({}));
        if let Some(b) = &mut self.browser {
            b.group.wait(Duration::from_secs(10));
        }
        std::fs::create_dir_all(to)?;
        std::fs::write(to.join("cookies.json"), cookies["cookies"].to_string())?;
        for s in STORES {
            let from = profile.join("Default").join(s);
            if from.is_dir() {
                super::copy_tree(&from, &to.join(s))?;
            }
        }
        self.restore_app_data(_app, to)
    }

    fn restore_app_data(&mut self, _app: &str, from: &Path) -> Result<bool> {
        self.browser = None;
        let cdp = self.run_browser(Some(from))?;
        let mut cookies: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(from.join("cookies.json"))?)?;
        for c in &mut cookies {
            if let Some(o) = c.as_object_mut() {
                // (One that lasts as long as the browser runs has no date.)
                if o.get("session").is_some_and(|s| s == true) {
                    o.remove("expires");
                }
                o.remove("size");
                o.remove("session");
            }
        }
        cdp.call("", "Storage.setCookies", json!({"cookies": cookies}), ANSWER)?;
        Ok(true)
    }

    fn clear_data(&mut self, _app: &str) -> Result<()> {
        let cdp = self.browse()?;
        self.new_tab()?;
        self.open = false;
        cdp.call("", "Storage.clearCookies", json!({}), ANSWER)?;
        let mut origins = lock(&self.state).origins.clone();
        if let Some((scheme, host, port)) = parts(&self.start) {
            let usual = (scheme, port) == ("http", 80) || (scheme, port) == ("https", 443);
            origins.insert(if usual { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") });
        } else if self.start.starts_with("file:") {
            origins.insert("file://".into());
        }
        let session = self.tab()?.session;
        for o in origins {
            let _ = cdp.call(&session, "Storage.clearDataForOrigin", json!({"origin": o, "storageTypes": "all"}), ANSWER);
        }
        let _ = cdp.call(&session, "Network.clearBrowserCache", json!({}), ANSWER);
        Ok(())
    }

    fn set_permission(&mut self, app: &str, name: &str, to: &str) -> Result<()> {
        let names: &[&str] = match name {
            "all" => &["geolocation", "notifications", "camera", "microphone", "clipboard-read", "clipboard-write"],
            "location" => &["geolocation"],
            "clipboard" => &["clipboard-read", "clipboard-write"],
            n => &[n],
        };
        let setting = match to {
            "allow" => "granted",
            "deny" => "denied",
            _ => "prompt",
        };
        let cdp = self.browse()?;
        let url = address(app, &self.root);
        for n in names {
            let mut p = json!({"permission": {"name": n}, "setting": setting});
            if url.starts_with("http") {
                p["origin"] = json!(url.split('/').take(3).collect::<Vec<_>>().join("/"));
            }
            cdp.call("", "Browser.setPermission", p, ANSWER).with_context(|| format!("permission `{n}`"))?;
        }
        Ok(())
    }

    fn set_location(&mut self, lat: &str, lon: &str) -> Result<()> {
        let at = (lat.parse().context("latitude")?, lon.parse().context("longitude")?);
        self.change_look(|l| l.place = Some(at))
    }

    /// The files that the page gets the next time it asks for some.
    fn add_media(&mut self, file: &Path) -> Result<()> {
        let file = file.canonicalize().with_context(|| format!("no file {}", file.display()))?;
        lock(&self.state).media.push(file.to_string_lossy().into_owned());
        Ok(())
    }

    fn collect_crashes(&mut self, _app: &str) -> Result<Vec<CrashReport>> {
        Ok(std::mem::take(&mut lock(&self.state).errors))
    }

    fn reveal(&mut self, e: &Element) -> Result<Option<Revealed>> {
        if lock(&self.state).dialog.is_some() || e.class == "web.Option" {
            return Ok(None);
        }
        let same = |(x, ..): &&(Element, usize, usize)| x.bounds == e.bounds && x.class == e.class && x.text == e.text && x.desc == e.desc;
        let Some((_, place, n)) = self.seen.iter().find(same) else { return Ok(None) };
        let (place, n) = (self.places[*place].clone(), *n);
        let (w, h) = self.screen_size()?;
        let (x, y) = e.bounds.center();
        // (A frame of another site does not know where it is in the window.)
        let away = place.size.is_some() && !((0..w).contains(&x) && (0..h).contains(&y));
        let v = self.eval(&place, &format!("window.__graphene && window.__graphene.reveal({n}, {away})"))?;
        let Some(b) = v["box"].as_array() else { return Ok(None) };
        let at = |i: usize, d: i32| b.get(i).and_then(Value::as_i64).unwrap_or(0) as i32 + d;
        let mut over = v["over"].as_str().unwrap_or_default().to_string();
        if place.size.is_some() && !away && over.is_empty() {
            let said = self.eval(&self.page()?, &format!("window.__graphene ? window.__graphene.overFrame({x}, {y}) : ''"))?;
            over = said.as_str().unwrap_or_default().to_string();
        }
        Ok(Some(Revealed {
            moved: v["moved"] == true,
            over,
            bounds: Rect { x1: at(0, place.at.0), y1: at(1, place.at.1), x2: at(2, place.at.0), y2: at(3, place.at.1) },
        }))
    }

    fn set_proxy(&mut self, _port: Option<u16>, _service: &str) -> Result<()> {
        bail!("the browser reports its calls itself: no proxy is needed (network.capture: auto)")
    }

    fn install_ca(&mut self, _pem_path: &str) -> Result<String> {
        bail!("the browser reports its calls itself: no certificate is needed")
    }
}

impl Web {
    fn launch_at(&mut self, url: &str) -> Result<()> {
        self.new_tab()?;
        self.go(url)?;
        self.open = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_opens_no_window_of_its_own_about_a_password() {
        let p = preferences();
        for off in ["/credentials_enable_service", "/profile/password_manager_enabled", "/profile/password_manager_leak_detection"] {
            assert_eq!(p.pointer(off), Some(&Value::Bool(false)), "{off}");
        }
    }

    #[test]
    fn addresses_as_people_write_them() {
        let root = std::env::temp_dir();
        for (written, meant) in [
            ("localhost:3000", "http://localhost:3000"),
            ("127.0.0.1:8080/shop", "http://127.0.0.1:8080/shop"),
            ("shop.example.com", "https://shop.example.com"),
            ("shop.test", "http://shop.test"),
            ("https://example.com/a?b#c", "https://example.com/a?b#c"),
        ] {
            assert_eq!(address(written, &root), meant);
        }
        let page = root.join(format!("graphene page {}.html", std::process::id()));
        std::fs::write(&page, "<p>hi").unwrap();
        let url = address(&page.file_name().unwrap().to_string_lossy(), &root);
        assert!(url.starts_with("file:///") && url.contains("graphene%20page"), "{url}");
        let _ = std::fs::remove_file(page);
    }

    #[test]
    fn links_from_the_start_page() {
        for (base, link, to) in [
            ("http://localhost:3000", "/cart", "http://localhost:3000/cart"),
            ("http://localhost:3000/shop/index.html?a=1#top", "/cart", "http://localhost:3000/cart"),
            ("http://localhost:3000/shop/index.html", "cart.html", "http://localhost:3000/shop/cart.html"),
            ("http://localhost:3000", "cart", "http://localhost:3000/cart"),
            ("http://localhost:3000/a#x", "#/cart", "http://localhost:3000/a#/cart"),
            ("http://localhost:3000/a?b", "?q=1", "http://localhost:3000/a?q=1"),
            ("http://localhost:3000/a", "https://example.com", "https://example.com"),
            ("file:///site/index.html", "/cart.html", "file:///site/cart.html"),
        ] {
            assert_eq!(join(base, link), to, "{link} on {base}");
        }
    }

    #[test]
    fn hosts_and_ports() {
        assert_eq!(parts("http://localhost:5173/x"), Some(("http", "localhost".into(), 5173)));
        assert_eq!(parts("https://a:b@example.com/x?y=1:2"), Some(("https", "example.com".into(), 443)));
        assert_eq!(parts("http://[::1]:80/"), Some(("http", "[::1]".into(), 80)));
        assert_eq!(parts("file:///a.html"), None);
        assert!(is_local("192.168.1.5") && is_local("app.localhost") && !is_local("example.com") && !is_local("8.8.8.8"));
    }

    #[test]
    fn script_errors_in_words() {
        let d = json!({
            "text": "Uncaught (in promise)",
            "exception": {"description": "TypeError: cart.items is undefined\n    at total (app.js:1:2)"},
            "stackTrace": {"callFrames": [{"functionName": "total", "url": "http://localhost:3000/src/cart.js?t=1", "lineNumber": 11, "columnNumber": 4}]},
        });
        let e = script_error(&d, Some(5.0)).unwrap();
        assert_eq!(e.summary, "(in a promise) TypeError: cart.items is undefined");
        assert!(e.details.contains("at total (http://localhost:3000/src/cart.js:12:5)"), "{}", e.details);
        assert!(
            script_error(&json!({"text": "Uncaught", "exception": {"description": "ResizeObserver loop limit exceeded"}}), None).is_none()
        );
    }
}
