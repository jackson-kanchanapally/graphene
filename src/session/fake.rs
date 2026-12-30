//! A phone made of plain data, to test what a session makes of what a device says: screens with elements, taps that
//! lead from one to another, and an app that closes, freezes or goes away with its phone.

use super::*;
use crate::device::{Arg, CrashReport, DeviceInfo};
use std::sync::{Arc, Mutex};

pub const APP: &str = "com.example.shop";
const SIZE: (i32, i32) = (1080, 2400);

/// What a tap on an element does.
#[derive(Clone)]
pub enum Then {
    /// Another screen comes, after so many milliseconds.
    Show(&'static str, u64),
    /// The app crashes, with a report of it or without.
    Crash(bool),
    /// The phone is switched off.
    Off,
}

#[derive(Default)]
pub struct State {
    screens: Vec<(&'static str, Vec<Element>)>,
    taps: Vec<(&'static str, Then)>,
    now: &'static str,
    next: Option<(Instant, &'static str)>,
    running: bool,
    in_front: bool,
    off: bool,
    /// How long the app takes to open.
    pub opens_in: Duration,
    crashes: Vec<CrashReport>,
    /// What was tapped and typed, in order.
    pub did: Vec<String>,
}

impl State {
    fn elements(&mut self) -> Vec<Element> {
        if let Some((_, to)) = self.next.filter(|(at, _)| Instant::now() >= *at) {
            (self.now, self.next) = (to, None);
        }
        self.screens.iter().find(|(name, _)| *name == self.now).map(|(_, els)| els.clone()).unwrap_or_default()
    }

    fn then(&mut self, then: Then) {
        match then {
            Then::Show(screen, ms) => self.next = Some((Instant::now() + Duration::from_millis(ms), screen)),
            Then::Crash(report) => {
                (self.running, self.in_front, self.now) = (false, false, "home");
                if report {
                    self.crashes.push(CrashReport {
                        kind: "crash".into(),
                        summary: "IllegalStateException: no price".into(),
                        details: format!("FATAL EXCEPTION: main\nProcess: {APP}\nat com.example.shop.Cart.total(Cart.java:12)"),
                        at_ms: Some(util::now_ms()),
                    });
                }
            }
            Then::Off => self.off = true,
        }
    }
}

struct Phone {
    info: DeviceInfo,
    state: Arc<Mutex<State>>,
}

impl Phone {
    fn state(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        let s = self.state.lock().unwrap();
        if s.off {
            bail!("device offline");
        }
        Ok(s)
    }
}

impl Device for Phone {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn gone(&mut self) -> Option<String> {
        self.state().is_err().then(|| "the phone is not there any more".into())
    }
    fn screen_size(&mut self) -> Result<(i32, i32)> {
        Ok(SIZE)
    }
    fn density(&mut self) -> f32 {
        3.0
    }
    fn hierarchy(&mut self) -> Result<Vec<Element>> {
        Ok(self.state()?.elements())
    }
    fn screenshot(&mut self) -> Result<Vec<u8>> {
        bail!("this phone takes no pictures")
    }
    fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        let mut s = self.state()?;
        let hit = s
            .elements()
            .into_iter()
            .rev()
            .find(|e| e.clickable && e.bounds.contains(&Rect { x1: x, y1: y, x2: x, y2: y }))
            .map(|e| e.label());
        s.did.push(format!("tap {}", hit.as_deref().unwrap_or("nothing")));
        if let Some(then) = s.taps.iter().find(|(label, _)| hit.as_deref() == Some(*label)).map(|(_, t)| t.clone()) {
            s.then(then);
        }
        Ok(())
    }
    fn long_press(&mut self, x: i32, y: i32, _ms: u64) -> Result<()> {
        self.tap(x, y)
    }
    fn swipe(&mut self, _from: (i32, i32), _to: (i32, i32), _ms: u64) -> Result<()> {
        self.state().map(|mut s| s.did.push("swipe".into()))
    }
    fn input_text(&mut self, text: &str) -> Result<()> {
        self.state().map(|mut s| s.did.push(format!("type {text}")))
    }
    fn clear_text(&mut self, _chars: usize) -> Result<()> {
        self.state().map(|mut s| s.did.push("clear".into()))
    }
    fn press(&mut self, key: Key) -> Result<()> {
        let mut s = self.state()?;
        if key == Key::Home {
            (s.in_front, s.now) = (false, "home");
        }
        Ok(())
    }
    fn launch(&mut self, _app: &str, _clear_state: bool) -> Result<()> {
        let wait = self.state()?.opens_in;
        std::thread::sleep(wait);
        let mut s = self.state()?;
        (s.running, s.in_front) = (true, true);
        s.now = s.screens[0].0;
        Ok(())
    }
    fn next_launch(&mut self, _args: &[(String, Arg)]) {}
    fn stop(&mut self, _app: &str) -> Result<()> {
        let mut s = self.state()?;
        (s.running, s.in_front, s.now) = (false, false, "home");
        Ok(())
    }
    fn install(&mut self, _path: &str) -> Result<()> {
        Ok(())
    }
    fn open_link(&mut self, _url: &str) -> Result<()> {
        Ok(())
    }
    fn is_running(&mut self, _app: &str) -> Result<bool> {
        Ok(self.state()?.running)
    }
    fn in_foreground(&mut self, _app: &str) -> Result<Option<bool>> {
        Ok(Some(self.state()?.in_front))
    }
    fn begin_crash_watch(&mut self, _app: &str) -> Result<()> {
        Ok(())
    }
    fn collect_crashes(&mut self, _app: &str) -> Result<Vec<CrashReport>> {
        Ok(std::mem::take(&mut self.state()?.crashes))
    }
    fn set_proxy(&mut self, _port: Option<u16>, _service: &str) -> Result<()> {
        Ok(())
    }
    fn install_ca(&mut self, _pem_path: &str) -> Result<String> {
        Ok(String::new())
    }
}

/// An element: `[Buy]` is a button, `(Buy)` one that is disabled, `<Name>` a field, and anything else text.
fn element(what: &str, row: i32) -> Element {
    let inner = |a: char, b: char| what.strip_prefix(a).and_then(|w| w.strip_suffix(b));
    let bounds = Rect { x1: 40, y1: 200 + row * 160, x2: 1040, y2: 330 + row * 160 };
    let base = Element { bounds, enabled: true, class: "android.widget.TextView".into(), ..Default::default() };
    match (inner('[', ']'), inner('(', ')'), inner('<', '>')) {
        (Some(text), ..) => Element { text: text.into(), clickable: true, class: "android.widget.Button".into(), ..base },
        (_, Some(text), _) => Element { text: text.into(), clickable: true, enabled: false, class: "android.widget.Button".into(), ..base },
        (.., Some(name)) => {
            let password = name == "Password";
            Element { desc: name.into(), clickable: true, editable: true, password, class: "android.widget.EditText".into(), ..base }
        }
        _ => Element { text: what.into(), ..base },
    }
}

/// A session with the app open on the first of these screens. (The folder is deleted by its owner.)
pub fn session(name: &str, screens: &[(&'static str, &[&str])], taps: &[(&'static str, Then)]) -> (Session, Arc<Mutex<State>>) {
    let screens = screens.iter().map(|(n, els)| (*n, els.iter().zip(0..).map(|(e, row)| element(e, row)).collect())).collect();
    let state = Arc::new(Mutex::new(State { screens, taps: taps.to_vec(), now: "home", ..Default::default() }));
    let root = std::env::temp_dir().join(format!("graphene-fake-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut cfg = Config { root, ..Default::default() };
    cfg.timeouts = crate::config::Timeouts { element_ms: 400, settle_ms: 200, poll_ms: 10, launch_ms: 1000, stable_ms: 40 };
    let info = DeviceInfo {
        id: name.into(),
        platform: Platform::Android,
        name: "A phone".into(),
        os_version: "16".into(),
        kind: "emulator".into(),
    };
    let opts = StartOptions { name: name.into(), app: Some(APP.into()), mode: "flows".into(), no_network: true, ..Default::default() };
    let phone = Box::new(Phone { info, state: state.clone() });
    let mut s = Session::start_on(cfg, opts, phone, crate::claim::Claim::none()).unwrap();
    s.quiet = true;
    assert!(s.perform(&Action::Launch { clear_state: false }).ok);
    (s, state)
}
