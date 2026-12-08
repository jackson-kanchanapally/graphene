//! iOS driver. Simulators use `xcrun simctl` for app lifecycle and
//! screenshots; UI inspection and input go through Meta's `idb`
//! (`brew install facebook/fb/idb-companion && pip3 install fb-idb`),
//! which also covers physical devices.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::process::Command;

use super::{CrashReport, Device, DeviceInfo, Element, Key, Platform, Rect};
use crate::util;

const IDB_HINT: &str = "iOS UI automation needs idb: `brew tap facebook/fb && brew install idb-companion && pip3 install fb-idb`";

pub fn list() -> Result<Vec<DeviceInfo>> {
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
    if util::which("idb").is_some() {
        if let Ok(out) = util::run_str("idb", &["list-targets", "--json"]) {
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
    proxy_on: bool,
}

impl Ios {
    pub fn new(info: DeviceInfo) -> Result<Self> {
        Ok(Self {
            info,
            size: None,
            shot_scale: None,
            crash_since: std::time::SystemTime::now(),
            reported: Default::default(),
            proxy_on: false,
        })
    }

    fn sim(&self) -> bool {
        self.info.kind == "simulator"
    }

    fn simctl(&self, args: &[&str]) -> Result<String> {
        let mut a = vec!["simctl"];
        a.extend_from_slice(args);
        util::run_str("xcrun", &a)
    }

    fn idb(&self, args: &[&str]) -> Result<String> {
        if util::which("idb").is_none() {
            bail!("{IDB_HINT}");
        }
        let out = Command::new("idb").args(args).arg("--udid").arg(&self.info.id).output().context("failed to run idb")?;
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
            clickable: CLICKABLE_TYPES.contains(&ty.as_str()),
            editable,
            password: ty == "SecureTextField",
            enabled: n["enabled"].as_bool().unwrap_or(true),
            scrollable: matches!(ty.as_str(), "ScrollView" | "Table" | "CollectionView"),
            class: ty,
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
        parse_describe_all(&self.idb(&["ui", "describe-all", "--json", "--nested=false"]).or_else(|_| self.idb(&["ui", "describe-all"]))?)
    }

    fn screenshot(&mut self) -> Result<Vec<u8>> {
        let path = std::env::temp_dir().join(format!("graphine-ios-{}.png", std::process::id()));
        let p = path.to_string_lossy().to_string();
        if self.sim() {
            self.simctl(&["io", &self.info.id.clone(), "screenshot", "--type=png", &p])?;
        } else {
            self.idb(&["screenshot", &p])?;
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
        args.extend(std::iter::repeat_n("42", n));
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
            self.simctl(&["launch", &self.info.id.clone(), app]).map(|_| ())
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

    fn begin_crash_watch(&mut self, _app: &str) -> Result<()> {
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
        // Simulators share the Mac's network stack, so the macOS system proxy applies.
        // Only done when the user opts in with `network.ios_system_proxy: true`.
        let svc = std::env::var("GRAPHINE_MACOS_NETWORK_SERVICE").unwrap_or_else(|_| "Wi-Fi".into());
        match port {
            Some(p) => {
                let ps = p.to_string();
                util::run("networksetup", &["-setwebproxy", &svc, "127.0.0.1", &ps])?;
                util::run("networksetup", &["-setsecurewebproxy", &svc, "127.0.0.1", &ps])?;
                self.proxy_on = true;
            }
            None if self.proxy_on => {
                util::run("networksetup", &["-setwebproxystate", &svc, "off"])?;
                util::run("networksetup", &["-setsecurewebproxystate", &svc, "off"])?;
                self.proxy_on = false;
            }
            None => {}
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
        Ok(format!("Installed graphine CA into simulator {} keychain.", self.info.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
