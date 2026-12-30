//! Android driver built on `adb`. Nothing is installed on the device: screen reads go through a small helper that
//! is pushed to `/data/local/tmp` and runs only while a session does (see android-helper/), with
//! `uiautomator dump` as the fallback.

use anyhow::{Context, Result, bail};
use std::process::Command;

use super::{CrashReport, Device, DeviceInfo, Element, Key, Platform, Rect, Setting};
use crate::util;

/// adb: on PATH, else in the Android SDK (ANDROID_HOME, ANDROID_SDK_ROOT, or where Android Studio puts it on
/// macOS, Linux and Windows).
fn adb_bin() -> String {
    if util::which("adb").is_some() {
        return "adb".into();
    }
    sdk_dirs()
        .into_iter()
        .flat_map(|sdk| util::exe_names("adb").into_iter().map(move |n| sdk.join("platform-tools").join(n)))
        .find(|p| p.is_file())
        .map_or_else(|| "adb".into(), |p| p.to_string_lossy().into())
}

/// Where the Android SDK may be, most specific first.
fn sdk_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> =
        ["ANDROID_HOME", "ANDROID_SDK_ROOT"].iter().filter_map(std::env::var_os).map(std::path::PathBuf::from).collect();
    if let Some(home) = util::home_dir() {
        dirs.push(home.join("Library/Android/sdk")); // macOS
        dirs.push(home.join("Android/Sdk")); // Linux
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(std::path::PathBuf::from(local).join("Android").join("Sdk")); // Windows
    }
    dirs
}

pub fn available() -> bool {
    Command::new(adb_bin()).arg("version").output().map(|o| o.status.success()).unwrap_or(false)
}

pub fn list() -> Result<Vec<DeviceInfo>> {
    if !available() {
        return Ok(vec![]);
    }
    let adb = adb_bin();
    let out = util::lookup(Command::new(&adb).arg("devices"))?;
    let mut v = vec![];
    for line in out.lines().skip(1) {
        let mut parts = line.split_whitespace();
        let (Some(serial), Some(state)) = (parts.next(), parts.next()) else { continue };
        if state != "device" {
            continue;
        }
        let prop = |name: &str| {
            util::lookup(Command::new(&adb).args(["-s", serial, "shell", "getprop", name]))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        };
        let model = prop("ro.product.model");
        let release = prop("ro.build.version.release");
        let kind = if serial.starts_with("emulator-") || prop("ro.kernel.qemu") == "1" { "emulator" } else { "physical" };
        v.push(DeviceInfo {
            id: serial.to_string(),
            platform: Platform::Android,
            name: if model.is_empty() { serial.to_string() } else { model },
            os_version: format!("Android {release}"),
            kind: kind.into(),
        });
    }
    Ok(v)
}

/// On-device hierarchy server (see android-helper/HierarchyServer.java), prebuilt with android-helper/build.sh.
const HIERARCHY_JAR: &[u8] = include_bytes!("android-helper/graphene-hierarchy.jar");
const HIERARCHY_CLASS: &str = "dev.graphene.HierarchyServer";

/// A long-lived UiAutomation connection on the device that dumps the hierarchy on request: ~10-100 ms a read
/// instead of ~2.5 s for `uiautomator dump` (a new process that also waits a second for the UI to be idle).
struct HierarchyServer {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<String>,
}

impl HierarchyServer {
    fn start(adb: &str, serial: &str) -> Option<Self> {
        use std::io::BufRead;
        if std::env::var("GRAPHENE_HIERARCHY_SERVER").is_ok_and(|v| v == "0") {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(HIERARCHY_JAR, &mut h);
        let remote = format!("/data/local/tmp/graphene-hierarchy-{:016x}.jar", std::hash::Hasher::finish(&h));
        let adb_cmd = || {
            let mut c = Command::new(adb);
            c.arg("-s").arg(serial);
            c
        };
        // Only one UiAutomation connection can exist: stop a server left by another graphene run.
        let present = adb_cmd()
            // (Kept writable by adb's user alone, as the jar runs as that user.)
            .args(["shell", &format!("pkill -f '[d]ev.graphene.HierarchyServer'; chmod 644 {remote} && ls {remote}")])
            .output()
            .is_ok_and(|o| o.status.success());
        if !present {
            // In a folder of its own that no one else can open, so the jar that runs on the device is this one.
            let dir = crate::util::private_dir("graphene-hierarchy").ok()?;
            let local = dir.join("graphene-hierarchy.jar");
            let pushed = std::fs::write(&local, HIERARCHY_JAR).is_ok()
                && adb_cmd().arg("push").arg(&local).arg(&remote).output().is_ok_and(|o| o.status.success())
                && adb_cmd().args(["shell", &format!("chmod 644 {remote}")]).output().is_ok_and(|o| o.status.success());
            let _ = std::fs::remove_dir_all(&dir);
            if !pushed {
                return None;
            }
        }
        let mut child = adb_cmd()
            .arg("shell")
            .arg(format!("CLASSPATH=/system/framework/uiautomator.jar:{remote} exec app_process /system/bin {HIERARCHY_CLASS}"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let (stdin, out) = (child.stdin.take(), child.stdout.take()?);
        // Read on a thread, so a device that stops answering cannot hang a test.
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut server = Self { child, stdin, lines };
        match server.lines.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(l) if l.trim() == "READY" => Some(server),
            _ => {
                server.stop();
                None
            }
        }
    }

    /// One dump: `Ok(xml)`, `Err(Some(msg))` when the device answered with an error, `Err(None)` when the server
    /// itself failed (then it must not be used again).
    fn dump(&mut self) -> std::result::Result<String, Option<String>> {
        let line = self.ask("dump")?;
        if line.starts_with("<?xml") { Ok(line) } else { Err(None) }
    }

    /// Send one command and wait for its answer (see the protocol in HierarchyServer.java).
    fn ask(&mut self, command: &str) -> std::result::Result<String, Option<String>> {
        use std::io::Write;
        let stdin = self.stdin.as_mut().ok_or(None)?;
        stdin.write_all(format!("{command}\n").as_bytes()).and_then(|_| stdin.flush()).map_err(|_| None)?;
        // A frozen app keeps the read waiting until it answers again: as long as the server runs, that is no failure.
        let line = self.lines.recv_timeout(std::time::Duration::from_secs(60)).map_err(|_| None)?;
        match line.strip_prefix("ERR ") {
            Some(msg) => Err(Some(msg.to_string())),
            None => Ok(line),
        }
    }

    /// Stopping the local `adb shell` ends the server on the device, which releases UiAutomation.
    fn stop(&mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for HierarchyServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where recordings are kept on the device until they are fetched.
const FILMS: &str = "/sdcard/graphene-recording";

/// A launch argument as `am start` takes it.
fn extra(name: &str, v: &super::Arg) -> String {
    use super::Arg;
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let kind = match v {
        Arg::Text(_) => "--es",
        Arg::Bool(_) => "--ez",
        Arg::Int(n) if i32::try_from(*n).is_ok() => "--ei",
        Arg::Int(_) => "--el",
        Arg::Real(_) => "--ed",
    };
    format!(" {kind} {} {}", q(name), q(&v.to_string()))
}

pub struct Android {
    /// What the next launch passes to the app, as options of `am start`.
    next_args: String,
    /// The recording going on, and the file it is for.
    film: Option<(std::process::Child, std::path::PathBuf)>,
    info: DeviceInfo,
    adb: String,
    size: Option<(i32, i32)>,
    density: Option<f32>,
    proxy_port: Option<u16>,
    anr_seen: usize,
    /// `None` until first used; `Some(None)` when it is unavailable and `uiautomator dump` is used instead.
    hierarchy_server: Option<Option<HierarchyServer>>,
    /// How often the hierarchy server stopped answering in this run.
    server_lost: u8,
    /// What opens each app, looked up once.
    launchers: std::collections::HashMap<String, String>,
    /// The app's process id and the window with the focus, read along with the crash logs: (when, app, pid, focus).
    peek: Option<(std::time::Instant, String, String, String)>,
    /// Every process id the app had during the test, to pick its lines out of logcat.
    pids: std::collections::BTreeSet<String>,
}

impl Android {
    pub fn new(info: DeviceInfo) -> Result<Self> {
        Ok(Self {
            next_args: String::new(),
            film: None,
            info,
            adb: adb_bin(),
            size: None,
            density: None,
            proxy_port: None,
            anr_seen: 0,
            hierarchy_server: None,
            server_lost: 0,
            launchers: Default::default(),
            peek: None,
            pids: Default::default(),
        })
    }

    /// A touch or text through the on-device helper. `false` when it isn't there or didn't take it: use `input`.
    fn helper(&mut self, command: &str) -> Result<bool> {
        let t0 = std::time::Instant::now();
        let (adb, serial) = (self.adb.clone(), self.info.id.clone());
        let server = self.hierarchy_server.get_or_insert_with(|| HierarchyServer::start(&adb, &serial));
        match server.as_mut().map(|s| s.ask(command)) {
            Some(Ok(answer)) => Ok(answer == "OK"),
            Some(Err(None)) => {
                self.hierarchy_server = None;
                // (It may well have been taken in: sent again, it could press a button twice.)
                if t0.elapsed() > std::time::Duration::from_secs(30) {
                    bail!("the device did not answer after being touched");
                }
                Ok(false)
            }
            Some(Err(Some(_))) | None => Ok(false),
        }
    }

    /// What was read of `app` along with its crash logs, if that was just now: its process id and the focus.
    fn just_read(&self, app: &str) -> Option<(&str, &str)> {
        let fresh = |t: &std::time::Instant| t.elapsed() < std::time::Duration::from_millis(150);
        self.peek.as_ref().filter(|(t, a, ..)| a == app && fresh(t)).map(|(_, _, pid, focus)| (pid.as_str(), focus.as_str()))
    }

    fn note_pid(&mut self, app: &str) -> Option<String> {
        let app = package(app).ok()?;
        let pid = self.shell(&format!("pidof {app} || true")).ok()?.split_whitespace().next()?.to_string();
        self.pids.insert(pid.clone());
        Some(pid)
    }

    /// The hierarchy XML from the on-device server, or `None` to fall back to `uiautomator dump`.
    fn server_xml(&mut self) -> Option<Result<String>> {
        let (adb, serial) = (self.adb.clone(), self.info.id.clone());
        let server = self.hierarchy_server.get_or_insert_with(|| HierarchyServer::start(&adb, &serial)).as_mut()?;
        match server.dump() {
            Ok(xml) => Some(Ok(xml)),
            Err(Some(msg)) => Some(Err(anyhow::anyhow!("reading the screen failed: {msg}"))),
            Err(None) => {
                // Gone (device restarted, another UiAutomation client took over, …): start it again, a few times, as
                // `uiautomator dump` is many times slower.
                self.hierarchy_server = None;
                self.server_lost += 1;
                if self.server_lost > 3 {
                    self.hierarchy_server = Some(None);
                    return None;
                }
                self.server_xml()
            }
        }
    }

    fn raw(&self, args: &[&str]) -> Result<Vec<u8>> {
        // (A phone that hangs would keep the run for ever. Files can be large.)
        let long = matches!(args.first(), Some(&("install" | "push" | "pull" | "exec-out")));
        let limit = std::time::Duration::from_secs(if long { 900 } else { 120 });
        let out =
            util::output_within(Command::new(&self.adb).arg("-s").arg(&self.info.id).args(args), limit).context("failed to run adb")?;
        if !out.status.success() {
            bail!("adb {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

    /// Run an adb command with `input` on its stdin.
    fn raw_in(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        use std::io::Write;
        let mut child = Command::new(&self.adb)
            .arg("-s")
            .arg(&self.info.id)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("failed to run adb")?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        let data = input.to_vec();
        let writer = std::thread::spawn(move || stdin.write_all(&data));
        let out = child.wait_with_output()?;
        let _ = writer.join();
        if !out.status.success() {
            bail!("adb {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

    /// The app's own data folders (`files`, `shared_prefs`, `databases`…), when its build allows `run-as` (debug
    /// builds). Caches and the native-library link are left out.
    fn data_dirs(&self, app: &str) -> Result<Option<Vec<String>>> {
        let app = package(app)?;
        let probe = self.shell(&format!("run-as {app} ls -a /data/data/{app} 2>&1; echo graphene-rc=$?"))?;
        if !probe.contains("graphene-rc=0") {
            return Ok(None);
        }
        Ok(Some(
            probe
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("graphene-rc="))
                .filter(|l| !matches!(*l, "." | ".." | "lib" | "cache" | "code_cache"))
                // The app names these folders itself; a name that is not plain could break out of the shell line.
                .filter(|l| plain_word(l))
                .map(str::to_string)
                .collect(),
        ))
    }

    fn shell(&self, cmd: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.raw(&["shell", cmd])?).to_string())
    }

    fn dump_xml(&self) -> Result<String> {
        let mut last_err = String::new();
        for _ in 0..3 {
            // Fast path: stream the dump straight to stdout.
            if let Ok(bytes) = self.raw(&["exec-out", "uiautomator", "dump", "--compressed", "/dev/tty"]) {
                let s = String::from_utf8_lossy(&bytes);
                if let (Some(a), Some(b)) = (s.find("<?xml"), s.rfind("</hierarchy>")) {
                    return Ok(s[a..b + "</hierarchy>".len()].to_string());
                }
                last_err = s.trim().to_string();
            }
            // Fallback: dump to a file and read it back.
            if self.shell("uiautomator dump /sdcard/graphene_dump.xml").is_ok() {
                let bytes = self.raw(&["exec-out", "cat", "/sdcard/graphene_dump.xml"])?;
                let s = String::from_utf8_lossy(&bytes).to_string();
                if s.contains("<hierarchy") {
                    return Ok(s);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        bail!("uiautomator dump failed (screen may be animating continuously): {last_err}")
    }
}

/// Total memory from `dumpsys meminfo <package>`, in KB.
fn parse_meminfo_kb(out: &str) -> Option<f64> {
    for l in out.lines() {
        let t = l.trim();
        if let Some(rest) = t.strip_prefix("TOTAL PSS:").or_else(|| t.strip_prefix("TOTAL:")) {
            return rest.split_whitespace().next()?.parse().ok();
        }
        if t.starts_with("TOTAL ") {
            return t.split_whitespace().nth(1)?.parse().ok();
        }
    }
    None
}

/// The app's visible window from `dumpsys window windows`: does it carry FLAG_SECURE?
/// An Android package name (`com.example.shop`): dot-separated parts of letters, digits and `_`, each starting with a
/// letter. Package names go into adb shell lines, so nothing else is let through.
pub fn is_package(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id.split('.').all(|part| {
            part.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

fn package(app: &str) -> Result<&str> {
    if is_package(app) {
        Ok(app)
    } else {
        bail!("`{app}` is not an Android package name (such as com.example.shop: letters, digits, `_` and dots)")
    }
}

/// Does `pm path` say that there is no such app? (It names the app's files, or nothing. Any other answer says nothing.)
fn not_installed(said: &str) -> bool {
    said.trim() == "asked"
}

/// A word from a device listing that is safe to put in a shell line unquoted.
fn plain_word(w: &str) -> bool {
    !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn window_is_secure(out: &str, app: &str) -> Option<bool> {
    let mut found = None;
    for block in out.split("  Window #").skip(1) {
        let head = block.lines().next().unwrap_or("");
        // The activity's own window ("pkg/pkg.MainActivity"), not its splash screen or a toast.
        if !head.contains(&format!("{app}/")) {
            continue;
        }
        let visible = block.contains("isVisible=true") || block.contains("mViewVisibility=0x0");
        let secure = block.lines().any(|l| l.contains("fl=") && l.split_whitespace().any(|w| w == "SECURE"));
        if visible {
            return Some(secure);
        }
        found.get_or_insert(secure);
    }
    found
}

pub fn parse_bounds(s: &str) -> Rect {
    // "[0,0][1080,2400]"
    let nums: Vec<i32> =
        s.split(|c: char| !(c.is_ascii_digit() || c == '-')).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect();
    if nums.len() == 4 { Rect { x1: nums[0], y1: nums[1], x2: nums[2], y2: nums[3] } } else { Rect::default() }
}

pub fn parse_hierarchy(xml: &str) -> Result<Vec<Element>> {
    let doc = roxmltree::Document::parse(xml).context("invalid uiautomator XML")?;
    let mut out = vec![];
    fn walk(n: roxmltree::Node, depth: usize, in_scroll: bool, out: &mut Vec<Element>) {
        for c in n.children().filter(|c| c.has_tag_name("node")) {
            let a = |k: &str| c.attribute(k).unwrap_or("").to_string();
            let b = |k: &str| c.attribute(k) == Some("true");
            let class = a("class");
            let scrollable = b("scrollable");
            let el = Element {
                text: a("text"),
                id: a("resource-id"),
                // Empty inputs expose their placeholder as `hint` on newer Android versions.
                desc: if a("content-desc").is_empty() { a("hint") } else { a("content-desc") },
                editable: class.contains("EditText") || class.contains("AutoCompleteTextView"),
                class,
                bounds: parse_bounds(c.attribute("bounds").unwrap_or("")),
                clickable: b("clickable") || b("long-clickable") || b("checkable"),
                enabled: b("enabled"),
                scrollable,
                focused: b("focused"),
                checked: b("checkable").then(|| b("checked")),
                selected: b("selected"),
                password: b("password"),
                in_scroll,
                depth,
                joins: depth.saturating_sub(1),
            };
            out.push(el);
            walk(c, depth + 1, in_scroll || scrollable, out);
        }
    }
    walk(doc.root_element(), 0, false, &mut out);
    Ok(out)
}

/// Does `dumpsys window`'s current focus show the "isn't responding" question of an app other than `app`?
fn other_app_hangs(focus: &str, app: &str) -> bool {
    focus.split_once("Application Not Responding: ").is_some_and(|(_, who)| !who.starts_with(app))
}

/// The permissions an app asks the user for, from `dumpsys package`.
fn runtime_permissions(dump: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut on = false;
    for l in dump.lines() {
        let t = l.trim();
        if t.ends_with("runtime permissions:") {
            on = true;
        } else if on && t.contains(": granted=") {
            let p = t.split(':').next().unwrap_or_default().to_string();
            if !out.contains(&p) {
                out.push(p);
            }
        } else {
            on = false;
        }
    }
    out
}

/// Escape for `adb shell input text '<...>'`.
fn escape_input(text: &str) -> String {
    text.replace('\'', "'\\''").replace(' ', "%s")
}

/// The top of the visible keyboard in `dumpsys window`'s lines about insets
/// (`InsetsSource id=3 type=ime frame=[0,1541][1080,2424] … visible=true`; `type=ITYPE_IME` before Android 14).
fn ime_top(dump: &str) -> Option<i32> {
    dump.lines()
        .filter(|l| (l.contains("type=ime") || l.contains("ITYPE_IME")) && l.contains("visible=true"))
        .map(|l| parse_bounds(l.split_once(" frame=").map_or("", |(_, r)| r.split_whitespace().next().unwrap_or(""))))
        .find(|b| b.h() > 0)
        .map(|b| b.y1)
}

pub fn parse_crashes(log: &str, app: &str) -> Vec<CrashReport> {
    let mut reports = vec![];
    let mut cur: Vec<String> = vec![];
    let flush = |cur: &mut Vec<String>, reports: &mut Vec<CrashReport>| {
        if cur.is_empty() {
            return;
        }
        let body = cur.join("\n");
        if body.contains(&format!("Process: {app}")) || body.contains(&format!(">>> {app} <<<")) {
            let summary = cur
                .iter()
                .find(|l| !l.starts_with("FATAL") && !l.starts_with("Process:") && !l.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| "App crashed".into());
            reports.push(CrashReport { kind: "crash".into(), summary: summary.trim().to_string(), details: body, at_ms: None });
        }
        cur.clear();
    };
    for line in log.lines() {
        let msg = match line.find("AndroidRuntime: ").or_else(|| line.find("DEBUG   : ")) {
            Some(i) => line[i..].split_once(": ").map(|x| x.1).unwrap_or("").to_string(),
            None => continue,
        };
        if msg.starts_with("FATAL EXCEPTION") || msg.contains("*** *** ***") {
            flush(&mut cur, &mut reports);
        }
        cur.push(msg);
    }
    flush(&mut cur, &mut reports);
    reports
}

impl Device for Android {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn gone(&mut self) -> Option<String> {
        let there = self.raw(&["get-state"]).is_ok_and(|o| String::from_utf8_lossy(&o).trim() == "device");
        (!there).then(|| format!("{} is no longer connected: it was switched off or unplugged in the middle of the test", self.info.name))
    }

    fn screen_size(&mut self) -> Result<(i32, i32)> {
        if let Some(s) = self.size {
            return Ok(s);
        }
        let out = self.shell("wm size")?;
        let line = out.lines().rfind(|l| l.contains("size:")).unwrap_or("");
        let dims = line.rsplit(' ').next().unwrap_or("");
        let (w, h) = dims.split_once('x').context("cannot parse `wm size`")?;
        let s = (w.trim().parse()?, h.trim().parse()?);
        self.size = Some(s);
        Ok(s)
    }

    fn density(&mut self) -> f32 {
        if let Some(d) = self.density {
            return d;
        }
        let d = self
            .shell("wm density")
            .ok()
            .and_then(|o| o.lines().rfind(|l| l.contains("density:")).map(str::to_string))
            .and_then(|l| l.rsplit(' ').next().and_then(|n| n.trim().parse::<f32>().ok()))
            .map(|dpi| dpi / 160.0)
            .unwrap_or(2.625);
        self.density = Some(d);
        d
    }

    fn hierarchy(&mut self) -> Result<Vec<Element>> {
        let xml = match self.server_xml() {
            Some(xml) => xml?,
            None => self.dump_xml()?,
        };
        parse_hierarchy(&xml)
    }

    fn screenshot(&mut self) -> Result<Vec<u8>> {
        let png = self.raw(&["exec-out", "screencap", "-p"])?;
        if png.len() < 8 || &png[1..4] != b"PNG" {
            bail!("screencap returned invalid PNG data");
        }
        Ok(png)
    }

    fn keyboard_top(&mut self) -> Option<i32> {
        ime_top(&self.shell("dumpsys window | grep InsetsSource").ok()?)
    }

    fn reads_wait_for_app(&self) -> bool {
        // (`uiautomator dump` also waits for animations to end.)
        matches!(self.hierarchy_server, Some(Some(_)))
    }

    fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        if self.helper(&format!("tap {x} {y} 40"))? {
            return Ok(());
        }
        self.shell(&format!("input tap {x} {y}")).map(|_| ())
    }

    fn long_press(&mut self, x: i32, y: i32, ms: u64) -> Result<()> {
        if self.helper(&format!("tap {x} {y} {ms}"))? {
            return Ok(());
        }
        self.shell(&format!("input swipe {x} {y} {x} {y} {ms}")).map(|_| ())
    }

    fn drag(&mut self, from: (i32, i32), to: (i32, i32)) -> Result<bool> {
        self.helper(&format!("drag {} {} {} {}", from.0, from.1, to.0, to.1))
    }

    fn swipe(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()> {
        if self.helper(&format!("swipe {} {} {} {} {ms}", from.0, from.1, to.0, to.1))? {
            return Ok(());
        }
        self.shell(&format!("input swipe {} {} {} {} {ms}", from.0, from.1, to.0, to.1)).map(|_| ())
    }

    fn input_text(&mut self, text: &str) -> Result<()> {
        if !text.is_ascii() {
            // `input text` only knows ASCII: the field is given the text instead.
            if self.helper(&format!("type {}", text.replace('\\', "\\\\").replace('\n', "\\n")))? {
                return Ok(());
            }
            bail!("could not type text that is not ASCII: no field has the focus, or it does not take text");
        }
        // Long strings are sent in chunks: `input text` drops characters on very long input.
        for chunk in text.as_bytes().chunks(60) {
            let s = std::str::from_utf8(chunk).unwrap_or_default();
            self.shell(&format!("input text '{}'", escape_input(s)))?;
        }
        Ok(())
    }

    fn clear_text(&mut self, chars: usize) -> Result<()> {
        let n = chars.clamp(1, 250);
        let dels = vec!["67"; n].join(" ");
        self.shell(&format!("input keyevent 123; input keyevent {dels}")).map(|_| ())
    }

    fn press(&mut self, key: Key) -> Result<()> {
        let code = match key {
            Key::Back => 4,
            Key::Home => 3,
            Key::Enter => 66,
            Key::Delete => 67,
            Key::Tab => 61,
            Key::Escape => 111,
            Key::Lock | Key::Power => 26,
            Key::VolumeUp => 24,
            Key::VolumeDown => 25,
            Key::Reload => 285,
            Key::Remote(code) => i32::from(code),
        };
        self.shell(&format!("input keyevent {code}")).map(|_| ())
    }

    fn launch(&mut self, app: &str, clear_state: bool) -> Result<()> {
        let app = package(app)?;
        // (`monkey` finds the app's first screen by itself, but takes several times as long as `am` given its name.)
        if !self.launchers.contains_key(app) {
            let found = self.shell(&format!("cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {app}; true"))?;
            let name = found.lines().last().unwrap_or_default().trim();
            let known = name.starts_with(&format!("{app}/")) && !name.contains([' ', '\'', ';', '$']);
            // (Asked first: `monkey` tries for a long time to start an app that is not there.)
            if !known && not_installed(&self.shell(&format!("pm path {app} 2>&1; echo asked"))?) {
                return Err(super::NotRunning(format!(
                    "could not launch {app}: it is not installed on {}. Install it first, or check that this is its package name.",
                    self.info.name
                ))
                .into());
            }
            self.launchers.insert(app.into(), if known { name.to_string() } else { String::new() });
        }
        if clear_state {
            self.clear_data(app)?;
        }
        if let Some(name) = self.launchers.get(app).filter(|n| !n.is_empty()) {
            let start = "am start -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -f 0x10200000";
            let mut out = self.shell(&format!("{start} -n '{name}'{} 2>&1; true", self.next_args))?;
            if out.contains("Unknown option: --ed") {
                // (Older Android versions only know the smaller kind of number.)
                out = self.shell(&format!("{start} -n '{name}'{} 2>&1; true", self.next_args.replace(" --ed ", " --ef ")))?;
            }
            if !out.contains("Error") && !out.contains("Exception") {
                self.next_args.clear();
                self.note_pid(app);
                return Ok(());
            }
        }
        if !std::mem::take(&mut self.next_args).is_empty() {
            bail!("could not launch {app} with arguments: it names no first screen to start");
        }
        let out = self.shell(&format!("monkey -p {app} -c android.intent.category.LAUNCHER 1"))?;
        if out.contains("No activities found") || out.contains("monkey aborted") {
            return Err(super::NotRunning(format!("could not launch {app}: is it installed? ({})", out.trim())).into());
        }
        self.note_pid(app);
        Ok(())
    }

    fn next_launch(&mut self, args: &[(String, super::Arg)]) {
        self.next_args = args.iter().map(|(k, v)| extra(k, v)).collect();
    }

    fn start_recording(&mut self, to: &std::path::Path) -> Result<()> {
        self.shell(&format!("pkill -INT screenrecord; rm -rf {FILMS}; mkdir {FILMS}"))?;
        // One recording ends after three minutes by itself: another one follows, until it is told to stop. (It runs under
        // this call, so that it ends with graphene whatever happens.)
        let film = format!(
            "i=1; while [ -d {FILMS} ] && [ ! -e {FILMS}/stop ] && [ $i -lt 100 ]; do \
             screenrecord --bit-rate 4000000 {FILMS}/$i.mp4 || sleep 1; i=$((i+1)); done"
        );
        let mut c = Command::new(&self.adb)
            .args(["-s", &self.info.id, "shell", &film])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("failed to run adb")?;
        for _ in 0..50 {
            if self.shell(&format!("ls {FILMS}"))?.contains(".mp4") {
                self.film = Some((c, to.to_path_buf()));
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = c.kill();
        let _ = c.wait();
        let _ = self.shell(&format!("rm -rf {FILMS}"));
        bail!("the recording did not start (does this device have `screenrecord`?)")
    }

    fn stop_recording(&mut self) -> Result<Vec<std::path::PathBuf>> {
        let Some((mut c, to)) = self.film.take() else { return Ok(vec![]) };
        // (As Ctrl+C: it finishes the file, then ends.)
        self.shell(&format!("touch {FILMS}/stop; pkill -INT screenrecord; true"))?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(c.try_wait(), Ok(None)) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = c.kill();
        let _ = c.wait();
        let list = self.shell(&format!("ls {FILMS}"))?;
        let mut parts: Vec<u32> = list.split_whitespace().filter_map(|f| f.strip_suffix(".mp4")?.parse().ok()).collect();
        parts.sort_unstable();
        let mut out = vec![];
        for n in parts {
            let file = if n == 1 {
                to.clone()
            } else {
                to.with_file_name(format!("{}-{n}.mp4", to.file_stem().unwrap_or_default().to_string_lossy()))
            };
            self.raw(&["pull", &format!("{FILMS}/{n}.mp4"), &file.to_string_lossy()])?;
            // (One cut off before its first picture.)
            if std::fs::metadata(&file).is_ok_and(|m| m.len() == 0) {
                let _ = std::fs::remove_file(&file);
                continue;
            }
            out.push(file);
        }
        let _ = self.shell(&format!("rm -rf {FILMS}"));
        if out.is_empty() {
            bail!("the device recorded nothing");
        }
        Ok(out)
    }

    fn stop(&mut self, app: &str) -> Result<()> {
        let app = package(app)?;
        let focus = self.shell(&format!("am force-stop {app}; dumpsys window | grep mCurrentFocus || true"))?;
        // A permission question the app had open outlives it, and would cover the next launch.
        if let Some(dialog) = focus.split_whitespace().find(|w| w.contains("GrantPermissionsActivity")) {
            let other = dialog.split('/').next().unwrap_or_default();
            if is_package(other) {
                self.shell(&format!("am force-stop {other}"))?;
            }
        }
        // Another app that hangs (often Android's own System UI, on a busy computer) is not this test's business, but
        // its question would cover every screen from here on.
        if other_app_hangs(&focus, app) {
            if let Some(wait) = self.hierarchy()?.iter().find(|e| e.id.ends_with("aerr_wait") || e.text == "Wait") {
                let (x, y) = wait.bounds.center();
                self.tap(x, y)?;
            }
        }
        Ok(())
    }

    fn clear_data(&mut self, app: &str) -> Result<()> {
        let app = package(app)?;
        let out = self.shell(&format!("pm clear {app}"))?;
        if !out.contains("Success") {
            bail!("could not clear the data of {app}: {}", out.trim());
        }
        Ok(())
    }

    fn set_permission(&mut self, app: &str, name: &str, to: &str) -> Result<()> {
        let app = package(app)?;
        let verb = match to {
            "allow" => "grant",
            "deny" | "unset" => "revoke",
            o => bail!("unknown permission value `{o}` (allow, deny, unset)"),
        };
        let words: &[&str] = match name {
            "all" => &[],
            "location" => &["LOCATION"],
            "camera" => &["CAMERA"],
            "microphone" => &["RECORD_AUDIO"],
            "contacts" => &["_CONTACTS"],
            "calendar" => &["_CALENDAR"],
            "notifications" => &["POST_NOTIFICATIONS"],
            "bluetooth" => &["BLUETOOTH"],
            "phone" => &["PHONE", "CALL"],
            "sms" => &["SMS"],
            "storage" | "medialibrary" | "photos" => &["STORAGE", "READ_MEDIA"],
            _ if name.contains('.') => &[name],
            _ => bail!("unknown permission `{name}`"),
        };
        // What the app asks for while it runs; the others were settled when it was installed.
        let dump = self.shell(&format!("dumpsys package {app}"))?;
        let cmds: Vec<String> = runtime_permissions(&dump)
            .into_iter()
            .filter(|p| plain_word(p))
            .filter(|p| words.is_empty() || words.iter().any(|w| p.contains(w)))
            // (One that cannot be changed says so on its own, and the rest go on.)
            .map(|p| format!("pm {verb} {app} {p} 2>/dev/null"))
            .collect();
        if !cmds.is_empty() {
            self.shell(&format!("{}; true", cmds.join("; ")))?;
        }
        Ok(())
    }

    fn set_location(&mut self, lat: &str, lon: &str) -> Result<()> {
        // (The emulator's console takes the longitude first.)
        self.raw(&["emu", "geo", "fix", lon, lat]).map(|_| ()).context("the location can only be set on an emulator")
    }

    fn add_media(&mut self, file: &std::path::Path) -> Result<()> {
        let name = file.file_name().map(|n| n.to_string_lossy().replace(['\'', ' '], "_")).unwrap_or_default();
        let to = format!("/sdcard/Pictures/{name}");
        self.raw(&["push", &file.to_string_lossy(), &to])?;
        self.shell(&format!("am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d 'file://{to}'")).map(|_| ())
    }

    fn save_app_data(&mut self, app: &str, to: &std::path::Path) -> Result<bool> {
        let Some(dirs) = self.data_dirs(app)? else { return Ok(false) };
        self.stop(app)?;
        std::fs::create_dir_all(to)?;
        let tar = if dirs.is_empty() {
            vec![]
        } else {
            let cmd = format!("run-as {app} tar -cf - -C /data/data/{app} {}", dirs.join(" "));
            let bytes = self.raw(&["exec-out", &cmd])?;
            // A tar archive starts with a file name, not an error message.
            if bytes.len() < 512 || bytes.get(257..262) != Some(b"ustar".as_slice()) {
                bail!("saving the app data failed: {}", String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).trim());
            }
            bytes
        };
        std::fs::write(to.join("data.tar"), tar)?;
        Ok(true)
    }

    fn restore_app_data(&mut self, app: &str, from: &std::path::Path) -> Result<bool> {
        let Some(dirs) = self.data_dirs(app)? else { return Ok(false) };
        let tar = std::fs::read(from.join("data.tar"))?;
        self.stop(app)?;
        if !dirs.is_empty() {
            self.shell(&format!(
                "run-as {app} rm -rf {}",
                dirs.iter().map(|d| format!("/data/data/{app}/{d}")).collect::<Vec<_>>().join(" ")
            ))?;
        }
        if !tar.is_empty() {
            let cmd = format!("run-as {app} tar -xf - -C /data/data/{app}");
            if self.raw_in(&["exec-in", &cmd], &tar).is_err() {
                // adb older than exec-in: through a file in a folder only adb's own user can open, with a name no
                // other app can guess, read by adb's user and handed to the app on stdin. Removed however it went.
                let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                let dir = format!("/data/local/tmp/graphene-{}-{nanos:x}", std::process::id());
                let tmp = format!("{dir}/data.tar");
                self.shell(&format!("mkdir -m 700 {dir}"))?;
                let pushed = self.raw(&["push", &from.join("data.tar").to_string_lossy(), &tmp]);
                let out = match pushed {
                    Ok(_) => self
                        .shell(&format!("run-as {app} tar -xf - -C /data/data/{app} < {tmp}; rc=$?; rm -rf {dir}; echo graphene-rc=$rc")),
                    Err(e) => {
                        let _ = self.shell(&format!("rm -rf {dir}"));
                        return Err(e);
                    }
                }?;
                if !out.contains("graphene-rc=0") {
                    bail!("restoring the app data failed: {}", out.replace("graphene-rc=", "exit ").trim());
                }
            }
        }
        Ok(true)
    }

    fn install(&mut self, path: &str) -> Result<()> {
        self.raw(&["install", "-r", "-g", path]).map(|_| ())
    }

    fn open_link(&mut self, url: &str) -> Result<()> {
        let url = url.replace('\'', "'\\''");
        self.shell(&format!("am start -a android.intent.action.VIEW -d '{url}'")).map(|_| ())
    }

    fn is_running(&mut self, app: &str) -> Result<bool> {
        if let Some((pid, _)) = self.just_read(app) {
            return Ok(!pid.is_empty());
        }
        Ok(self.note_pid(app).is_some())
    }

    fn memory_mb(&mut self, app: &str) -> Result<Option<f64>> {
        let app = package(app)?;
        self.note_pid(app);
        let out = self.shell(&format!("dumpsys meminfo {app}"))?;
        Ok(parse_meminfo_kb(&out).map(|kb| kb / 1024.0))
    }

    fn app_logs(&mut self, app: &str, since_ms: u64) -> Result<String> {
        self.note_pid(app);
        let since = chrono::DateTime::from_timestamp_millis(since_ms as i64)
            .map(|t| t.with_timezone(&chrono::Local).format("%m-%d %H:%M:%S.000").to_string())
            .unwrap_or_default();
        let log = self.shell(&format!("logcat -d -v threadtime -T '{since}'"))?;
        // threadtime: "MM-DD HH:MM:SS.mmm  PID  TID L TAG: message"
        Ok(log.lines().filter(|l| l.split_whitespace().nth(2).is_some_and(|p| self.pids.contains(p))).collect::<Vec<_>>().join("\n"))
    }

    fn setting(&mut self, s: Setting) -> Result<String> {
        Ok(match s {
            Setting::Appearance => {
                if self.shell("cmd uimode night")?.to_ascii_lowercase().contains("yes") {
                    "dark".into()
                } else {
                    "light".into()
                }
            }
            Setting::TextSize => match self.shell("settings get system font_scale")?.trim() {
                "" | "null" => "1.0".into(),
                v => v.to_string(),
            },
            Setting::Orientation => {
                let auto = self.shell("settings get system accelerometer_rotation")?.trim().to_string();
                let rot = self.shell("settings get system user_rotation")?.trim().to_string();
                format!("auto={auto};rotation={rot}")
            }
        })
    }

    fn set_setting(&mut self, s: Setting, value: &str) -> Result<()> {
        match s {
            Setting::Appearance => self.shell(&format!("cmd uimode night {}", if value == "dark" { "yes" } else { "no" }))?,
            Setting::TextSize => self.shell(&format!("settings put system font_scale {value}"))?,
            Setting::Orientation => {
                // A value saved by `setting` restores auto-rotate and the rotation as they were.
                let (auto, rot) = match value {
                    "landscape" => ("0".to_string(), "1".to_string()),
                    "portrait" => ("0".to_string(), "0".to_string()),
                    raw => {
                        let get = |k: &str| {
                            raw.split(';').find_map(|p| p.strip_prefix(k)).map(str::to_string).filter(|v| v != "null").unwrap_or("0".into())
                        };
                        (get("auto="), get("rotation="))
                    }
                };
                self.shell(&format!("settings put system accelerometer_rotation {auto}; settings put system user_rotation {rot}"))?
            }
        };
        self.size = None;
        Ok(())
    }

    fn set_offline(&mut self, offline: bool) -> Result<()> {
        let v = if offline { "disable" } else { "enable" };
        self.shell(&format!("svc wifi {v}; svc data {v}")).map(|_| ())
    }

    fn window_secure(&mut self, app: &str) -> Result<Option<bool>> {
        let out = self.shell("dumpsys window windows")?;
        Ok(window_is_secure(&out, app))
    }

    fn in_foreground(&mut self, app: &str) -> Result<Option<bool>> {
        let out = match self.just_read(app) {
            Some((_, focus)) => focus.to_string(),
            None => self.shell("dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'")?,
        };
        if out.trim().is_empty() {
            return Ok(None);
        }
        // Android's question about a permission the app asked for is part of the app.
        Ok(Some(out.contains(app) || out.contains("GrantPermissionsActivity")))
    }

    fn begin_crash_watch(&mut self, _app: &str) -> Result<()> {
        self.anr_seen = 0;
        self.shell("logcat -b crash -c").map(|_| ())
    }

    fn collect_crashes(&mut self, app: &str) -> Result<Vec<CrashReport>> {
        let app = package(app)?;
        // All that is asked after each step, in one call: each costs a round trip to the device.
        const NEXT: &str = "==graphene==";
        let all = self.shell(&format!(
            "logcat -b crash -d; echo {NEXT}; logcat -b system -d -s ActivityManager:E; echo {NEXT}; pidof {app}; echo {NEXT}; \
             dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'; true"
        ))?;
        let part = |i: usize| all.split(NEXT).nth(i).unwrap_or_default().trim_start().to_string();
        let (log, anr) = (part(0), part(1));
        let pid = part(2).split_whitespace().next().unwrap_or_default().to_string();
        if !pid.is_empty() {
            self.pids.insert(pid.clone());
        }
        self.peek = Some((std::time::Instant::now(), app.to_string(), pid, part(3)));
        let mut v = parse_crashes(&log, app);
        if !v.is_empty() {
            // Clear so each crash is only reported once.
            let _ = self.shell("logcat -b crash -c");
        }
        let anrs: Vec<&str> = anr.lines().filter(|l| l.contains(&format!("ANR in {app}"))).collect();
        for l in anrs.iter().skip(self.anr_seen) {
            let details: Vec<&str> = anr.lines().skip_while(|x| x != l).take(12).collect();
            v.push(CrashReport { kind: "anr".into(), summary: l.trim().to_string(), details: details.join("\n"), at_ms: None });
        }
        self.anr_seen = anrs.len();
        Ok(v)
    }

    fn read_logs(&mut self, tags: &[String]) -> Result<String> {
        // (Not `adb logcat`: that waits for ever for a phone that is gone to come back.)
        let specs: String = tags.iter().map(|t| format!(" '{}:*'", t.replace('\'', ""))).collect();
        self.shell(&format!("logcat -d -v threadtime -s{specs}"))
    }

    fn clear_logs(&mut self) -> Result<()> {
        self.shell("logcat -c").map(|_| ())
    }

    fn set_proxy(&mut self, port: Option<u16>, _service: &str) -> Result<()> {
        match port {
            Some(p) => {
                // `adb reverse` makes host 127.0.0.1:p reachable on emulators *and* USB devices.
                self.raw(&["reverse", &format!("tcp:{p}"), &format!("tcp:{p}")])?;
                self.shell(&format!("settings put global http_proxy 127.0.0.1:{p}"))?;
                self.proxy_port = Some(p);
            }
            None => {
                self.shell("settings put global http_proxy :0")?;
                if let Some(p) = self.proxy_port.take() {
                    let _ = self.raw(&["reverse", "--remove", &format!("tcp:{p}")]);
                }
            }
        }
        Ok(())
    }

    fn install_ca(&mut self, pem_path: &str) -> Result<String> {
        self.raw(&["push", pem_path, "/sdcard/Download/graphene-ca.crt"])?;
        let _ = self.shell("am start -a android.settings.SECURITY_SETTINGS");
        Ok("Pushed CA to /sdcard/Download/graphene-ca.crt. On the device: Settings → Security → Encryption & credentials → Install a certificate → CA certificate → graphene-ca.crt.\n\
            Your debug build must trust user CAs: add <debug-overrides><trust-anchors><certificates src=\"user\"/></trust-anchors></debug-overrides> to network_security_config.xml.\n\
            Zero-setup alternative: set `network.capture: logcat` and enable OkHttp HttpLoggingInterceptor (Level.BODY) in debug builds."
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0">
<node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="com.x" content-desc="" clickable="false" enabled="true" scrollable="false" bounds="[0,0][1080,2400]">
  <node index="0" text="Login" resource-id="com.x:id/login" class="android.widget.Button" package="com.x" content-desc="" clickable="true" enabled="true" scrollable="false" bounds="[100,200][980,320]" />
  <node index="1" text="" resource-id="com.x:id/email" class="android.widget.EditText" package="com.x" content-desc="" clickable="true" enabled="true" scrollable="false" bounds="[100,400][980,520]" />
</node></hierarchy>"#;

    #[test]
    fn only_package_names_go_into_shell_lines() {
        for ok in ["com.example.shop", "com.x", "org.my_app.v2", "Shop"] {
            assert!(is_package(ok), "{ok}");
        }
        for bad in ["", "com.x;reboot", "com.x $(id)", "com..x", ".com.x", "com.x.", "com.2x", "com.x/.Main", "com.x'", "com-x"] {
            assert!(!is_package(bad), "{bad}");
            assert!(package(bad).is_err());
        }
        assert!(plain_word("shared_prefs") && plain_word("app_webview-1"));
        assert!(!plain_word("x;rm") && !plain_word("a b") && !plain_word("$(id)") && !plain_word(""));
    }

    #[test]
    fn tells_whose_app_hangs() {
        let f = "  mCurrentFocus=Window{7db189a u0 Application Not Responding: com.android.systemui}";
        assert!(other_app_hangs(f, "com.x"));
        assert!(!other_app_hangs(f, "com.android.systemui"));
        assert!(!other_app_hangs("  mCurrentFocus=Window{7 u0 com.x/com.x.Main}", "com.x"));
    }

    #[test]
    fn lists_the_permissions_an_app_asks_for() {
        let dump = "    install permissions:\n      android.permission.INTERNET: granted=true\n    User 0: installed=true\n      runtime permissions:\n        android.permission.CAMERA: granted=false, flags=[ USER_SENSITIVE]\n        android.permission.POST_NOTIFICATIONS: granted=true\n\n  Queries:\n";
        assert_eq!(runtime_permissions(dump), ["android.permission.CAMERA", "android.permission.POST_NOTIFICATIONS"]);
    }

    #[test]
    fn finds_the_keyboard() {
        let shown = "  mSource=InsetsSource id=3 type=ime frame=[0,1541][1080,2424] visibleFrame=[0,1541][1080,2424] visible=true flags=";
        assert_eq!(super::ime_top(shown), Some(1541));
        assert_eq!(super::ime_top("InsetsSource type=ITYPE_IME frame=[0,1400][1080,2400] visible=true"), Some(1400));
        assert_eq!(super::ime_top(&shown.replace("visible=true", "visible=false")), None);
        assert_eq!(super::ime_top("InsetsSource id=1 type=statusBars frame=[0,0][1080,142] visible=true"), None);
    }

    #[test]
    fn parses_hierarchy() {
        let els = parse_hierarchy(XML).unwrap();
        assert_eq!(els.len(), 3);
        assert_eq!(els[1].text, "Login");
        assert!(els[1].clickable);
        assert_eq!(els[1].bounds, Rect { x1: 100, y1: 200, x2: 980, y2: 320 });
        assert!(els[2].editable);
        assert_eq!(els[1].depth, 1);
    }

    #[test]
    fn parses_crash() {
        let log = "--------- beginning of crash\n\
12-08 10:00:00.000  1234  1234 E AndroidRuntime: FATAL EXCEPTION: main\n\
12-08 10:00:00.000  1234  1234 E AndroidRuntime: Process: com.x, PID: 1234\n\
12-08 10:00:00.000  1234  1234 E AndroidRuntime: java.lang.NullPointerException: user was null\n\
12-08 10:00:00.000  1234  1234 E AndroidRuntime: \tat com.x.login.LoginViewModel.submit(LoginViewModel.kt:42)\n";
        let c = parse_crashes(log, "com.x");
        assert_eq!(c.len(), 1);
        assert!(c[0].summary.contains("NullPointerException"));
        assert!(c[0].details.contains("LoginViewModel.kt:42"));
        assert!(parse_crashes(log, "com.other").is_empty());
    }

    #[test]
    fn reads_window_flags() {
        let out = "  Window #8 Window{1 u0 Splash Screen com.x}:\n      fl=NOT_FOCUSABLE\n    isVisible=true\n  Window #9 Window{2 u0 com.x/com.x.MainActivity}:\n      fl=LAYOUT_IN_SCREEN SECURE HARDWARE_ACCELERATED\n    isVisible=true\n";
        assert_eq!(window_is_secure(out, "com.x"), Some(true));
        assert_eq!(window_is_secure(&out.replace(" SECURE", ""), "com.x"), Some(false));
        assert_eq!(window_is_secure(out, "com.y"), None);
        assert_eq!(parse_meminfo_kb("  TOTAL PSS:   123456   TOTAL RSS: 200000"), Some(123456.0));
        assert_eq!(parse_meminfo_kb("         TOTAL    98765    50000"), Some(98765.0));
    }

    #[test]
    fn escapes_text() {
        assert_eq!(escape_input("a b'c"), "a%sb'\\''c");
    }

    #[test]
    fn an_app_that_is_not_there_is_told_from_one_that_does_not_start() {
        assert!(not_installed("asked\n"));
        assert!(!not_installed("package:/data/app/com.example.shop/base.apk\nasked\n"));
        assert!(!not_installed("Error: device offline\nasked\n"));
        assert!(!not_installed(""));
    }

    #[test]
    fn launch_arguments_are_typed_and_quoted() {
        use crate::device::Arg;
        assert_eq!(extra("who", &Arg::Text("it's $HOME".into())), r" --es 'who' 'it'\''s $HOME'");
        assert_eq!(extra("on", &Arg::Bool(true)) + &extra("n", &Arg::Int(3)), " --ez 'on' 'true' --ei 'n' '3'");
        assert_eq!(extra("n", &Arg::Int(5_000_000_000)), " --el 'n' '5000000000'");
    }
}
