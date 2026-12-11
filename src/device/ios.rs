//! iOS driver. Simulators use `xcrun simctl` for app lifecycle and
//! screenshots; UI inspection and input go through Meta's `idb`
//! (`brew install facebook/fb/idb-companion && pipx install fb-idb`),
//! which also covers physical devices.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::process::Command;

use super::{CrashReport, Device, DeviceInfo, Element, Key, Platform, Rect, Setting};
use crate::util;

pub const IDB_INSTALL: &str = "brew tap facebook/fb && brew install idb-companion && pipx install fb-idb";
const IDB_HINT: &str =
    "iOS UI automation needs idb and idb_companion: `brew tap facebook/fb && brew install idb-companion && pipx install fb-idb`";

/// Where idb looks for idb_companion when not told; Homebrew on Apple Silicon installs to /opt/homebrew/bin instead.
const IDB_DEFAULT_COMPANION: &str = "/usr/local/bin/idb_companion";

/// Where the app's settings are saved next to a copy of its data folder.
fn prefs_file(data_copy: &std::path::Path) -> std::path::PathBuf {
    let mut p = data_copy.as_os_str().to_owned();
    p.push(".prefs.plist");
    p.into()
}

/// The app's keychain items saved next to a copy of its data (SQL for the simulator's keychain database).
fn keychain_file(data_copy: &std::path::Path) -> std::path::PathBuf {
    let mut p = data_copy.as_os_str().to_owned();
    p.push(".keychain.sql");
    p.into()
}

/// A simulator keeps every app's keychain items in one SQLite database; an app's rows are told apart by their
/// access group (`<TEAM>.<bundle id>`). The rows are encrypted with that simulator's keys, so they can only be
/// put back on the simulator they came from, which is all a run's saved setup state needs.
mod keychain {
    use anyhow::{Result, bail};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const TABLES: [&str; 4] = ["genp", "inet", "cert", "keys"];

    /// The keychain database of the simulator an app's data container is in
    /// (`…/Devices/<UDID>/data/Containers/Data/Application/<id>`).
    pub fn db(container: &Path) -> Option<PathBuf> {
        let s = container.to_str()?;
        let root = &s[..s.find("/data/Containers/")?];
        Some(PathBuf::from(format!("{root}/data/Library/Keychains/keychain-2-debug.db"))).filter(|p| p.is_file())
    }

    /// The rows of the app's own access groups. `None` for an id that is not a plain bundle id.
    pub fn rows_of(app: &str) -> Option<String> {
        (!app.is_empty() && app.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
            .then(|| format!("(agrp = '{app}' OR agrp LIKE '%.{app}')"))
    }

    fn sqlite(db: &Path, args: &[&str], input: Option<&str>) -> Result<String> {
        use std::io::Write;
        let mut child = Command::new("sqlite3")
            .args(["-cmd", ".timeout 5000"])
            .arg(db)
            .args(args)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let (Some(text), Some(mut w)) = (input, child.stdin.take()) {
            w.write_all(text.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("sqlite3: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The app's keychain rows as SQL `INSERT`s.
    pub fn save(db: &Path, app: &str) -> Result<String> {
        let Some(rows) = rows_of(app) else { bail!("not a bundle id: {app}") };
        let mut sql = String::new();
        for t in TABLES {
            sql.push_str(&sqlite(db, &[&format!(".mode insert {t}"), &format!("SELECT * FROM {t} WHERE {rows}")], None)?);
        }
        Ok(sql)
    }

    /// The script that replaces the app's keychain rows with saved ones, in one transaction.
    pub fn restore_script(app: &str, saved: &str) -> Option<String> {
        let rows = rows_of(app)?;
        let mut sql = String::from("BEGIN;\n");
        for t in TABLES {
            sql.push_str(&format!("DELETE FROM {t} WHERE {rows};\n"));
        }
        sql.push_str(saved);
        sql.push_str("\nCOMMIT;\n");
        Some(sql)
    }

    pub fn restore(db: &Path, app: &str, saved: &str) -> Result<()> {
        let Some(script) = restore_script(app, saved) else { bail!("not a bundle id: {app}") };
        sqlite(db, &[], Some(&script)).map(|_| ())
    }
}

/// idb_companion on PATH or in a Homebrew prefix (GUI-launched harnesses may not have /opt/homebrew/bin on PATH).
pub fn idb_companion() -> Option<std::path::PathBuf> {
    util::which("idb_companion")
        .or_else(|| ["/opt/homebrew/bin/idb_companion", IDB_DEFAULT_COMPANION].iter().map(std::path::PathBuf::from).find(|p| p.is_file()))
}

/// idb's global flags: point it at its companion when that is not at idb's default path.
fn idb_global_args() -> Vec<String> {
    match idb_companion().filter(|p| p.as_os_str() != IDB_DEFAULT_COMPANION) {
        Some(p) => vec!["--companion-path".into(), p.display().to_string()],
        None => vec![],
    }
}

/// A ready `idb` command, global flags first.
fn idb_command() -> Command {
    let mut c = Command::new("idb");
    c.args(idb_global_args());
    c
}

const IDB_SERVER: &str = include_str!("idb_server.py");

/// An idb error that means its companion lost the simulator (it restarted since the companion started).
fn stale_companion(err: &str) -> bool {
    err.contains("has been invalidated") || err.contains("Failed to connect to companion")
}

/// One long-lived Python process that runs idb commands (see idb_server.py): ~0.05 s a command instead of ~0.25 s.
struct IdbServer {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl IdbServer {
    /// The Python interpreter the installed `idb` script runs with (pipx `exec` header or a plain shebang).
    fn python() -> Option<std::path::PathBuf> {
        let script = std::fs::canonicalize(util::which("idb")?).ok()?;
        let text = std::fs::read_to_string(&script).ok()?;
        let head: Vec<&str> = text.lines().take(3).collect();
        let candidate = match head.iter().find_map(|l| l.split("exec' \"").nth(1)) {
            Some(rest) => rest.split('"').next()?.to_string(),
            None => head.first()?.strip_prefix("#!")?.split_whitespace().next()?.to_string(),
        };
        let p = std::path::PathBuf::from(candidate);
        (p.is_file() && p.file_name()?.to_string_lossy().starts_with("python")).then_some(p)
    }

    fn start() -> Option<Self> {
        use std::io::BufRead;
        if std::env::var("GRAPHENE_IDB_SERVER").is_ok_and(|v| v == "0") {
            return None;
        }
        let python = Self::python()?;
        let script = std::env::temp_dir().join(format!("graphene-idb-server-{}.py", env!("CARGO_PKG_VERSION")));
        if std::fs::read_to_string(&script).ok().as_deref() != Some(IDB_SERVER) {
            std::fs::write(&script, IDB_SERVER).ok()?;
        }
        let mut child = Command::new(python)
            .arg("-I")
            .arg(&script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let (Some(stdin), Some(out)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return None;
        };
        let mut stdout = std::io::BufReader::new(out);
        let mut ready = String::new();
        if stdout.read_line(&mut ready).unwrap_or(0) == 0 || !ready.contains("ready") {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        Some(Self { child, stdin, stdout })
    }

    /// Run one idb command line: `(exit code, stdout, stderr)`, or `None` if the server itself failed.
    fn run(&mut self, args: &[String]) -> Option<(i64, String, String)> {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{}", serde_json::json!({ "args": args })).ok()?;
        self.stdin.flush().ok()?;
        let mut line = String::new();
        if self.stdout.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let v: Value = serde_json::from_str(&line).ok()?;
        Some((v["code"].as_i64()?, v["out"].as_str()?.to_string(), v["err"].as_str()?.to_string()))
    }
}

impl Drop for IdbServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Booted simulators, plus physical devices when `physical` (that idb query takes ~5 s).
pub fn list(physical: bool) -> Result<Vec<DeviceInfo>> {
    let mut v = vec![];
    if cfg!(target_os = "macos") && util::which("xcrun").is_some() {
        if let Ok(out) = util::run_str("xcrun", &["simctl", "list", "devices", "booted", "-j"]) {
            let json: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
            if let Some(map) = json.get("devices").and_then(Value::as_object) {
                for (runtime, devs) in map {
                    let os = runtime.rsplit('.').next().unwrap_or(runtime).replacen('-', " ", 1).replace('-', ".");
                    for d in devs.as_array().into_iter().flatten() {
                        if d.get("state").and_then(Value::as_str) != Some("Booted") {
                            continue;
                        }
                        v.push(DeviceInfo {
                            id: d["udid"].as_str().unwrap_or_default().to_string(),
                            platform: Platform::Ios,
                            name: d["name"].as_str().unwrap_or("iOS Simulator").to_string(),
                            os_version: os.clone(),
                            kind: "simulator".into(),
                        });
                    }
                }
            }
        }
    }
    // Physical devices via idb.
    if physical && util::which("idb").is_some() {
        let out = idb_command().args(["list-targets", "--json"]).output().ok().filter(|o| o.status.success());
        if let Some(out) = out.map(|o| String::from_utf8_lossy(&o.stdout).to_string()) {
            for line in out.lines() {
                let Ok(t) = serde_json::from_str::<Value>(line) else { continue };
                if t["type"].as_str() == Some("device") && t["state"].as_str() == Some("Booted") {
                    v.push(DeviceInfo {
                        id: t["udid"].as_str().unwrap_or_default().into(),
                        platform: Platform::Ios,
                        name: t["name"].as_str().unwrap_or("iPhone").into(),
                        os_version: t["os_version"].as_str().unwrap_or("iOS").into(),
                        kind: "physical".into(),
                    });
                }
            }
        }
    }
    Ok(v)
}

pub struct Ios {
    info: DeviceInfo,
    size: Option<(i32, i32)>,
    shot_scale: Option<f32>,
    crash_since: std::time::SystemTime,
    reported: std::collections::HashSet<String>,
    /// The Mac's system proxy pointed at graphene (simulators use the Mac's network); restored when dropped.
    system_proxy: Option<crate::network::macproxy::SystemProxy>,
    /// Simulator process id of the app from the last `simctl launch`, for a cheap liveness check.
    app_pid: Option<(String, u32)>,
    /// Started on first use; `Some(None)` once it could not start or died, so the CLI is used from then on.
    idb_server: Option<Option<IdbServer>>,
    /// Simulator: the app's console output (`print`, NSLog) from each launch, and its unified log streamed while
    /// the test runs, for leak checks. Reading the log afterwards (`log show`) takes ~20 s.
    console_files: Vec<std::path::PathBuf>,
    log_stream: Option<(std::process::Child, std::path::PathBuf)>,
    /// Data folders looked up, by app (a lookup costs a simctl call).
    containers: std::collections::HashMap<String, std::path::PathBuf>,
}

impl Drop for Ios {
    fn drop(&mut self) {
        if let Some((mut c, p)) = self.log_stream.take() {
            let _ = c.kill();
            let _ = c.wait();
            let _ = std::fs::remove_file(p);
        }
        for p in self.console_files.drain(..) {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Ios {
    pub fn new(info: DeviceInfo) -> Result<Self> {
        Ok(Self {
            info,
            size: None,
            shot_scale: None,
            crash_since: std::time::SystemTime::now(),
            reported: Default::default(),
            system_proxy: None,
            app_pid: None,
            idb_server: None,
            console_files: vec![],
            log_stream: None,
            containers: Default::default(),
        })
    }

    /// Start streaming the app's unified log (simulator), once.
    fn start_log_stream(&mut self, app: &str) {
        if self.log_stream.is_some() {
            return;
        }
        let id = self.info.id.clone();
        let Ok(container) = self.simctl(&["get_app_container", &id, app]) else { return };
        let plist = format!("{}/Info.plist", container.trim());
        let Ok(exe) = util::run_str("plutil", &["-extract", "CFBundleExecutable", "raw", "-o", "-", &plist]) else { return };
        let exe = exe.trim().replace('"', "");
        let path = std::env::temp_dir().join(format!("graphene-log-{}-{}.txt", std::process::id(), id));
        let Ok(file) = std::fs::File::create(&path) else { return };
        let child = Command::new("xcrun")
            .args(["simctl", "spawn", &id, "log", "stream", "--style", "compact", "--level", "debug", "--predicate"])
            .arg(format!("process == \"{exe}\""))
            .stdout(file)
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Ok(c) = child {
            self.log_stream = Some((c, path));
        }
    }

    /// The app's data folder on the Mac (simulators only; physical devices: `None`).
    fn data_container(&mut self, app: &str) -> Result<Option<std::path::PathBuf>> {
        if !self.sim() {
            return Ok(None);
        }
        if let Some(p) = self.containers.get(app).filter(|p| p.is_dir()) {
            return Ok(Some(p.clone()));
        }
        let p = std::path::PathBuf::from(self.simctl(&["get_app_container", &self.info.id.clone(), app, "data"])?.trim());
        if !p.is_dir() {
            return Ok(None);
        }
        self.containers.insert(app.to_string(), p.clone());
        Ok(Some(p))
    }

    fn sim(&self) -> bool {
        self.info.kind == "simulator"
    }

    fn simctl(&self, args: &[&str]) -> Result<String> {
        let mut a = vec!["simctl"];
        a.extend_from_slice(args);
        util::run_str("xcrun", &a)
    }

    fn idb(&mut self, args: &[&str]) -> Result<String> {
        match self.idb_once(args) {
            Err(e) if stale_companion(&format!("{e:#}")) => {
                self.reset_companion();
                self.idb_once(args)
            }
            r => r,
        }
    }

    /// idb_companion keeps its link to a simulator after the simulator shuts down and boots again: every tap
    /// then fails ("… connection … has been invalidated"). Stop this simulator's companion and make idb forget
    /// it, so the next command starts a fresh one (~8 s, once).
    fn reset_companion(&mut self) {
        let udid = self.info.id.clone();
        if let Ok(o) = Command::new("pgrep").args(["-f", &format!("idb_companion --udid {udid}")]).output() {
            for pid in String::from_utf8_lossy(&o.stdout).split_whitespace() {
                let _ = Command::new("kill").arg(pid).status();
            }
        }
        let _ = idb_command().args(["disconnect", &udid]).output();
    }

    fn idb_once(&mut self, args: &[&str]) -> Result<String> {
        if util::which("idb").is_none() || idb_companion().is_none() {
            bail!("{IDB_HINT}");
        }
        let server = self.idb_server.get_or_insert_with(IdbServer::start);
        if let Some(srv) = server {
            let mut full = idb_global_args();
            full.extend(args.iter().map(|a| a.to_string()));
            full.extend(["--udid".to_string(), self.info.id.clone()]);
            match srv.run(&full) {
                Some((0, out, _)) => return Ok(out),
                Some((_, _, err)) => bail!("idb {} failed: {}", args.join(" "), err.trim()),
                None => *server = None, // the server died: use the CLI from now on
            }
        }
        let out = idb_command().args(args).arg("--udid").arg(&self.info.id).output().context("failed to run idb")?;
        if !out.status.success() {
            bail!("idb {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }
}

const CLICKABLE_TYPES: &[&str] = &[
    "Button",
    "Link",
    "Cell",
    "TextField",
    "SecureTextField",
    "Switch",
    "Toggle",
    "Slider",
    "Tab",
    "TabBar",
    "SegmentedControl",
    "MenuItem",
    "SearchField",
    "TextView",
    "Stepper",
    "PickerWheel",
    "CheckBox",
    "RadioButton",
    "PopUpButton",
];

/// Parse `idb ui describe-all` JSON.
pub fn parse_describe_all(json: &str) -> Result<Vec<Element>> {
    let v: Value = serde_json::from_str(json.trim()).context("invalid idb describe-all JSON")?;
    let arr = v.as_array().cloned().unwrap_or_default();
    let mut out = vec![];
    for n in arr {
        let f = &n["frame"];
        let (x, y, w, h) = (
            f["x"].as_f64().unwrap_or(0.0),
            f["y"].as_f64().unwrap_or(0.0),
            f["width"].as_f64().unwrap_or(0.0),
            f["height"].as_f64().unwrap_or(0.0),
        );
        let ty = n["type"].as_str().unwrap_or("Other").to_string();
        // A key of the system keyboard reports as a Button: name it Key, as XCUITest does.
        let key = n["traits"].as_array().is_some_and(|t| t.iter().any(|x| x == "KeyboardKey"));
        let s = |k: &str| n[k].as_str().unwrap_or("").to_string();
        let label = s("AXLabel");
        let value = s("AXValue");
        let editable = matches!(ty.as_str(), "TextField" | "SecureTextField" | "SearchField" | "TextView");
        // StaticText exposes its content as the label; inputs expose it as the value.
        let (text, desc) = if ty == "StaticText" || ty == "Button" && value.is_empty() {
            (label.clone(), String::new())
        } else if editable {
            (value, label)
        } else {
            (if value.is_empty() { label.clone() } else { value }, label)
        };
        out.push(Element {
            text,
            id: s("AXUniqueId"),
            desc,
            clickable: key || CLICKABLE_TYPES.contains(&ty.as_str()),
            editable,
            password: ty == "SecureTextField",
            enabled: n["enabled"].as_bool().unwrap_or(true),
            scrollable: matches!(ty.as_str(), "ScrollView" | "Table" | "CollectionView"),
            class: if key { "Key".into() } else { ty },
            bounds: Rect { x1: x as i32, y1: y as i32, x2: (x + w) as i32, y2: (y + h) as i32 },
            focused: false,
            in_scroll: false,
            depth: 0,
        });
    }
    // idb returns a flat list; approximate depth/scroll ancestry from containment.
    let scrolls: Vec<Rect> = out.iter().filter(|e| e.scrollable).map(|e| e.bounds).collect();
    for e in out.iter_mut() {
        e.in_scroll = !e.scrollable && scrolls.iter().any(|r| r.contains(&e.bounds));
        e.depth = if e.class == "Application" { 0 } else { 1 };
    }
    Ok(out)
}

fn hid_key(key: Key) -> &'static str {
    match key {
        Key::Enter => "40",
        Key::Delete => "42",
        Key::Back | Key::Home => "",
    }
}

impl Device for Ios {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn screen_size(&mut self) -> Result<(i32, i32)> {
        if let Some(s) = self.size {
            return Ok(s);
        }
        let els = self.hierarchy()?;
        let app = els
            .iter()
            .find(|e| e.class == "Application")
            .map(|e| e.bounds)
            .or_else(|| els.iter().map(|e| e.bounds).max_by_key(|b| b.area()))
            .context("cannot determine screen size")?;
        let s = (app.w(), app.h());
        self.size = Some(s);
        Ok(s)
    }

    fn density(&mut self) -> f32 {
        1.0 // element bounds are already in points
    }

    fn screenshot_scale(&mut self) -> f32 {
        if let Some(s) = self.shot_scale {
            return s;
        }
        let s = (|| -> Result<f32> {
            let png = self.screenshot()?;
            let img = image::load_from_memory(&png)?;
            let (w, _) = self.screen_size()?;
            Ok(img.width() as f32 / w.max(1) as f32)
        })()
        .unwrap_or(3.0);
        self.shot_scale = Some(s);
        s
    }

    fn hierarchy(&mut self) -> Result<Vec<Element>> {
        // The default (flat) format is what the parser expects; one idb call per read.
        parse_describe_all(&self.idb(&["ui", "describe-all", "--json"])?)
    }

    fn screenshot(&mut self) -> Result<Vec<u8>> {
        let path = std::env::temp_dir().join(format!("graphene-ios-{}-{}.png", std::process::id(), self.info.id));
        let p = path.to_string_lossy().to_string();
        // idb is about twice as fast as `simctl io screenshot` (same pixels); simctl stays as the simulator fallback.
        if let Err(e) = self.idb(&["screenshot", &p]) {
            if !self.sim() {
                return Err(e);
            }
            self.simctl(&["io", &self.info.id.clone(), "screenshot", "--type=png", &p])?;
        }
        let bytes = std::fs::read(&path)?;
        let _ = std::fs::remove_file(&path);
        Ok(bytes)
    }

    fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        self.idb(&["ui", "tap", &x.to_string(), &y.to_string()]).map(|_| ())
    }

    fn long_press(&mut self, x: i32, y: i32, ms: u64) -> Result<()> {
        let secs = format!("{:.2}", ms as f64 / 1000.0);
        self.idb(&["ui", "tap", &x.to_string(), &y.to_string(), "--duration", &secs]).map(|_| ())
    }

    fn swipe(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()> {
        let secs = format!("{:.2}", ms as f64 / 1000.0);
        self.idb(&["ui", "swipe", &from.0.to_string(), &from.1.to_string(), &to.0.to_string(), &to.1.to_string(), "--duration", &secs])
            .map(|_| ())
    }

    fn input_text(&mut self, text: &str) -> Result<()> {
        self.idb(&["ui", "text", text]).map(|_| ())
    }

    fn clear_text(&mut self, chars: usize) -> Result<()> {
        let n = chars.clamp(1, 250);
        let mut args = vec!["ui", "key-sequence"];
        // The tap that focused the field put the cursor where it landed, often mid-text ("0.|00"): delete
        // backwards, then forwards, so text on both sides of the cursor goes.
        args.extend(std::iter::repeat_n("42", n));
        args.extend(std::iter::repeat_n("76", n));
        self.idb(&args).map(|_| ())
    }

    fn press(&mut self, key: Key) -> Result<()> {
        match key {
            Key::Home => self.idb(&["ui", "button", "HOME"]).map(|_| ()),
            Key::Back => {
                // iOS has no system back: use a nav-bar back button, else the edge swipe.
                let els = self.hierarchy()?;
                if let Some(b) = els.iter().find(|e| e.class == "Button" && e.bounds.y1 < 140 && e.bounds.x1 < 80 && e.bounds.w() > 0) {
                    let (x, y) = b.bounds.center();
                    return self.tap(x, y);
                }
                let (w, h) = self.screen_size()?;
                self.swipe((2, h / 2), (w * 3 / 4, h / 2), 300)
            }
            k => self.idb(&["ui", "key", hid_key(k)]).map(|_| ()),
        }
    }

    fn launch(&mut self, app: &str, clear_state: bool) -> Result<()> {
        if self.sim() {
            if clear_state {
                // Simulator data containers can be wiped by reinstalling; callers
                // provide app_path for that. Here we at least terminate first.
                let _ = self.simctl(&["terminate", &self.info.id.clone(), app]);
            }
            // The app's stdout/stderr go to a file per launch (a launch overwrites its file).
            let console = std::env::temp_dir().join(format!(
                "graphene-console-{}-{}-{}.txt",
                std::process::id(),
                self.info.id,
                self.console_files.len()
            ));
            let (out_arg, err_arg) = (format!("--stdout={}", console.display()), format!("--stderr={}", console.display()));
            self.console_files.push(console);
            // Prints "<bundle id>: <pid>".
            let out = self.simctl(&["launch", &out_arg, &err_arg, &self.info.id.clone(), app])?;
            self.app_pid = out.trim().rsplit(':').next().and_then(|p| p.trim().parse().ok()).map(|pid| (app.to_string(), pid));
            Ok(())
        } else {
            self.idb(&["launch", app]).map(|_| ())
        }
    }

    fn stop(&mut self, app: &str) -> Result<()> {
        if self.sim() {
            let _ = self.simctl(&["terminate", &self.info.id.clone(), app]);
            Ok(())
        } else {
            self.idb(&["terminate", app]).map(|_| ())
        }
    }

    fn save_app_data(&mut self, app: &str, to: &std::path::Path) -> Result<bool> {
        let Some(data) = self.data_container(app)? else { return Ok(false) };
        self.stop(app)?;
        if to.exists() {
            std::fs::remove_dir_all(to)?;
        }
        super::copy_tree(&data, to).with_context(|| format!("copying {}", data.display()))?;
        // Settings (UserDefaults) are cached by the simulator's preferences daemon, so they are saved through it.
        let prefs = prefs_file(to);
        let id = self.info.id.clone();
        if self.simctl(&["spawn", &id, "defaults", "export", app, &prefs.to_string_lossy()]).is_err() {
            let _ = std::fs::remove_file(&prefs);
        }
        // Sign-in tokens usually live in the keychain, which is not in the data folder.
        let kc = keychain_file(to);
        match keychain::db(&data).map(|db| keychain::save(&db, app)) {
            Some(Ok(sql)) => std::fs::write(&kc, sql)?,
            _ => {
                let _ = std::fs::remove_file(&kc);
            }
        }
        Ok(true)
    }

    fn restore_app_data(&mut self, app: &str, from: &std::path::Path) -> Result<bool> {
        let Some(data) = self.data_container(app)? else { return Ok(false) };
        self.stop(app)?;
        super::empty_dir(&data)?;
        super::copy_tree(from, &data).with_context(|| format!("restoring {}", data.display()))?;
        let prefs = prefs_file(from);
        let id = self.info.id.clone();
        if prefs.is_file() {
            self.simctl(&["spawn", &id, "defaults", "import", app, &prefs.to_string_lossy()])?;
        } else {
            let _ = self.simctl(&["spawn", &id, "defaults", "delete", app]);
        }
        // The keychain as the setup left it (an earlier flow may have signed out). The simulator's security
        // daemon is restarted so it serves the restored items, not what it remembers; it starts again on demand.
        if let (Ok(saved), Some(db)) = (std::fs::read_to_string(keychain_file(from)), keychain::db(&data)) {
            keychain::restore(&db, app, &saved)?;
            let _ = self.simctl(&["spawn", &id, "launchctl", "stop", "com.apple.securityd"]);
        }
        Ok(true)
    }

    fn install(&mut self, path: &str) -> Result<()> {
        if self.sim() {
            self.simctl(&["install", &self.info.id.clone(), path]).map(|_| ())
        } else {
            self.idb(&["install", path]).map(|_| ())
        }
    }

    fn open_link(&mut self, url: &str) -> Result<()> {
        if self.sim() { self.simctl(&["openurl", &self.info.id.clone(), url]).map(|_| ()) } else { self.idb(&["open", url]).map(|_| ()) }
    }

    fn is_running(&mut self, app: &str) -> Result<bool> {
        if self.sim() {
            // Simulator apps are host processes: checking the pid from launch takes milliseconds, launchctl ~1 s.
            if let Some((_, pid)) = self.app_pid.as_ref().filter(|(a, _)| a == app) {
                let alive = Command::new("ps").args(["-p", &pid.to_string()]).output().map(|o| o.status.success()).unwrap_or(true);
                return Ok(alive);
            }
            let out = self.simctl(&["spawn", &self.info.id.clone(), "launchctl", "list"])?;
            Ok(out.contains(&format!("UIKitApplication:{app}")))
        } else {
            let out = self.idb(&["list-apps", "--json"])?;
            Ok(out.lines().any(|l| l.contains(app) && l.contains("\"process_state\": \"Running\"")))
        }
    }

    fn in_foreground(&mut self, _app: &str) -> Result<Option<bool>> {
        Ok(None)
    }

    fn memory_mb(&mut self, app: &str) -> Result<Option<f64>> {
        let Some((_, pid)) = self.app_pid.as_ref().filter(|(a, _)| a == app) else { return Ok(None) };
        let out = util::run_str("ps", &["-o", "rss=", "-p", &pid.to_string()]).unwrap_or_default();
        Ok(out.trim().parse::<f64>().ok().map(|kb| kb / 1024.0))
    }

    fn app_logs(&mut self, _app: &str, _since_ms: u64) -> Result<String> {
        let mut text = String::new();
        if let Some((c, p)) = &mut self.log_stream {
            // Give the stream a moment to write the last lines.
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = c.kill();
            let _ = c.wait();
            text.push_str(&std::fs::read_to_string(&*p).unwrap_or_default());
            let _ = std::fs::remove_file(&*p);
            self.log_stream = None;
        }
        for p in &self.console_files {
            text.push_str(&std::fs::read_to_string(p).unwrap_or_default());
        }
        Ok(text)
    }

    fn setting(&mut self, s: Setting) -> Result<String> {
        if !self.sim() {
            bail!("{} can only be changed on simulators", s.name());
        }
        let id = self.info.id.clone();
        match s {
            Setting::Appearance => Ok(self.simctl(&["ui", &id, "appearance"])?.trim().to_string()),
            Setting::TextSize => Ok(self.simctl(&["ui", &id, "content_size"])?.trim().to_string()),
            Setting::Orientation => bail!("simctl can't rotate a simulator: test landscape on Android, or rotate it in Simulator (⌘←)"),
        }
    }

    fn set_setting(&mut self, s: Setting, value: &str) -> Result<()> {
        let id = self.info.id.clone();
        match s {
            Setting::Appearance => self.simctl(&["ui", &id, "appearance", value]).map(|_| ()),
            Setting::TextSize => self.simctl(&["ui", &id, "content_size", value]).map(|_| ()),
            Setting::Orientation => bail!("simctl can't rotate a simulator: test landscape on Android, or rotate it in Simulator (⌘←)"),
        }
    }

    fn begin_crash_watch(&mut self, app: &str) -> Result<()> {
        if self.sim() {
            self.start_log_stream(app);
        }
        self.crash_since = std::time::SystemTime::now();
        self.reported.clear();
        Ok(())
    }

    fn collect_crashes(&mut self, app: &str) -> Result<Vec<CrashReport>> {
        let Some(home) = std::env::var_os("HOME") else { return Ok(vec![]) };
        let dir = std::path::Path::new(&home).join("Library/Logs/DiagnosticReports");
        let mut v = vec![];
        let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(v) };
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if !(name.ends_with(".ips") || name.ends_with(".crash")) || self.reported.contains(&name) {
                continue;
            }
            let fresh = e.metadata().and_then(|m| m.modified()).map(|t| t >= self.crash_since).unwrap_or(false);
            if !fresh {
                continue;
            }
            let body = std::fs::read_to_string(&p).unwrap_or_default();
            if !body.contains(app) {
                continue;
            }
            self.reported.insert(name.clone());
            let summary = body
                .lines()
                .find(|l| l.contains("\"type\"") && l.contains("EXC_") || l.starts_with("Exception Type:"))
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|| format!("App crashed (report {name})"));
            v.push(CrashReport { kind: "crash".into(), summary, details: util::truncate(&body, 6000) });
        }
        Ok(v)
    }

    fn set_proxy(&mut self, port: Option<u16>) -> Result<()> {
        // Simulators share the Mac's network stack, so the macOS system proxy applies. The settings from before
        // are saved and put back afterwards (see network/macproxy.rs).
        match port {
            Some(p) if self.system_proxy.is_none() => {
                self.system_proxy = Some(crate::network::macproxy::SystemProxy::enable(p, &crate::network::macproxy::fallback_service())?);
            }
            Some(_) => {}
            None => {
                if let Some(mut sp) = self.system_proxy.take() {
                    sp.restore();
                }
            }
        }
        Ok(())
    }

    fn install_ca(&mut self, pem_path: &str) -> Result<String> {
        if !self.sim() {
            bail!(
                "install the CA on a physical iPhone via AirDrop/Settings → General → VPN & Device Management, then enable it in About → Certificate Trust Settings"
            );
        }
        self.simctl(&["keychain", &self.info.id.clone(), "add-root-cert", pem_path])?;
        let marker = crate::network::macproxy::ca_marker(&self.info.id);
        if let Some(d) = marker.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&marker, pem_path);
        Ok(format!("Installed graphene CA into simulator {} keychain.", self.info.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_a_companion_that_lost_its_simulator() {
        assert!(stale_companion(
            "idb ui tap 195 451 failed: The dtuhidd connection (com.apple.coredevice.feature.remote.hid.digitizer) has been invalidated; events sent on it would be discarded"
        ));
        assert!(stale_companion("Failed to connect to companion at address DomainSocketAddress(path='/tmp/idb/X_companion.sock')"));
        assert!(!stale_companion("idb ui tap failed: element not found"));
    }

    #[test]
    fn puts_back_only_the_apps_keychain_items() {
        assert_eq!(keychain::rows_of("x'; DROP TABLE genp; --"), None);
        let container = std::path::Path::new("/Users/me/Library/Developer/CoreSimulator/Devices/AAAA/data/Containers/Data/Application/B");
        assert_eq!(keychain::db(container), None, "no database there");
        if util::which("sqlite3").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("graphene-kc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("keychain-2-debug.db");
        let _ = std::fs::remove_file(&db);
        let sql = |q: &str| {
            let out = Command::new("sqlite3").arg(&db).arg(q).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        for t in ["genp", "inet", "cert", "keys"] {
            sql(&format!("CREATE TABLE {t}(rowid INTEGER PRIMARY KEY AUTOINCREMENT, data BLOB, agrp TEXT NOT NULL)"));
        }
        sql("INSERT INTO genp(data, agrp) VALUES (X'0102', 'TEAM1.com.example.shop'), (X'09', 'apple'), (X'03', 'com.example.shop')");
        let saved = keychain::save(&db, "com.example.shop").unwrap();
        // A flow signs out (its items go) and signs in again (a new one), while another app's item changes.
        sql("DELETE FROM genp WHERE agrp LIKE '%com.example.shop'; INSERT INTO genp(data, agrp) VALUES (X'FF', 'TEAM1.com.example.shop')");
        sql("UPDATE genp SET data = X'0A' WHERE agrp = 'apple'");
        keychain::restore(&db, "com.example.shop", &saved).unwrap();
        assert_eq!(
            sql("SELECT group_concat(rowid || ':' || hex(data) || ':' || agrp, ' ') FROM genp ORDER BY rowid"),
            "1:0102:TEAM1.com.example.shop 2:0A:apple 3:03:com.example.shop"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_idb() {
        let json = r#"[{"AXFrame":"{{0, 0}, {390, 844}}","AXUniqueId":null,"frame":{"y":0,"x":0,"width":390,"height":844},"AXLabel":"Demo","type":"Application","AXValue":null,"enabled":true},
        {"frame":{"y":300,"x":20,"width":350,"height":44},"AXLabel":"Sign in","AXUniqueId":"signin","type":"Button","AXValue":null,"enabled":true},
        {"frame":{"y":200,"x":20,"width":350,"height":44},"AXLabel":"Email","AXUniqueId":"email","type":"TextField","AXValue":"a@b.c","enabled":true}]"#;
        let els = parse_describe_all(json).unwrap();
        assert_eq!(els.len(), 3);
        assert_eq!(els[1].text, "Sign in");
        assert!(els[1].clickable);
        assert!(els[2].editable);
        assert_eq!(els[2].text, "a@b.c");
        assert_eq!(els[2].desc, "Email");
    }

    #[test]
    fn keyboard_keys_are_keys() {
        let json = r#"[{"frame":{"y":560,"x":5,"width":128,"height":54},"AXLabel":"1","type":"Button","traits":["PlaysSound","KeyboardKey"],"enabled":true},
        {"frame":{"y":300,"x":20,"width":350,"height":44},"AXLabel":"Done","type":"Button","traits":["Button"],"enabled":true}]"#;
        let els = parse_describe_all(json).unwrap();
        assert_eq!((els[0].class.as_str(), els[0].text.as_str(), els[0].clickable), ("Key", "1", true));
        assert_eq!(els[1].class, "Button");
    }
}
