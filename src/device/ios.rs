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

/// Where an app's own settings (UserDefaults) are in its data folder, or in a copy of that.
fn settings_file(data: &std::path::Path, app: &str) -> std::path::PathBuf {
    data.join("Library/Preferences").join(format!("{app}.plist"))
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
/// Where to allow the paste, when iOS asks whether the app may ("… would like to paste from “CoreSimulatorBridge”"): the
/// button that says so, and in another language the first one since iOS 27, and the last one before.
fn paste_question(els: &[Element], ios: u32) -> Option<(i32, i32)> {
    els.iter().find(|e| e.class == "StaticText" && e.text.contains("CoreSimulatorBridge"))?;
    let mut buttons = els.iter().filter(|e| e.class == "Button");
    let named = buttons.clone().find(|e| e.label().starts_with("Allow"));
    named.or_else(|| if ios >= 27 { buttons.next() } else { buttons.next_back() }).map(|e| e.bounds.center())
}

/// Until a paste that did nothing is tried once more.
const PASTE_AGAIN: std::time::Duration = std::time::Duration::from_millis(2500);

/// Has a field got another text? (That something else changed proves nothing: the keyboard may just be sliding in.)
/// Where no field is listed, anything new on the screen has to do.
fn was_pasted(was: &[Element], now: &[Element]) -> bool {
    let fields = was.iter().chain(now).any(|e| e.editable);
    let kept = |e: &&Element| if fields { e.editable } else { e.class != "Key" };
    let before: Vec<&str> = was.iter().filter(kept).map(|e| e.text.as_str()).collect();
    now.iter().filter(kept).any(|e| !e.text.is_empty() && !before.contains(&e.text.as_str()))
}

/// Does simctl say, asked for an app's folder, that there is no such app? (Its words for "no such file".)
fn not_installed(err: &str) -> bool {
    err.contains("NSPOSIXErrorDomain, code=2") || err.contains("No such file or directory")
}

/// Does idb have a key for it?
fn typed_by_key(c: char) -> bool {
    c == '\n' || matches!(c, ' '..='~')
}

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
        if let Ok(out) = util::lookup(Command::new("xcrun").args(["simctl", "list", "devices", "booted", "-j"])) {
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
        if let Ok(out) = util::lookup(idb_command().args(["list-targets", "--json"])) {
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
    /// The app process whose missing elements were looked into (see `enable_accessibility`).
    ax_checked: bool,
    /// The app's process that shows no elements, and since when.
    bare_since: Option<(u32, std::time::Instant)>,
    app_pid: Option<(String, u32)>,
    /// Started on first use; `Some(None)` once it could not start or died, so the CLI is used from then on.
    idb_server: Option<Option<IdbServer>>,
    /// Simulator: the app's console output (`print`, NSLog) from each launch, and its unified log streamed while
    /// the test runs, for leak checks. Reading the log afterwards (`log show`) takes ~20 s.
    console_files: Vec<std::path::PathBuf>,
    log_stream: Option<(std::process::Child, std::path::PathBuf)>,
    /// Data folders looked up, by app (a lookup costs a simctl call).
    containers: std::collections::HashMap<String, std::path::PathBuf>,
    /// What the next launch passes to the app.
    next_args: Vec<String>,
    /// When the screen was last read, if it had nothing on it.
    empty_at: Option<std::time::Instant>,
    /// The elements of the screen last read, with those of its bars, and what idb said of it.
    bars: Option<(String, std::time::Instant, Vec<Element>)>,
    /// The recording going on, and its file.
    film: Option<(std::process::Child, std::path::PathBuf)>,
}

/// Stop a `simctl spawn` so that it also stops what it runs in the simulator: killed outright it leaves that behind,
/// running for as long as the simulator does.
fn stop_gently(c: &mut std::process::Child) {
    end_with(c, "-TERM", 2);
}

/// Send a signal, and wait up to `secs` for the process to end before it is made to.
fn end_with(c: &mut std::process::Child, signal: &str, secs: u64) {
    let _ = Command::new("kill").args([signal, &c.id().to_string()]).output();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < until {
        if !matches!(c.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = c.kill();
    let _ = c.wait();
}

const LOG_STREAM: &str = "log stream --style compact --level debug --predicate process == ";

/// Log streams of earlier graphene runs on this simulator that were not stopped (a run that was killed, an older
/// version), from `ps -Ao pid,ppid,command`. This run holds the device, so none of them belongs to a running test.
fn leftover_streams(ps: &str, udid: &str) -> Vec<String> {
    let rows: Vec<(&str, &str, &str)> = ps
        .lines()
        .filter_map(|l| {
            let (pid, rest) = l.trim_start().split_once(' ')?;
            let (parent, command) = rest.trim_start().split_once(' ')?;
            Some((pid, parent, command.trim_start()))
        })
        .collect();
    let here = |pid: &str| rows.iter().any(|(p, _, c)| *p == pid && c.starts_with("launchd_sim") && c.contains(udid));
    let ours = |(_, parent, c): &&(&str, &str, &str)| {
        c.starts_with(LOG_STREAM) && here(parent) || c.contains(&format!("simctl spawn {udid} {LOG_STREAM}"))
    };
    rows.iter().filter(ours).map(|(pid, ..)| pid.to_string()).collect()
}

impl Drop for Ios {
    fn drop(&mut self) {
        let _ = self.stop_recording();
        if let Some((mut c, p)) = self.log_stream.take() {
            stop_gently(&mut c);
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
            next_args: vec![],
            empty_at: None,
            bars: None,
            film: None,
            info,
            size: None,
            shot_scale: None,
            crash_since: std::time::SystemTime::now(),
            reported: Default::default(),
            system_proxy: None,
            app_pid: None,
            ax_checked: false,
            bare_since: None,
            idb_server: None,
            console_files: vec![],
            log_stream: None,
            containers: Default::default(),
        })
    }

    /// An XCTest run on this simulator (Xcode UI tests, or a tool built on them) leaves accessibility switched off
    /// when it ends, and apps then expose no elements at all. Switch it on again; `false` when it was on.
    fn enable_accessibility(&self) -> bool {
        const DOMAIN: &str = "com.apple.Accessibility";
        const KEYS: [&str; 2] = ["AccessibilityEnabled", "ApplicationAccessibilityEnabled"];
        let spawn = |args: &[&str]| self.simctl(&[&["spawn", self.info.id.as_str()], args].concat()).unwrap_or_default();
        if KEYS.iter().all(|k| spawn(&["defaults", "read", DOMAIN, k]).trim() == "1") {
            return false;
        }
        for k in KEYS {
            spawn(&["defaults", "write", DOMAIN, k, "-bool", "true"]);
        }
        for n in ["com.apple.accessibility.cache.ax", "com.apple.accessibility.cache.app.ax"] {
            spawn(&["notifyutil", "-p", n]);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        true
    }

    /// Start streaming the app's unified log (simulator), once.
    fn start_log_stream(&mut self, app: &str) {
        if self.log_stream.is_some() {
            return;
        }
        let id = self.info.id.clone();
        // A new simulator's keyboard first shows a tutorial about sliding to type, which covers the keys: mark it as
        // seen, in the background.
        let udid = id.clone();
        std::thread::spawn(move || {
            let _ = Command::new("xcrun")
                .args(["simctl", "spawn", &udid, "defaults", "write", "com.apple.keyboard.preferences"])
                .args(["DidShowContinuousPathIntroduction", "-bool", "true"])
                .output();
            // (The same for typing in several languages.)
            let _ = Command::new("xcrun")
                .args(["simctl", "spawn", &udid, "defaults", "write", "com.apple.keyboard.preferences"])
                .args(["MultilingualKeyboardTip", "-int", "1"])
                .output();
        });
        if let Ok(ps) = util::run_str("ps", &["-Ao", "pid,ppid,command"]) {
            let old = leftover_streams(&ps, &id);
            if !old.is_empty() {
                let _ = Command::new("kill").arg("-TERM").args(&old).output();
            }
        }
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

    /// Put a text on the simulator's clipboard.
    fn clipboard(&self, text: &str) -> Result<()> {
        use std::io::Write;
        // (Without a language, the text would be read as something else than UTF-8.)
        let mut c = Command::new("xcrun")
            .args(["simctl", "pbcopy", &self.info.id])
            .env("LC_ALL", "en_US.UTF-8")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("failed to run xcrun simctl")?;
        if let Some(mut to) = c.stdin.take() {
            to.write_all(text.as_bytes())?;
        }
        if !c.wait()?.success() {
            bail!("{} it: the simulator's clipboard can't be written", super::CANT_TYPE);
        }
        Ok(())
    }

    /// Paste what is on the clipboard into the field that has the focus, and wait until it is in.
    fn paste(&mut self) -> Result<()> {
        let was = parse_describe_all(&self.idb(&["ui", "describe-all", "--json"])?)?;
        // (Only the long-lived idb process knows this command. It runs since the line before.)
        if !matches!(self.idb_server, Some(Some(_))) {
            bail!("idb's own Python was not found");
        }
        self.idb(&["graphene-paste"])?;
        let now = std::time::Instant::now;
        let major = self.info.os_version.split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let (mut again, mut until) = (Some(now() + PASTE_AGAIN), now() + 2 * PASTE_AGAIN);
        let (mut seen, mut tapped): (_, Option<std::time::Instant>) = (None, None);
        while now() < until {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let els = parse_describe_all(&self.idb(&["ui", "describe-all", "--json"])?)?;
            let question = paste_question(&els, major);
            if question.is_none() && was_pasted(&was, &els) {
                return Ok(());
            }
            // (While the question slides in, iOS takes no answer: it has to stand still, and is answered again if it stays.)
            if let Some((x, y)) = question.filter(|q| seen == Some(*q) && tapped.is_none_or(|t| t.elapsed().as_millis() > 1000)) {
                if tapped.is_none() {
                    until += std::time::Duration::from_secs(8);
                }
                self.tap(x, y)?;
                tapped = Some(now());
            }
            seen = question;
            // (Keys pressed while the keyboard still slides in can be lost.)
            if question.is_none() && tapped.is_none_or(|t| t.elapsed() > PASTE_AGAIN) && again.is_some_and(|at| now() >= at) {
                self.idb(&["graphene-paste"])?;
                again = None;
                until = until.max(now() + PASTE_AGAIN);
            }
        }
        if seen.is_some() {
            bail!("iOS asked whether the app may paste, and the question did not go away");
        }
        bail!("the text was pasted, but no field shows it")
    }

    /// Run the simulator's own `defaults`, which speaks to its preferences daemon.
    fn defaults(&self, verb: &str, args: &[&str]) -> bool {
        let mut a = vec!["spawn", &self.info.id, "defaults", verb];
        a.extend_from_slice(args);
        self.simctl(&a).is_ok()
    }

    /// Drop what the preferences daemon remembers of an app's settings. They are in the app's own folder, and the
    /// daemon knows them by their file (older simulators: by the app's name).
    fn forget_settings(&self, app: &str, data: &std::path::Path) {
        let own = settings_file(data, app);
        let mut files: Vec<_> = std::fs::read_dir(own.parent().unwrap_or(data))
            .map(|d| d.flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|x| x == "plist")).collect())
            .unwrap_or_default();
        if !files.contains(&own) {
            files.push(own);
        }
        let mut gone = false;
        for f in &files {
            gone |= self.defaults("delete", &[&f.to_string_lossy()]);
        }
        if !gone {
            self.defaults("delete", &[app]);
        }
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

/// The navigation bars and toolbars on the screen that say nothing of what is in them: iOS 27 leaves their buttons and
/// title out when asked for all elements.
fn empty_bars(json: &str, els: &[Element]) -> Vec<Rect> {
    let Ok(Value::Array(all)) = serde_json::from_str(json.trim()) else { return vec![] };
    let bar = |n: &Value| {
        let is = |k: &str| {
            n[k].as_str().is_some_and(|v| ["nav bar", "navigation bar", "toolbar", "tab bar"].contains(&v.to_lowercase().as_str()))
        };
        let f = |k: &str| n["frame"][k].as_f64().unwrap_or(0.0) as i32;
        let (x, y, w, h) = (f("x"), f("y"), f("width"), f("height"));
        (n["type"] == "Group" && (is("role_description") || is("AXLabel")) && w > 60 && (20..=200).contains(&h)).then_some(Rect {
            x1: x,
            y1: y,
            x2: x + w,
            y2: y + h,
        })
    };
    // What a bar has is listed right after it. (What lies in its place and is listed elsewhere is a list's row, which
    // shows through the bar.)
    let filled = |b: &Rect| {
        let after = els.iter().position(|e| e.class == "Group" && e.bounds == *b).map_or(0, |i| i + 1);
        els[after..].iter().find(|e| e.class != "Group").is_some_and(|e| in_bar(e, b))
    };
    all.iter().filter_map(bar).filter(|b| !filled(b)).collect()
}

fn in_bar(e: &Element, bar: &Rect) -> bool {
    let (x, y) = e.bounds.center();
    !matches!(e.class.as_str(), "Group" | "Application")
        && e.bounds.w() > 0
        && (bar.x1..bar.x2).contains(&x)
        && (bar.y1..bar.y2).contains(&y)
}

/// Add what is in the `empty_bars`, by asking what is at points along them.
fn fill_bars(json: &str, els: &mut Vec<Element>, mut ask: impl FnMut(i32, i32) -> Option<String>) {
    let listed = els.len();
    for bar in empty_bars(json, els) {
        // (Two bars can share a place: the first one's buttons are the second one's.)
        if els[listed..].iter().any(|e| in_bar(e, &bar)) {
            continue;
        }
        // A bar with a large title has its buttons in a row above it.
        let rows = if bar.h() > 76 { vec![bar.y1 + 26, bar.y2 - 26] } else { vec![bar.center().1] };
        for y in rows {
            let mut x = bar.x1 + 24;
            while x < bar.x2 {
                // (An idb that cannot tell will not for the next point either.)
                let Some(said) = ask(x, y) else { return };
                let at = parse_describe_all(&format!("[{}]", said.trim())).ok().and_then(|mut l| l.pop());
                match at.filter(|e| in_bar(e, &bar) && e.bounds.w() < bar.w()) {
                    Some(e) => {
                        x = e.bounds.x2.max(x) + 12;
                        if !els.iter().any(|o| o.bounds == e.bounds && o.class == e.class) {
                            els.push(e);
                        }
                    }
                    None => x += 34,
                }
            }
        }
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
        // (iOS 27 lists the clock, the signal and the battery too: not part of the app.)
        if n["traits"].as_array().is_some_and(|t| t.iter().any(|x| x == "StatusBarElement")) {
            continue;
        }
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
        // An activity indicator has no type or name of its own, only a value of "1".
        let updates = n["traits"].as_array().is_some_and(|t| t.iter().any(|x| x == "UpdatesFrequently"));
        let spinner = updates
            && matches!(ty.as_str(), "GenericElement" | "ActivityIndicator" | "ProgressIndicator" | "Other")
            && (10.0..=100.0).contains(&w)
            && (w - h).abs() < 4.0;
        let label = if spinner && s("AXLabel").is_empty() { "Loading".into() } else { s("AXLabel") };
        let value = if spinner { String::new() } else { s("AXValue") };
        let editable = matches!(ty.as_str(), "TextField" | "SecureTextField" | "SearchField" | "TextView");
        // The halves of a stepper and a compact date picker report as plain buttons.
        let stepper = ty == "Button" && [", Increment", ", Decrement"].iter().any(|x| label.ends_with(x));
        let date = ty == "Button" && label == "Date Picker";
        // StaticText exposes its content as the label; inputs expose it as the value.
        let (text, desc) = if ty == "StaticText" || ty == "Button" && value.is_empty() || stepper {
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
            checked: matches!(ty.as_str(), "CheckBox" | "Switch" | "Toggle" | "RadioButton").then(|| n["AXValue"].as_str() == Some("1")),
            selected: n["traits"].as_array().is_some_and(|t| t.iter().any(|x| x == "Selected")),
            scrollable: matches!(ty.as_str(), "ScrollView" | "Table" | "CollectionView"),
            class: if key {
                "Key".into()
            } else if spinner {
                "Spinner".into()
            } else if stepper {
                "Stepper".into()
            } else if date {
                "DatePicker".into()
            } else {
                ty
            },
            bounds: Rect { x1: x as i32, y1: y as i32, x2: (x + w) as i32, y2: (y + h) as i32 },
            focused: false,
            in_scroll: false,
            depth: 0,
            joins: 0,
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
        Key::Tab => "43",
        Key::Escape => "41",
        _ => "",
    }
}

impl Device for Ios {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn gone(&mut self) -> Option<String> {
        // (Asking after a physical iPhone takes several seconds.)
        let booted = self.sim().then(|| self.simctl(&["list", "devices", "booted"]).ok()).flatten()?;
        (!booted.contains(&self.info.id)).then(|| format!("the simulator {} was shut down in the middle of the test", self.info.name))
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
        // An app that shows nothing yet is busy starting, and answering takes it time: ask less often.
        if let Some(t) = self.empty_at.take() {
            std::thread::sleep(std::time::Duration::from_millis(250).saturating_sub(t.elapsed()));
        }
        let out = self.idb(&["ui", "describe-all", "--json"])?;
        let mut els = parse_describe_all(&out)?;
        if self.sim() && !empty_bars(&out, &els).is_empty() {
            // (Asking point by point takes a moment, so not again for a screen that is as it was.)
            match &self.bars {
                Some((of, at, with)) if *of == out && at.elapsed().as_secs() < 2 => els = with.clone(),
                _ => {
                    fill_bars(&out, &mut els, |x, y| self.idb(&["ui", "describe-point", &x.to_string(), &y.to_string()]).ok());
                    self.bars = Some((out, std::time::Instant::now(), els.clone()));
                }
            }
        }
        self.empty_at = (els.len() <= 1).then(std::time::Instant::now);
        // An app that goes on showing itself and nothing else (a starting one does for a moment): once per run, make
        // sure its elements are switched on.
        let pid = self.app_pid.as_ref().map(|(_, pid)| *pid);
        if els.len() <= 1 && self.sim() && pid.is_some() && !self.ax_checked {
            let since = match self.bare_since {
                Some((p, t)) if Some(p) == pid => t,
                _ => std::time::Instant::now(),
            };
            self.bare_since = pid.map(|p| (p, since));
            if since.elapsed() >= std::time::Duration::from_millis(1500) {
                self.ax_checked = true;
                if self.enable_accessibility() {
                    return parse_describe_all(&self.idb(&["ui", "describe-all", "--json"])?);
                }
            }
        }
        Ok(els)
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

    fn drag(&mut self, from: (i32, i32), to: (i32, i32)) -> Result<bool> {
        // Only the long-lived idb process knows this command (an idb too old for it answers with an error).
        if !matches!(self.idb_server, Some(Some(_))) {
            return Ok(false);
        }
        let p = [from.0, from.1, to.0, to.1].map(|v| v.to_string());
        Ok(self.idb(&["graphene-drag", &p[0], &p[1], &p[2], &p[3]]).is_ok())
    }

    fn swipe(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()> {
        let secs = format!("{:.2}", ms as f64 / 1000.0);
        self.idb(&["ui", "swipe", &from.0.to_string(), &from.1.to_string(), &to.0.to_string(), &to.1.to_string(), "--duration", &secs])
            .map(|_| ())
    }

    fn input_text(&mut self, text: &str) -> Result<()> {
        // (idb presses the keys of an American keyboard: it has none for "é" or "नमस्ते".)
        let Some(c) = text.chars().find(|c| !typed_by_key(*c)) else { return self.idb(&["ui", "text", text]).map(|_| ()) };
        if !self.sim() {
            bail!("{} \"{c}\" on a physical iPhone: use letters without accents, or test this on a simulator", super::CANT_TYPE);
        }
        // As a person does who has the text from somewhere else. What was on the simulator's clipboard is put back.
        let kept = self.simctl(&["pbpaste", &self.info.id.clone()]).unwrap_or_default();
        self.clipboard(text)?;
        let pasted = self.paste().with_context(|| format!("{} \"{c}\" on this simulator", super::CANT_TYPE));
        let _ = self.clipboard(&kept);
        pasted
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
            Key::Lock | Key::Power => self.idb(&["ui", "button", "LOCK"]).map(|_| ()),
            Key::VolumeUp | Key::VolumeDown | Key::Remote(_) => bail!("the key `{}` can't be pressed on iOS", key.name()),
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
            let missing =
                || super::NotRunning(format!("could not launch {app}: is it installed on this simulator, and is this its bundle id?"));
            if clear_state {
                self.data_container(app).map_err(|e| if not_installed(&format!("{e:#}")) { missing().into() } else { e })?;
                self.clear_data(app)?;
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
            let udid = self.info.id.clone();
            let mut cmd = vec!["launch", &out_arg, &err_arg, &udid, app];
            let args = std::mem::take(&mut self.next_args);
            cmd.extend(args.iter().map(String::as_str));
            let out = match self.simctl(&cmd) {
                Err(e) if e.to_string().contains("FBSOpenApplicationServiceErrorDomain, code=4") => {
                    return Err(missing().into());
                }
                r => r?,
            };
            self.app_pid = out.trim().rsplit(':').next().and_then(|p| p.trim().parse().ok()).map(|pid| (app.to_string(), pid));
            Ok(())
        } else {
            if clear_state {
                self.clear_data(app)?;
            }
            let args = std::mem::take(&mut self.next_args);
            let mut cmd = vec!["launch", app];
            cmd.extend(args.iter().map(String::as_str));
            self.idb(&cmd).map(|_| ())
        }
    }

    fn next_launch(&mut self, args: &[(String, super::Arg)]) {
        // `-name value` is what UserDefaults reads; a yes or no is looked for by its name.
        self.next_args = args
            .iter()
            .flat_map(|(k, v)| {
                let plain = matches!(v, super::Arg::Bool(_)) || k.starts_with('-');
                [if plain { k.clone() } else { format!("-{k}") }, v.to_string()]
            })
            .collect();
    }

    fn start_recording(&mut self, to: &std::path::Path) -> Result<()> {
        use std::io::BufRead;
        if !self.sim() {
            bail!("the screen of a physical iPhone can't be filmed");
        }
        let mut c = Command::new("xcrun")
            .args(["simctl", "io", &self.info.id, "recordVideo", "--codec=h264", "--force"])
            .arg(to)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("failed to run xcrun simctl")?;
        // It says when the first picture is in. (Read to the end, or it would stop at a full pipe.)
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(err) = c.stderr.take() {
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                    let _ = tx.send(line);
                }
            });
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut said = String::new();
        while let Ok(line) = rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            if line.contains("Recording started") {
                self.film = Some((c, to.to_path_buf()));
                return Ok(());
            }
            said.push_str(&line);
        }
        let _ = c.kill();
        let _ = c.wait();
        bail!("the recording did not start: {}", said.trim())
    }

    fn stop_recording(&mut self) -> Result<Vec<std::path::PathBuf>> {
        let Some((mut c, to)) = self.film.take() else { return Ok(vec![]) };
        // (As Ctrl+C: it finishes the file then.)
        end_with(&mut c, "-INT", 15);
        if !to.is_file() {
            bail!("the recording was not written to {}", to.display());
        }
        Ok(vec![to])
    }

    fn stop(&mut self, app: &str) -> Result<()> {
        if self.sim() {
            let _ = self.simctl(&["terminate", &self.info.id.clone(), app]);
            Ok(())
        } else {
            self.idb(&["terminate", app]).map(|_| ())
        }
    }

    fn clear_data(&mut self, app: &str) -> Result<()> {
        let Some(data) = self.data_container(app)? else {
            if !self.sim() {
                bail!("a physical iPhone can't clear an app's data: reinstall the app instead");
            }
            // (simctl answers "(null)" for an app that comes with iOS, such as Settings: its data is iOS's own.)
            bail!(
                "{app} has no data of its own on this simulator to clear (an app that comes with iOS keeps its data with \
                 the system), so it can't be opened fresh: open it without a fresh start"
            );
        };
        self.stop(app)?;
        // (Settings are cached by the simulator's preferences daemon: through it, or they come back.)
        self.forget_settings(app, &data);
        super::empty_dir(&data)?;
        Ok(())
    }

    fn clear_keychain(&mut self) -> Result<()> {
        if !self.sim() {
            bail!("the keychain of a physical iPhone can't be cleared");
        }
        self.simctl(&["keychain", &self.info.id.clone(), "reset"]).map(|_| ())
    }

    fn set_permission(&mut self, app: &str, name: &str, to: &str) -> Result<()> {
        if !self.sim() {
            bail!("permissions can't be set on a physical iPhone");
        }
        let verb = match to {
            "allow" | "always" | "inuse" | "limited" => "grant",
            "deny" => "revoke",
            "unset" => "reset",
            o => bail!("unknown permission value `{o}` (allow, deny, unset)"),
        };
        let service = match name {
            "all" => "all",
            "location" if to == "always" => "location-always",
            "location" => "location",
            "medialibrary" => "media-library",
            // simctl has no say over these: the app asks, and the flow answers.
            "notifications" | "bluetooth" | "health" | "homekit" | "speech" | "usertracking" | "camera" => return Ok(()),
            n => n,
        };
        self.simctl(&["privacy", &self.info.id.clone(), verb, service, app]).map(|_| ())
    }

    fn set_location(&mut self, lat: &str, lon: &str) -> Result<()> {
        let at = format!("{lat},{lon}");
        if self.sim() {
            self.simctl(&["location", &self.info.id.clone(), "set", &at]).map(|_| ())
        } else {
            self.idb(&["set-location", lat, lon]).map(|_| ())
        }
    }

    fn add_media(&mut self, file: &std::path::Path) -> Result<()> {
        let f = file.to_string_lossy().to_string();
        if self.sim() {
            self.simctl(&["addmedia", &self.info.id.clone(), &f]).map(|_| ())
        } else {
            self.idb(&["add-media", &f]).map(|_| ())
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
        let kept = settings_file(&data, app).to_string_lossy().to_string();
        if !self.defaults("export", &[&kept, &prefs.to_string_lossy()]) && !self.defaults("export", &[app, &prefs.to_string_lossy()]) {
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
        self.forget_settings(app, &data);
        super::empty_dir(&data)?;
        super::copy_tree(from, &data).with_context(|| format!("restoring {}", data.display()))?;
        let id = self.info.id.clone();
        let kept = settings_file(&data, app).to_string_lossy().to_string();
        if let Some(prefs) = [prefs_file(from), settings_file(from, app)].iter().find(|p| p.is_file()) {
            if !self.defaults("import", &[&kept, &prefs.to_string_lossy()]) {
                self.simctl(&["spawn", &id, "defaults", "import", app, &prefs.to_string_lossy()])?;
            }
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

    fn uncaptured_peers(&mut self, app: &str, port: u16) -> Vec<(String, bool)> {
        let Some((_, pid)) = self.app_pid.as_ref().filter(|(a, _)| self.sim() && a == app) else { return vec![] };
        let out = Command::new("lsof").args(["-a", "-nP", "-iTCP", "-sTCP:ESTABLISHED", "-Fn", "-p", &pid.to_string()]).output();
        out.map(|o| direct_peers(&String::from_utf8_lossy(&o.stdout), port)).unwrap_or_default()
    }

    fn in_foreground(&mut self, _app: &str) -> Result<Option<bool>> {
        Ok(None)
    }

    fn memory_mb(&mut self, app: &str) -> Result<Option<f64>> {
        let Some((_, pid)) = self.app_pid.as_ref().filter(|(a, _)| a == app) else { return Ok(None) };
        let out = util::run_str("ps", &["-o", "rss=", "-p", &pid.to_string()]).unwrap_or_default();
        // (A process that has only just been started has next to nothing in memory yet: no measure of the app.)
        Ok(out.trim().parse::<f64>().ok().map(|kb| kb / 1024.0).filter(|mb| *mb >= 20.0))
    }

    fn app_logs(&mut self, _app: &str, _since_ms: u64) -> Result<String> {
        let mut text = String::new();
        if let Some((c, p)) = &mut self.log_stream {
            // Give the stream a moment to write the last lines.
            std::thread::sleep(std::time::Duration::from_millis(300));
            stop_gently(c);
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
        let Some(home) = util::home_dir() else { return Ok(vec![]) };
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
            if let Some(report) = parse_ips(&body) {
                v.push(report);
                continue;
            }
            let summary = body
                .lines()
                .find(|l| l.contains("\"type\"") && l.contains("EXC_") || l.starts_with("Exception Type:"))
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|| format!("App crashed (report {name})"));
            v.push(CrashReport { kind: "crash".into(), summary, details: util::truncate(&body, 6000), at_ms: None });
        }
        Ok(v)
    }

    fn set_proxy(&mut self, port: Option<u16>, service: &str) -> Result<()> {
        // Simulators share the Mac's network stack, so the macOS system proxy applies. The settings from before
        // are saved and put back afterwards (see network/macproxy.rs).
        match port {
            Some(p) if self.system_proxy.is_none() => {
                self.system_proxy = Some(crate::network::macproxy::SystemProxy::enable(p, service)?);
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

/// The far ends in `lsof -Fn` lines (`n10.0.0.2:5123->93.184.216.34:443`), without the proxy's, each with whether it
/// is an address of this computer.
fn direct_peers(lsof: &str, proxy_port: u16) -> Vec<(String, bool)> {
    let mut peers: Vec<(String, bool)> = lsof
        .lines()
        .filter_map(|l| l.strip_prefix('n')?.split_once("->"))
        .filter(|(_, to)| *to != format!("127.0.0.1:{proxy_port}"))
        .map(|(from, to)| {
            let host = |a: &str| a.rsplit_once(':').map_or(a, |(h, _)| h).to_string();
            (to.to_string(), host(from) == host(to))
        })
        .collect();
    peers.sort();
    peers.dedup();
    peers
}

/// An iOS crash report (`.ips`: a line of JSON, then a JSON document) as a person would want it: what happened and
/// where in the app, then the crashed thread's stack.
fn parse_ips(text: &str) -> Option<CrashReport> {
    let (_, body) = text.split_once('\n')?;
    let b: serde_json::Value = serde_json::from_str(body).ok()?;
    let exc = &b["exception"];
    let kind = exc["type"].as_str()?;
    let signal = exc["signal"].as_str().map(|s| format!(" ({s})")).unwrap_or_default();
    // What the app said as it stopped: an NSException's reason, or a Swift runtime message.
    let reason = b["exceptionReason"]["composed_message"].as_str().map(str::to_string).or_else(|| {
        let msgs = b["asi"].as_object()?.values().filter_map(|v| v.as_array()).flatten();
        msgs.filter_map(|m| m.as_str()).map(str::trim).find(|m| !m.is_empty()).map(str::to_string)
    });
    let images = b["usedImages"].as_array();
    let app = b["procName"].as_str().unwrap_or("");
    let frames: Vec<(String, String)> = b["threads"][b["faultingThread"].as_u64().unwrap_or(0) as usize]["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let image = f["imageIndex"].as_u64().and_then(|i| images?.get(i as usize)?["name"].as_str()).unwrap_or("?").to_string();
            // "closure #1 in closure #8 in Home.body.getter" → "Home.body.getter"
            let symbol = f["symbol"].as_str().unwrap_or("?").rsplit(" in ").next().unwrap_or("?");
            let place = match (f["sourceFile"].as_str(), f["sourceLine"].as_u64()) {
                (Some(file), Some(line)) => format!("{symbol} ({file}:{line})"),
                _ => symbol.to_string(),
            };
            (image, place)
        })
        .collect();
    let mut summary = format!("{kind}{signal}");
    if let Some((_, place)) = frames.iter().find(|(image, _)| image == app) {
        summary.push_str(&format!(" in {place}"));
    }
    if let Some(r) = &reason {
        summary.push_str(&format!(": {}", util::short(r, 200)));
    }
    let stack: Vec<String> = frames.iter().take(30).enumerate().map(|(i, (image, place))| format!("{i:>2}  {image}  {place}")).collect();
    let at_ms = b["captureTime"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S%.f %z").ok())
        .and_then(|t| u64::try_from(t.timestamp_millis()).ok());
    Some(CrashReport { kind: "crash".into(), details: format!("{summary}\n\nCrashed thread:\n{}", stack.join("\n")), summary, at_ms })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_is_done_when_a_field_shows_it_and_not_when_the_keyboard_comes() {
        let field = |text: &str| Element { text: text.into(), editable: true, class: "TextField".into(), ..Default::default() };
        let other = |class: &str, text: &str| Element { text: text.into(), class: class.into(), ..Default::default() };
        let was = [field("Your name"), field("Password")];
        let keyboard = [field("Your name"), field("Password"), other("Key", "q"), other("Button", "shift")];
        assert!(!was_pasted(&was, &was) && !was_pasted(&was, &keyboard));
        // The question has just gone, and the app is not back yet.
        assert!(!was_pasted(&was, &[other("Application", " ")]));
        assert!(was_pasted(&was, &[field("Zoë"), field("Password")]));
        // A web page, of which no field is listed.
        assert!(!was_pasted(&[], &[other("Key", "q")]) && was_pasted(&[], &[other("StaticText", "Zoë")]));
    }

    #[test]
    fn finds_log_streams_left_on_this_simulator() {
        let ps = "  PID  PPID COMMAND
   10     1 launchd_sim /x/CoreSimulator/Devices/AAAA/data/launchd.plist
   20     1 launchd_sim /x/CoreSimulator/Devices/BBBB/data/launchd.plist
   31    10 log stream --style compact --level debug --predicate process == \"Shop\"
   32    20 log stream --style compact --level debug --predicate process == \"Shop\"
   33    10 log stream --level info
   34     1 /x/simctl spawn AAAA log stream --style compact --level debug --predicate process == \"Shop\"
";
        assert_eq!(leftover_streams(ps, "AAAA"), ["31", "34"]);
    }

    #[test]
    fn finds_connections_that_bypass_the_proxy() {
        let out = "p1\nn127.0.0.1:5001->127.0.0.1:8899\nn10.0.0.2:5002->10.0.0.2:8080\nn10.0.0.2:5003->203.0.113.9:443\n";
        assert_eq!(super::direct_peers(out, 8899), [("10.0.0.2:8080".to_string(), true), ("203.0.113.9:443".to_string(), false)]);
    }

    #[test]
    fn a_switch_is_touched_at_its_end() {
        let json = r#"[{"type":"CheckBox","AXLabel":"Alerts","AXValue":"0","frame":{"x":16,"y":150,"width":370,"height":52}},
            {"type":"CheckBox","AXLabel":"Sound","AXValue":"1","frame":{"x":300,"y":150,"width":60,"height":30}},
            {"type":"Button","AXLabel":"Save","frame":{"x":16,"y":300,"width":370,"height":52}}]"#;
        let at: Vec<(i32, i32)> = super::parse_describe_all(json).unwrap().iter().map(|e| e.touch_point()).collect();
        assert_eq!(at, [(351, 176), (330, 165), (201, 326)]);
    }

    #[test]
    fn names_the_spinner_ios_leaves_nameless() {
        let json = r#"[{"type":"GenericElement","AXLabel":null,"AXValue":"1","enabled":true,"traits":["UpdatesFrequently"],
            "frame":{"x":191,"y":468,"width":20,"height":20}}]"#;
        let els = super::parse_describe_all(json).unwrap();
        assert!(els[0].is_spinner());
        assert_eq!(els[0].label(), "Loading");
    }

    #[test]
    fn reads_an_ios_crash_report() {
        let text = concat!(
            "{\"app_name\":\"Shop\",\"bug_type\":\"309\"}\n",
            r#"{"captureTime":"2026-01-02 10:00:05.5000 +0530","procName":"Shop","faultingThread":0,
              "exception":{"type":"EXC_BREAKPOINT","signal":"SIGTRAP"},
              "asi":{"libswiftCore.dylib":["Shop/Cart.swift:12: Fatal error: Index out of range\n"]},
              "threads":[{"frames":[{"imageIndex":1,"symbol":"_assertionFailure"},
                {"imageIndex":0,"symbol":"closure #1 in closure #2 in CartView.body.getter","sourceFile":"Cart.swift","sourceLine":12}]}],
              "usedImages":[{"name":"Shop"},{"name":"libswiftCore.dylib"}]}"#
        );
        let r = super::parse_ips(text).unwrap();
        assert_eq!(
            r.summary,
            "EXC_BREAKPOINT (SIGTRAP) in CartView.body.getter (Cart.swift:12): Shop/Cart.swift:12: Fatal error: Index out of range"
        );
        assert!(r.details.contains(" 1  Shop  CartView.body.getter (Cart.swift:12)"), "{}", r.details);
        assert_eq!(r.at_ms, Some(1_767_328_205_500));
        assert!(super::parse_ips("Exception Type: EXC_CRASH").is_none());
    }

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
    fn the_status_bar_is_not_the_app() {
        let json = r#"[{"frame":{"x":0,"y":0,"width":402,"height":874},"AXLabel":" ","type":"Application","traits":["None"]},
        {"frame":{"x":50,"y":21,"width":48,"height":21},"AXLabel":"10:50","type":"StaticText","traits":["StaticText","StatusBarElement"]}]"#;
        assert_eq!(parse_describe_all(json).unwrap().len(), 1);
    }

    #[test]
    fn keyboard_keys_are_keys() {
        let json = r#"[{"frame":{"y":560,"x":5,"width":128,"height":54},"AXLabel":"1","type":"Button","traits":["PlaysSound","KeyboardKey"],"enabled":true},
        {"frame":{"y":300,"x":20,"width":350,"height":44},"AXLabel":"Done","type":"Button","traits":["Button"],"enabled":true}]"#;
        let els = parse_describe_all(json).unwrap();
        assert_eq!((els[0].class.as_str(), els[0].text.as_str(), els[0].clickable), ("Key", "1", true));
        assert_eq!(els[1].class, "Button");
    }

    #[test]
    fn letters_no_key_has_are_not_sent_as_keys() {
        assert!("Hello, it's 3 < 4 ~ \"yes\"\n".chars().all(typed_by_key));
        for c in ['é', '’', 'न', '😀', '\t'] {
            assert!(!typed_by_key(c), "{c}");
        }
    }

    #[test]
    fn the_question_whether_an_app_may_paste_is_answered_in_any_language() {
        let node = |ty: &str, label: &str, y: i32| serde_json::json!({ "type": ty, "AXLabel": label, "enabled": true, "frame": { "x": 57, "y": y, "width": 288, "height": 48 } });
        let asked = |text: &str, buttons: [&str; 2], ios: u32| {
            let all = [node("StaticText", text, 341), node("Button", buttons[0], 464), node("Button", buttons[1], 520)];
            paste_question(&parse_describe_all(&Value::Array(all.to_vec()).to_string()).unwrap(), ios).map(|(_, y)| y)
        };
        let german = "„Shop“ möchte aus „CoreSimulatorBridge“ einsetzen";
        assert_eq!(asked(german, ["Nicht erlauben", "Einsetzen erlauben"], 26), Some(544));
        assert_eq!(asked(german, ["Einsetzen erlauben", "Nicht erlauben"], 27), Some(488));
        let english = "“Shop” would like to paste from “CoreSimulatorBridge”";
        for ios in [18, 26, 27] {
            assert_eq!(asked(english, ["Don’t Allow Paste", "Allow Paste"], ios), Some(544));
            assert_eq!(asked(english, ["Allow Paste", "Don’t Allow Paste"], ios), Some(488));
        }
        assert_eq!(asked("„Shop“ möchte deinen Standort verwenden", ["Nein", "Ja"], 27), None);
    }

    #[test]
    fn buttons_a_bar_keeps_to_itself_are_asked_for() {
        let node = |ty: &str, label: &str, role: &str, f: [i32; 4]| {
            serde_json::json!({ "type": ty, "AXLabel": label, "role_description": role, "enabled": true, "traits": [],
                "frame": { "x": f[0], "y": f[1], "width": f[2], "height": f[3] } })
        };
        let screen = |more: Vec<Value>| {
            let mut all = vec![
                node("Application", "Notes", "application", [0, 0, 402, 874]),
                node("Group", "", "Nav bar", [0, 78, 402, 54]),
                node("Group", "", "Group", [0, 62, 402, 812]),
                node("Group", "Toolbar", "Group", [0, 83, 402, 48]),
            ];
            all.extend(more);
            Value::Array(all).to_string()
        };
        let inside = [
            node("Button", "close", "button", [20, 82, 36, 36]),
            node("Heading", "New note", "heading", [149, 89, 103, 20]),
            node("Button", "Done", "button", [346, 82, 36, 36]),
        ];
        let json = screen(vec![]);
        let mut els = parse_describe_all(&json).unwrap();
        let mut asked = 0;
        fill_bars(&json, &mut els, |x, _| {
            asked += 1;
            let hit = inside.iter().find(|n| {
                (n["frame"]["x"].as_i64().unwrap()..).contains(&(x as i64))
                    && n["frame"]["x"].as_i64().unwrap() + n["frame"]["width"].as_i64().unwrap() > x as i64
            });
            Some(hit.cloned().unwrap_or_else(|| node("Group", "", "Group", [0, 62, 402, 812])).to_string())
        });
        let found: Vec<String> = els.iter().skip(4).map(|e| e.label()).collect();
        assert_eq!(found, ["close", "New note", "Done"]);
        assert!(asked <= 11, "{asked}");
        // A row that passes under the glass of a bar is not the bar's: its tabs are still asked for.
        let row = |label: &str, y: i32| node("StaticText", label, "text", [20, y, 200, 20]);
        let all = [node("Group", "", "Group", [0, 62, 402, 812]), row("Door mat", 700), row("$31", 810), row("Tea towel", 850)];
        let json = Value::Array(all.into_iter().chain([node("Group", "Tab Bar", "Tab bar", [0, 791, 402, 83])]).collect()).to_string();
        let mut els = parse_describe_all(&json).unwrap();
        fill_bars(&json, &mut els, |x, _| {
            let n = (x - 1) / 134;
            Some(node("RadioButton", ["Shop", "Cart", "Settings"][n as usize], "tab", [n * 134 + 10, 795, 110, 54]).to_string())
        });
        let found: Vec<String> = els.iter().skip(5).map(|e| e.label()).collect();
        assert_eq!(found, ["Shop", "Cart", "Settings"]);
        // A bar that lists its buttons is left alone.
        let json = screen(vec![inside[2].clone()]);
        assert!(empty_bars(&json, &parse_describe_all(&json).unwrap()).is_empty());
    }
}
