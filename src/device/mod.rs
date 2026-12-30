//! Device abstraction. Each platform implements [`Device`]; everything above
//! this layer (flows, explorer, MCP, checks) is platform independent.
//!
//! Adding a platform (e.g. HarmonyOS) means implementing this
//! trait and wiring it into [`connect`] / [`list_devices`].

pub mod android;
mod cdp;
pub mod ios;
pub mod ocr;
pub mod web;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::Config;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Android,
    Ios,
    Web,
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Platform::Android => "android",
            Platform::Ios => "ios",
            Platform::Web => "web",
        })
    }
}

impl std::str::FromStr for Platform {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "android" => Ok(Platform::Android),
            "ios" | "iphone" => Ok(Platform::Ios),
            "web" | "browser" => Ok(Platform::Web),
            other => bail!("unknown platform `{other}` (expected android|ios|web)"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

impl Rect {
    pub fn w(&self) -> i32 {
        self.x2 - self.x1
    }
    pub fn h(&self) -> i32 {
        self.y2 - self.y1
    }
    pub fn area(&self) -> i64 {
        (self.w().max(0) as i64) * (self.h().max(0) as i64)
    }
    pub fn center(&self) -> (i32, i32) {
        ((self.x1 + self.x2) / 2, (self.y1 + self.y2) / 2)
    }
    pub fn intersection(&self, o: &Rect) -> i64 {
        let w = (self.x2.min(o.x2) - self.x1.max(o.x1)).max(0) as i64;
        let h = (self.y2.min(o.y2) - self.y1.max(o.y1)).max(0) as i64;
        w * h
    }
    pub fn contains(&self, o: &Rect) -> bool {
        self.x1 <= o.x1 && self.y1 <= o.y1 && self.x2 >= o.x2 && self.y2 >= o.y2
    }
    pub fn scale(&self, f: f32) -> Rect {
        Rect {
            x1: (self.x1 as f32 * f) as i32,
            y1: (self.y1 as f32 * f) as i32,
            x2: (self.x2 as f32 * f) as i32,
            y2: (self.y2 as f32 * f) as i32,
        }
    }
}

/// What [`Device::styles`] tells.
#[derive(Debug, Clone, Default)]
pub struct Styles {
    /// CSS colour of the page's background.
    pub page: Option<String>,
    /// For each element asked about; `None` where nothing is there.
    pub at: Vec<Option<Style>>,
}

/// How something is drawn, as CSS has it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Style {
    #[serde(default)]
    pub color: String,
    /// Its own background or, when that is transparent, the nearest one behind it.
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub weight: Option<u32>,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub align: String,
    /// The element's corner radius, and the colour of its border when it has one.
    #[serde(default)]
    pub radius: Option<f32>,
    #[serde(default)]
    pub border: Option<String>,
}

/// One node of the accessibility / view hierarchy, flattened.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Element {
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub text: String,
    /// resource-id (Android) / accessibilityIdentifier (iOS)
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub id: String,
    /// content-desc (Android) / accessibility label (iOS)
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub desc: String,
    pub class: String,
    pub bounds: Rect,
    pub clickable: bool,
    pub enabled: bool,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub scrollable: bool,
    #[serde(default)]
    pub focused: bool,
    /// On or off, for what can be either (switches, check boxes).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub checked: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub selected: bool,
    #[serde(default)]
    pub password: bool,
    /// Has a scrollable ancestor (used to avoid off-screen false positives).
    #[serde(default)]
    pub in_scroll: bool,
    #[serde(default)]
    pub depth: usize,
    /// How deep in the tree the innermost thing is that holds both this element and the one listed before it
    /// (0: not known). Tells which button belongs to which card: see [`crate::ui`].
    #[serde(skip)]
    pub joins: usize,
}

impl Element {
    /// An iOS switch. Its element often spans the whole row, of which only the switch at the end takes the tap.
    pub fn is_ios_switch(&self) -> bool {
        matches!(self.class.as_str(), "CheckBox" | "Switch" | "Toggle")
    }

    /// Where to touch this element.
    pub fn touch_point(&self) -> (i32, i32) {
        let (x, y) = self.bounds.center();
        // The middle of a switch at the end of the row, with or without the row's padding after it.
        if self.is_ios_switch() && self.bounds.w() > 100 {
            return (self.bounds.x2 - 35, y);
        }
        (x, y)
    }

    /// A spinner: work in progress with no end shown.
    pub fn is_spinner(&self) -> bool {
        let (w, h) = (self.bounds.w(), self.bounds.h());
        self.class == "Spinner" || (self.class.ends_with("ProgressBar") && w > 0 && (w - h).abs() * 10 <= w)
    }

    /// Says that what it stands for is still being fetched: a spinner, or "Loading…" in its place.
    pub fn is_loading(&self) -> bool {
        let says = |t: &str| ["loading", "please wait"].contains(&t.trim().trim_end_matches(['.', '…', ' ']).to_lowercase().as_str());
        self.is_spinner() || says(&self.text) || says(&self.desc)
    }

    /// Human-friendly label: text, else description, else short id, else class.
    pub fn label(&self) -> String {
        if !self.text.trim().is_empty() {
            self.text.trim().to_string()
        } else if !self.desc.trim().is_empty() {
            self.desc.trim().to_string()
        } else if !self.id.is_empty() {
            self.short_id().to_string()
        } else {
            self.short_class().to_string()
        }
    }
    pub fn short_id(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or(&self.id)
    }
    pub fn short_class(&self) -> &str {
        self.class.rsplit('.').next().unwrap_or(&self.class)
    }
    pub fn summary(&self) -> String {
        let mut s = format!("{} \"{}\"", self.short_class(), self.label());
        if !self.id.is_empty() {
            s.push_str(&format!(" id={}", self.short_id()));
        }
        s.push_str(&format!(" bounds=[{},{}][{},{}]", self.bounds.x1, self.bounds.y1, self.bounds.x2, self.bounds.y2));
        s
    }
}

/// Device settings a test can change (and graphene restores afterwards).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Setting {
    Appearance,
    TextSize,
    Orientation,
}

impl Setting {
    pub fn name(&self) -> &'static str {
        match self {
            Setting::Appearance => "appearance",
            Setting::TextSize => "text size",
            Setting::Orientation => "orientation",
        }
    }

    /// Translate a value from a flow (`dark`, `largest`, `landscape`) into the platform's own value.
    pub fn value_for(&self, platform: Platform, v: &str) -> Result<String> {
        let v = v.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        Ok(match (self, platform) {
            (Setting::Appearance, _) => match v.as_str() {
                "dark" | "light" => v,
                o => bail!("appearance must be dark or light, not `{o}`"),
            },
            (Setting::TextSize, Platform::Ios) => match v.as_str() {
                "smallest" => "extra-small".into(),
                "small" => "small".into(),
                "default" | "normal" | "medium" => "large".into(),
                "large" => "extra-large".into(),
                "larger" => "extra-extra-extra-large".into(),
                "largest" | "max" => "accessibility-extra-extra-extra-large".into(),
                o if o.contains("large") || o.contains("small") || o == "medium" => o.into(),
                o => bail!("unknown text size `{o}` (smallest, small, default, large, larger, largest)"),
            },
            (Setting::TextSize, Platform::Web) => match v.as_str() {
                "smallest" => "0.75".into(),
                "small" => "0.9".into(),
                "default" | "normal" | "medium" => "1".into(),
                "large" => "1.25".into(),
                "larger" => "1.5".into(),
                "largest" | "max" => "2".into(),
                o if o.parse::<f64>().is_ok_and(|z| (0.25..=5.0).contains(&z)) => o.into(),
                o => bail!("unknown text size `{o}` (smallest, small, default, large, larger, largest)"),
            },
            (Setting::TextSize, Platform::Android) => match v.as_str() {
                "smallest" => "0.85".into(),
                "small" => "0.9".into(),
                "default" | "normal" | "medium" => "1.0".into(),
                "large" => "1.15".into(),
                "larger" => "1.3".into(),
                "largest" | "max" => "2.0".into(),
                o if o.parse::<f32>().is_ok() => o.into(),
                o => bail!("unknown text size `{o}` (smallest, small, default, large, larger, largest)"),
            },
            (Setting::Orientation, _) => match v.as_str() {
                "portrait" | "landscape" => v,
                o => bail!("orientation must be portrait or landscape, not `{o}`"),
            },
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Key {
    Back,
    Home,
    Enter,
    Delete,
    Tab,
    Escape,
    Lock,
    Power,
    VolumeUp,
    VolumeDown,
    /// Load the web page again; on a phone, pull the screen down as a person would.
    Reload,
    /// A key of an Android TV remote: its key code.
    Remote(u16),
}

const REMOTE: &[(&str, u16)] = &[
    ("remote dpad up", 19),
    ("remote dpad down", 20),
    ("remote dpad left", 21),
    ("remote dpad right", 22),
    ("remote dpad center", 23),
    ("remote media play pause", 85),
    ("remote media stop", 86),
    ("remote media next", 87),
    ("remote media previous", 88),
    ("remote media rewind", 89),
    ("remote media fast forward", 90),
    ("remote system navigation up", 280),
    ("remote system navigation down", 281),
    ("remote button a", 96),
    ("remote button b", 97),
    ("remote menu", 82),
    ("tv input", 178),
    ("tv input hdmi 1", 243),
    ("tv input hdmi 2", 244),
    ("tv input hdmi 3", 245),
];

impl Key {
    pub fn parse(name: &str) -> Result<Key> {
        let n = name.trim().to_lowercase().replace(['_', '-'], " ");
        Ok(match n.as_str() {
            "back" => Key::Back,
            "home" => Key::Home,
            "enter" | "return" => Key::Enter,
            "backspace" | "delete" => Key::Delete,
            "tab" => Key::Tab,
            "escape" | "esc" => Key::Escape,
            "arrow up" => Key::Remote(19),
            "arrow down" => Key::Remote(20),
            "arrow left" => Key::Remote(21),
            "arrow right" => Key::Remote(22),
            "lock" => Key::Lock,
            "power" => Key::Power,
            "volume up" => Key::VolumeUp,
            "volume down" => Key::VolumeDown,
            "reload" | "refresh" => Key::Reload,
            _ => match REMOTE.iter().find(|(k, _)| *k == n) {
                Some((_, code)) => Key::Remote(*code),
                None => bail!(
                    "unknown key `{name}` (back, home, enter, backspace, tab, escape, arrow up, lock, power, volume up, volume down, reload, remote …)"
                ),
            },
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Key::Back => "Back",
            Key::Home => "Home",
            Key::Enter => "Enter",
            Key::Delete => "Delete",
            Key::Tab => "Tab",
            Key::Escape => "Escape",
            Key::Lock => "Lock",
            Key::Power => "Power",
            Key::VolumeUp => "Volume up",
            Key::VolumeDown => "Volume down",
            Key::Reload => "Reload",
            Key::Remote(c) => REMOTE.iter().find(|(_, code)| code == c).map_or("remote key", |(n, _)| n),
        }
    }
}

/// A value the app is launched with.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Text(String),
    Bool(bool),
    Int(i64),
    Real(f64),
}

impl std::fmt::Display for Arg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Arg::Text(s) => f.write_str(s),
            Arg::Bool(b) => write!(f, "{b}"),
            Arg::Int(n) => write!(f, "{n}"),
            Arg::Real(n) => write!(f, "{n}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub platform: Platform,
    pub name: String,
    pub os_version: String,
    /// emulator | simulator | physical | browser
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashReport {
    /// crash | anr
    pub kind: String,
    pub summary: String,
    pub details: String,
    /// When it happened (ms since the epoch), when the report says so: iOS writes reports up to a minute later.
    pub at_ms: Option<u64>,
}

/// Where an element is after [`Device::reveal`].
#[derive(Debug, Clone)]
pub struct Revealed {
    /// The page was scrolled to show it.
    pub moved: bool,
    /// What lies over it, if anything does (a cookie banner, a dialog).
    pub over: String,
    pub bounds: Rect,
}

/// Everything graphene needs from a device. Coordinates are in the same unit
/// space as [`Element::bounds`] (pixels on Android, points on iOS, CSS pixels on the web).
/// The app could not be opened because it is not there: its server is not running, or it is not installed. That says nothing
/// about the app: it was not tested.
#[derive(Debug)]
pub struct NotRunning(pub String);

/// Starts the error of a text that graphene has no way to type: its own limit, not a fault of the app.
pub const CANT_TYPE: &str = "graphene can't type";

impl std::fmt::Display for NotRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotRunning {}

pub trait Device: Send {
    fn info(&self) -> &DeviceInfo;
    fn platform(&self) -> Platform {
        self.info().platform
    }
    /// Why there is no phone or browser any more to test on, if so: nothing that happens then says anything of the app.
    fn gone(&mut self) -> Option<String> {
        None
    }
    /// Screen size in element coordinate units.
    fn screen_size(&mut self) -> Result<(i32, i32)>;
    /// Element units per density-independent unit (dp/pt).
    fn density(&mut self) -> f32;
    /// Screenshot pixels per element coordinate unit.
    fn screenshot_scale(&mut self) -> f32 {
        1.0
    }
    fn hierarchy(&mut self) -> Result<Vec<Element>>;
    /// PNG bytes.
    fn screenshot(&mut self) -> Result<Vec<u8>>;
    fn tap(&mut self, x: i32, y: i32) -> Result<()>;
    fn long_press(&mut self, x: i32, y: i32, ms: u64) -> Result<()>;
    fn swipe(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()>;
    /// Move a finger and let it rest before lifting it, so that a list stops where the finger does instead of
    /// gliding on. `false` when this device can't.
    fn drag(&mut self, _from: (i32, i32), _to: (i32, i32)) -> Result<bool> {
        Ok(false)
    }
    /// Would what is typed now go into a field? `true` where the device can't tell.
    fn field_has_focus(&mut self) -> Result<bool> {
        Ok(true)
    }
    /// Bring an element that was read last into view, where an app has more of the page than it shows (the web).
    /// `None` where elements have to be scrolled to.
    fn reveal(&mut self, _e: &Element) -> Result<Option<Revealed>> {
        Ok(None)
    }
    /// Does the app itself say that nothing on the screen last read moves, loads or has just changed? `false` when it
    /// does not, or can't tell (phones): then only time shows that a screen has settled.
    fn at_rest(&mut self) -> bool {
        false
    }
    /// The calls to the app's server made since then that have had no answer yet, by address without its parameters. Empty
    /// where the device can't tell (phones).
    fn unanswered(&mut self, _since: std::time::Instant) -> Vec<String> {
        vec![]
    }
    /// The computed look (colours, font) of what is at each point, and the page's background. `None` where the
    /// device can't tell (phones: colours then come from a screenshot, fonts not at all).
    fn styles(&mut self, _at: &[Rect]) -> Result<Option<Styles>> {
        Ok(None)
    }
    /// Move the mouse over a point without pressing.
    fn hover(&mut self, _x: i32, _y: i32) -> Result<()> {
        bail!("there is no mouse to hover with on {}", self.platform())
    }
    fn input_text(&mut self, text: &str) -> Result<()>;
    fn clear_text(&mut self, chars: usize) -> Result<()>;
    fn press(&mut self, key: Key) -> Result<()>;
    fn launch(&mut self, app: &str, clear_state: bool) -> Result<()>;
    /// What the next launch tells the app.
    fn next_launch(&mut self, args: &[(String, Arg)]);
    /// Film the screen into `to` (an .mp4) until [`Device::stop_recording`], which gives the files written.
    fn start_recording(&mut self, _to: &std::path::Path) -> Result<()> {
        bail!("the screen can only be filmed on simulators, emulators and Android devices")
    }
    fn stop_recording(&mut self) -> Result<Vec<std::path::PathBuf>> {
        Ok(vec![])
    }
    fn stop(&mut self, app: &str) -> Result<()>;
    fn install(&mut self, path: &str) -> Result<()>;
    fn open_link(&mut self, url: &str) -> Result<()>;
    /// Is the app currently running (process alive)?
    fn is_running(&mut self, app: &str) -> Result<bool>;
    /// Is the app in the foreground? `None` when the platform can't tell.
    fn in_foreground(&mut self, app: &str) -> Result<Option<bool>>;
    /// Reset crash buffers so only new crashes are reported.
    fn begin_crash_watch(&mut self, app: &str) -> Result<()>;
    /// The app's memory in MB (resident / PSS), `None` when the platform can't tell.
    fn memory_mb(&mut self, _app: &str) -> Result<Option<f64>> {
        Ok(None)
    }
    /// What the app wrote to the device log (and its console) since `since_ms` (Unix ms), for leak checks.
    fn app_logs(&mut self, _app: &str, _since_ms: u64) -> Result<String> {
        Ok(String::new())
    }
    /// A device setting's current value, in the platform's own terms (see [`Setting::value_for`]).
    fn setting(&mut self, s: Setting) -> Result<String> {
        bail!("{} can't be read on {}", s.name(), self.platform())
    }
    fn set_setting(&mut self, s: Setting, value: &str) -> Result<()> {
        let _ = value;
        bail!("{} can't be changed on {}", s.name(), self.platform())
    }
    /// Cut the device off the network (or back on) without the capture proxy.
    fn set_offline(&mut self, _offline: bool) -> Result<()> {
        bail!("going offline needs API capture through graphene's proxy on {} (network.capture: proxy)", self.platform())
    }
    /// Make the device behave as under a network condition by itself. `false` where graphene's proxy has to do it.
    fn simulate(&mut self, _c: &crate::network::Condition) -> Result<bool> {
        Ok(false)
    }
    /// The app's network calls that ended since the last time, on platforms that report them.
    fn calls(&mut self) -> Vec<crate::network::Exchange> {
        vec![]
    }
    /// The top of the on-screen keyboard while one is shown, on platforms where its keys are not among the elements.
    fn keyboard_top(&mut self) -> Option<i32> {
        None
    }
    /// Does reading the elements wait for the app's main thread, and for nothing else?
    fn reads_wait_for_app(&self) -> bool {
        false
    }
    /// Is the app's window hidden from screenshots and the app switcher? `None` when the platform can't tell.
    /// Servers the app is connected to without going through the capture proxy at `port` (`host:port`), with whether
    /// that is this computer itself.
    fn uncaptured_peers(&mut self, _app: &str, _port: u16) -> Vec<(String, bool)> {
        vec![]
    }
    fn window_secure(&mut self, _app: &str) -> Result<Option<bool>> {
        Ok(None)
    }
    /// Save the app's data (sign-in, settings, local database) into the folder `to`, with the app stopped, so
    /// [`Device::restore_app_data`] can put it back. `Ok(false)` when this device can't (release builds on
    /// Android, physical iPhones): flows then repeat their setup steps instead.
    fn save_app_data(&mut self, _app: &str, _to: &std::path::Path) -> Result<bool> {
        Ok(false)
    }
    /// Put back app data saved by [`Device::save_app_data`]; the app is left stopped.
    fn restore_app_data(&mut self, _app: &str, _from: &std::path::Path) -> Result<bool> {
        Ok(false)
    }
    /// Remove everything the app has stored; the app is left stopped.
    fn clear_data(&mut self, _app: &str) -> Result<()> {
        bail!("this device can't clear the app's data: reinstall the app instead")
    }
    fn clear_keychain(&mut self) -> Result<()> {
        bail!("the keychain can only be cleared on an iOS simulator")
    }
    /// `name`: `all`, or a permission such as `camera`, `location`, `notifications`; `to`: `allow`, `deny`, `unset`.
    fn set_permission(&mut self, _app: &str, _name: &str, _to: &str) -> Result<()> {
        bail!("permissions can't be set on this device")
    }
    fn set_location(&mut self, _lat: &str, _lon: &str) -> Result<()> {
        bail!("the location can only be set on a simulator or an emulator")
    }
    fn add_media(&mut self, _file: &std::path::Path) -> Result<()> {
        bail!("pictures can't be added on this device")
    }
    fn collect_crashes(&mut self, app: &str) -> Result<Vec<CrashReport>>;
    /// Raw log lines for the given tags (used for logcat network capture).
    fn read_logs(&mut self, _tags: &[String]) -> Result<String> {
        Ok(String::new())
    }
    fn clear_logs(&mut self) -> Result<()> {
        Ok(())
    }
    /// Route device HTTP traffic through `127.0.0.1:port` (None = restore). `service` is the Mac's network service to
    /// set it on when the one carrying the default route can't be found (`network.macos_network_service`).
    fn set_proxy(&mut self, port: Option<u16>, service: &str) -> Result<()>;
    /// Install a CA certificate (PEM) so the MITM proxy is trusted.
    fn install_ca(&mut self, pem_path: &str) -> Result<String>;
}

/// All attached devices, booted simulators and installed browsers.
pub fn list_devices() -> Vec<DeviceInfo> {
    list(true)
}

fn list(ios_physical: bool) -> Vec<DeviceInfo> {
    // (Side by side: each may wait for a tool that is slow to answer.)
    std::thread::scope(|s| {
        let android = s.spawn(|| android::list().unwrap_or_default());
        let ios = s.spawn(move || ios::list(ios_physical).unwrap_or_default());
        let web = web::list();
        let mut v = android.join().unwrap_or_default();
        v.extend(ios.join().unwrap_or_default());
        v.extend(web);
        v
    })
}

/// The devices a test may mean by `names` (none: any): only the browsers, when that is all it can be, so that a test of a
/// web app does not wait for the tools of phones.
pub fn list_for(cfg: &Config, platform: Option<Platform>, names: &[&str]) -> Vec<DeviceInfo> {
    let only_web = cfg.app.web.is_some() && cfg.app.android.is_none() && cfg.app.ios.is_none();
    let browsers = web::list();
    let named = |w: &&str| browsers.iter().any(|b| b.id.eq_ignore_ascii_case(w) || b.name.eq_ignore_ascii_case(w));
    let web = platform == Some(Platform::Web) || platform.is_none() && if names.is_empty() { only_web } else { names.iter().all(named) };
    if web { browsers } else { list_devices() }
}

/// The devices that fit, best first, and whether one was named (a named device is never swapped for another).
fn candidates(cfg: &Config, platform: Option<Platform>, device: Option<&str>) -> Result<(Vec<DeviceInfo>, bool)> {
    let only_web = cfg.app.web.is_some() && cfg.app.android.is_none() && cfg.app.ios.is_none();
    // (A browser named is one, whatever else the project tests: phones need not be asked for.)
    let named = device.map(|d| d.split('#').next().unwrap_or(d));
    let browser = named.is_some_and(|n| web::list().iter().any(|b| b.id.eq_ignore_ascii_case(n) || b.name.eq_ignore_ascii_case(n)));
    let platform =
        platform.or(browser.then_some(Platform::Web)).or(cfg.platform).or((only_web && named.is_none()).then_some(Platform::Web));
    // (`chrome#2`: one of several copies of a browser that share out the flows.)
    let (wanted, copy) = match device.and_then(|d| d.split_once('#')) {
        Some((d, n)) if n.parse::<u16>().is_ok() => (Some(d.to_string()), Some(n)),
        _ => (device.map(str::to_string), None),
    };
    let is = |d: &DeviceInfo, w: &str| d.id == w || d.name.eq_ignore_ascii_case(w);
    let matches = |devices: &[DeviceInfo]| -> Vec<DeviceInfo> {
        let mut v: Vec<DeviceInfo> = devices
            .iter()
            .filter(|d| platform.is_none_or(|p| d.platform == p))
            .filter(|d| wanted.as_ref().is_none_or(|w| is(d, w)))
            .filter(|d| {
                // Without an explicit platform, prefer one the app is configured for.
                platform.is_some() || cfg.app_id(d.platform).is_some() || cfg.app.is_empty() && d.platform != Platform::Web
            })
            .cloned()
            .collect();
        // The configured `device` comes first; the others stay as fallbacks for when it is in use.
        if let Some(w) = cfg.device.as_deref().filter(|_| wanted.is_none()) {
            v.sort_by_key(|d| !is(d, w));
        }
        if let Some(n) = copy {
            v.iter_mut().for_each(|d| *d = web::copy(d, n));
        }
        v
    };
    // Physical iPhones are only looked up (slow) when no emulator or simulator matches.
    let web = platform == Some(Platform::Web);
    let mut devices = if web { web::list() } else { list(false) };
    let mut picks = matches(&devices);
    if web && devices.is_empty() {
        bail!("no browser found. Install Chrome, Edge, Brave or Chromium, or set CHROME_PATH to the program of one.");
    }
    if picks.is_empty() && !matches!(platform, Some(Platform::Android | Platform::Web)) {
        devices = list(true);
        picks = matches(&devices);
    }
    // (A browser is of no use for testing an app on a phone.)
    if devices.is_empty() || picks.is_empty() && wanted.is_none() && devices.iter().all(|d| d.platform == Platform::Web) {
        bail!(
            "no devices found. Start an Android emulator (`adb devices`) or boot an iOS simulator (`xcrun simctl boot <name>`). For a web app, set `app.web.url` in graphene.yaml or pass `--app http://localhost:3000`. Run `graphene doctor` for details."
        );
    }
    if picks.is_empty() {
        let fits: Vec<&DeviceInfo> = devices.iter().filter(|d| platform.is_none_or(|p| d.platform == p)).collect();
        let shown = if fits.is_empty() { devices.iter().collect() } else { fits };
        let list: Vec<String> = shown.iter().map(|d| format!("  {} ({}): {}", d.name, d.platform, d.id)).collect();
        let what = match (&wanted, platform) {
            (Some(w), Some(p)) => format!("there is no {p} device called \"{w}\" that is running"),
            (Some(w), None) => format!("there is no device called \"{w}\" that is running"),
            (None, Some(p)) => format!("no {p} device is running"),
            (None, None) => "none of the running devices is one this project has an app for".into(),
        };
        bail!("{what}. There are:\n{}\nName one of them with -d, by its name or its id.", list.join("\n"));
    }
    Ok((picks, device.is_some()))
}

fn open(info: DeviceInfo, cfg: &Config) -> Result<Box<dyn Device>> {
    Ok(match info.platform {
        Platform::Android => Box::new(android::Android::new(info)?),
        Platform::Ios => Box::new(ios::Ios::new(info)?),
        Platform::Web => Box::new(web::Web::new(info, cfg)?),
    })
}

/// Pick and connect to a device, without claiming it (for looking at a device, not testing on it).
pub fn connect(cfg: &Config, platform: Option<Platform>, device: Option<&str>) -> Result<Box<dyn Device>> {
    let (picks, _) = candidates(cfg, platform, device)?;
    open(picks.into_iter().next().expect("candidates are never empty"), cfg)
}

/// Pick a device no other graphene process is testing on, claim it for `run` and connect to it. A named device
/// that is in use is an error (never another device instead); otherwise the first free one is taken.
pub fn connect_claimed(
    cfg: &Config,
    platform: Option<Platform>,
    device: Option<&str>,
    run: &str,
) -> Result<(Box<dyn Device>, crate::claim::Claim)> {
    let (picks, named) = candidates(cfg, platform, device)?;
    let mut busy = vec![];
    for info in picks.into_iter().take(if named { 1 } else { usize::MAX }) {
        // (Every run has a browser of its own: many can use the same one at once, and none needs a claim.)
        if info.platform == Platform::Web {
            return Ok((open(info, cfg)?, crate::claim::Claim::none()));
        }
        match crate::claim::take(&info.id, &info.name, run) {
            Ok(claim) => return Ok((open(info, cfg)?, claim)),
            Err(e) if e.downcast_ref::<crate::claim::Busy>().is_some() => busy.push(e.to_string()),
            // Not that the device is in use: the folder of claims cannot be written.
            Err(e) => {
                return Err(e.context(format!(
                    "could not note that this run uses {} in {} (where graphene keeps which device each run uses)",
                    info.name,
                    crate::claim::dir().display()
                )));
            }
        }
    }
    if named {
        bail!("{}. Name another device, or wait for that run to finish.", busy.join("; "));
    }
    bail!("every device that fits is in use by another graphene run: {}. Boot another simulator or emulator, or wait.", busy.join("; "))
}

/// Copy a folder tree (files, folders, symlinks). `to` must not exist yet.
pub fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let ft = e.file_type()?;
        if ft.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if ft.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Empty a folder, keeping the folder itself.
pub fn empty_dir(dir: &std::path::Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if e.file_type()?.is_dir() { std::fs::remove_dir_all(e.path())? } else { std::fs::remove_file(e.path())? }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_empties_trees() {
        let root = std::env::temp_dir().join(format!("graphene-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(a.join("Library/Preferences")).unwrap();
        std::fs::write(a.join("Library/Preferences/app.plist"), "signed-in").unwrap();
        std::fs::write(a.join("top.db"), "rows").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("top.db", a.join("link")).unwrap();
        copy_tree(&a, &b).unwrap();
        assert_eq!(std::fs::read_to_string(b.join("Library/Preferences/app.plist")).unwrap(), "signed-in");
        #[cfg(unix)]
        assert_eq!(std::fs::read_link(b.join("link")).unwrap(), std::path::PathBuf::from("top.db"));
        empty_dir(&a).unwrap();
        assert!(a.is_dir() && std::fs::read_dir(&a).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
