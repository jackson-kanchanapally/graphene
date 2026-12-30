//! What is on the screen: reading it, waiting until it is still, and saying what is there.

use super::*;

/// What a button or field is called, digits as `#`. (A field by its name, not by what was typed into it.)
pub(super) fn control_label(e: &Element) -> String {
    let named = || [e.desc.trim(), e.short_id()].into_iter().find(|s| !s.is_empty()).map(str::to_string);
    let l = if e.editable || e.password { named().unwrap_or_else(|| e.short_class().to_string()) } else { e.label() };
    let l: String = l.split_whitespace().collect::<Vec<_>>().join(" ");
    let l: String = l.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
    crate::util::short(&l, 40)
}

/// Is this one of three or more controls side by side (tabs, segments, a keypad)? Tapping the selected one again
/// rightly does nothing.
pub(super) fn in_a_row(e: &Element, els: &[Element]) -> bool {
    let same_row = |o: &&Element| o.clickable && (o.bounds.center().1 - e.bounds.center().1).abs() * 4 < e.bounds.h().max(1);
    let row: Vec<&Element> = els.iter().filter(same_row).collect();
    let on = |o: &Element| o.selected || o.checked == Some(true);
    // (Tabs differ in their names, and one of them is on: the button of a card, next to those of other cards, or a button
    // beside the tab that is on, has no such excuse.)
    let others = || row.iter().filter(|o| o.bounds != e.bounds);
    let name = |o: &Element| if o.text.trim().is_empty() { o.desc.trim().to_string() } else { o.text.trim().to_string() };
    let mine = name(e);
    let twin = !mine.is_empty() && others().any(|o| name(o) == mine && o.class == e.class);
    // (An icon without a name beside buttons that have one is no tab of theirs.)
    let alike = others().all(|o| name(o).is_empty() == mine.is_empty());
    // (Tabs and the keys of a keypad are as wide as each other; the buttons of a toolbar are as wide as their names.)
    let even = others().all(|o| (o.bounds.w() - e.bounds.w()).abs() * 8 <= e.bounds.w());
    row.len() >= 3 && !twin && alike && (on(e) || even && !others().any(|o| on(o)))
}

/// How long macOS may take to load its text recognition model.
pub(super) const OCR_LOAD: Duration = Duration::from_secs(90);

/// How long an app may keep a read of its screen waiting before it counts as frozen (Android's limit for a tap).
pub(super) const FROZEN: Duration = Duration::from_secs(5);

/// How long an error message (checks.error_patterns) must stay on screen before a wait for an element gives up
/// early. Long enough for a toast that the app replaces with a retry, short next to a 15-45 s timeout.
pub(super) const ERROR_SHOWN: Duration = Duration::from_millis(2000);

/// Everything that changes while a screen is still moving: which elements, their text and where they are.
/// A ticking timer or clock ("Offer ends in 28:24") must not keep the screen "unsettled": digits are left out, and
/// for text with digits only the position counts, since its width changes with every tick.
/// What an element is and where, as a number: digits that tick (a countdown on a button) left out.
pub(super) fn place(e: &Element) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let label: String = e.label().chars().filter(|c| !c.is_ascii_digit()).collect();
    (&e.class, &e.id, label, e.bounds.x1, e.bounds.y1, e.bounds.x2, e.bounds.y2).hash(&mut h);
    h.finish()
}

/// What is in view, to tell whether a swipe moved it. (A web page lists what is further down as well.)
pub(super) fn in_sight(els: &[Element], screen: (i32, i32)) -> String {
    let shown: Vec<Element> = els.iter().filter(|e| ui::in_view(e, screen)).cloned().collect();
    ui::signature(&shown) + &texts(&shown)
}

/// How long a screen stays the same, at the least, before the app is asked whether it is done.
pub(super) const BRIEFLY: Duration = Duration::from_millis(100);

/// The top of the on-screen keyboard, when one is shown.
pub(super) fn keyboard_top(els: &[Element]) -> Option<i32> {
    let keys: Vec<&Element> = els.iter().filter(|e| e.class == "Key" && e.bounds.h() > 0).collect();
    (keys.len() >= 10).then(|| keys.iter().map(|e| e.bounds.y1).min().unwrap_or(0))
}

/// What a screen looks like for telling whether it is still: its layout, as a number.
pub(super) fn still_sig(els: &[Element]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    layout(els).hash(&mut h);
    h.finish()
}

pub(super) fn layout(els: &[Element]) -> String {
    let mut out = ui::signature(els);
    for e in els {
        let r = e.bounds;
        let text: String = e.text.chars().filter(|c| !c.is_ascii_digit()).collect();
        if text.len() == e.text.len() {
            out.push_str(&format!("|{},{},{},{}:{text}", r.x1, r.y1, r.x2, r.y2));
        } else {
            out.push_str(&format!("|{},{}:{text}", r.x1, r.y1));
        }
    }
    out
}

/// Some element sticks out past the left or right edge of the screen: a push or swipe transition still in
/// progress (or a carousel, which only costs the longer wait).
pub(super) fn off_side_edge(els: &[Element], width: i32) -> bool {
    width > 0
        && els.iter().any(|e| {
            let r = e.bounds;
            r.x2 > r.x1 && ((r.x1 < -2 && r.x2 > 0) || (r.x1 < width && r.x2 > width + 2))
        })
}

pub(super) fn texts(els: &[Element]) -> String {
    els.iter().filter(|e| !e.text.is_empty()).map(|e| e.text.as_str()).collect::<Vec<_>>().join("\u{1}")
}

/// Each once, in the order first seen, with how many there are when more than one: one button per row of a list
/// (`"Remove" (100x19pt) ×3`) is not three names.
pub(super) fn same_counted<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen: Vec<(&str, usize)> = vec![];
    for it in items {
        match seen.iter_mut().find(|(s, _)| *s == it) {
            Some((_, n)) => *n += 1,
            None => seen.push((it, 1)),
        }
    }
    seen.into_iter().map(|(s, n)| if n > 1 { format!("{s} ×{n}") } else { s.to_string() }).collect()
}

/// A text read from a picture, as an element in device coordinates.
impl Session {
    pub fn screen_size(&mut self) -> Result<(i32, i32)> {
        // (On a phone, a web page that is too wide is shrunk: more of it fits.)
        if let Some(s) = self.screen.filter(|_| !self.is_web()) {
            return Ok(s);
        }
        let s = self.device.screen_size()?;
        self.screen = Some(s);
        Ok(s)
    }

    /// Read the screen's elements, noticing when the app kept the read waiting (see `check_frozen`).
    pub(super) fn read_tree(&mut self) -> Result<Vec<Element>> {
        // (Ends whatever waits for something to come up on the screen.)
        if util::stopping() {
            bail!(util::STOPPED);
        }
        let t0 = Instant::now();
        let els = self.device.hierarchy();
        let took = t0.elapsed();
        if took >= FROZEN && self.device.reads_wait_for_app() {
            self.hung = Some(self.hung.map_or(took, |h| h.max(took)));
        }
        els
    }

    /// The app answered a read of its screen only after 5 s or more, while the device answers quickly: its main
    /// thread was blocked. (When the next read is slow too, the device is.)
    pub(super) fn check_frozen(&mut self, step: usize) -> Option<String> {
        let hung = self.hung.take()?;
        let t0 = Instant::now();
        let els = self.device.hierarchy().ok()?;
        if t0.elapsed() > Duration::from_millis(1000) {
            return None;
        }
        let mut f = Finding::new(
            format!("The app froze for {:.0} s", hung.as_secs_f64()),
            Severity::High,
            Category::Anr,
            Owner::Client,
            format!(
                "During this step the app did not respond for {:.1} s: its main (UI) thread was blocked, so taps and scrolling did nothing. \
                 Android offers the user to close an app that ignores a tap for 5 s. Move the work (network, database, files, locks, \
                 heavy computing) off the main thread.",
                hung.as_secs_f64()
            ),
        );
        f.key = format!("froze|{}|{}", ui::screen_name(&els), self.steps.get(step - 1).map(|s| s.action.clone()).unwrap_or_default());
        self.record_finding(f, Some(step), None)
    }

    /// Current hierarchy. Reads are cached until an action changes the screen (or for 2 s), so a step does not
    /// re-read what the previous step just settled on; lookups that miss re-read before giving up.
    pub fn hierarchy(&mut self) -> Result<Vec<Element>> {
        if let Some((t, els)) = &self.cache {
            if t.elapsed() < Duration::from_millis(2000) {
                return Ok(els.clone());
            }
        }
        let els = self.read_tree()?;
        self.cache = Some((Instant::now(), els.clone()));
        self.note_seen(&els, Instant::now());
        Ok(els)
    }

    /// Remember when the screen first looked like `els` (kept while it stays that way).
    pub(super) fn note_seen(&mut self, els: &[Element], at: Instant) {
        let sig = still_sig(els);
        if self.seen.is_none_or(|(s, _)| s != sig) {
            self.seen = Some((sig, at));
        }
        // (What turns is a little wider or narrower at each look: a spinner is known by its middle.)
        let turning = std::mem::take(&mut self.turning);
        self.turning = els
            .iter()
            .filter(|e| e.is_spinner())
            .map(|e| {
                let c = e.bounds.center();
                let before = turning.iter().find(|((x, y), _)| (x - c.0).abs() <= 12 && (y - c.1).abs() <= 12);
                (c, before.map_or(at, |(_, t)| *t))
            })
            .collect();
        let was = std::mem::take(&mut self.placed);
        self.placed = els.iter().map(place).map(|p| (p, was.get(&p).copied().unwrap_or(at))).collect();
    }

    pub(super) fn invalidate(&mut self) {
        self.cache = None;
        self.shot = None;
    }

    /// Wait until the screen has stayed the same, positions included, long enough to count as settled (or
    /// `settle_ms` passes). `before` is the layout from before the action, when known.
    ///
    /// Two equal reads are not enough: during an iOS push the old screen sits still at its parallax offset until
    /// the transition ends, and checking that frame gives false "cut off" and "overlap" findings. So the screen
    /// must stay still for `stable_ms` while it has not reacted to the action yet (a reply may still be on its
    /// way) or while elements stick out past a side edge (a transition in progress). Once it has changed and
    /// nothing sticks out, 30% of that is enough (150 ms by default: three equal reads), and less where the page itself
    /// says that it is done.
    pub fn settle(&mut self, before: Option<String>) -> Result<Vec<Element>> {
        self.invalidate();
        let width = self.screen_size().map(|s| s.0).unwrap_or(0);
        let t = &self.cfg.timeouts;
        let (poll, stable) = (Duration::from_millis(t.poll_ms), Duration::from_millis(t.stable_ms));
        let deadline = Instant::now() + Duration::from_millis(t.settle_ms);
        std::thread::sleep(poll.min(Duration::from_millis(300)));
        let mut read_at = Instant::now();
        let mut last = self.read_tree()?;
        self.note_seen(&last, read_at);
        let mut state = layout(&last);
        let mut changed = before.is_some_and(|b| b != state);
        // `launch` has been watching the first screen already: count from when it appeared.
        let shown = self.launched.take().and(self.seen).filter(|(s, _)| *s == still_sig(&last));
        let mut since = shown.map_or(read_at, |(_, t)| t);
        while Instant::now() < deadline {
            // Reads start at most every poll_ms; a slow read (idb CLI ~250 ms) already counts as the wait.
            std::thread::sleep(poll.saturating_sub(read_at.elapsed()));
            read_at = Instant::now();
            let Ok(next) = self.read_tree() else { continue };
            self.note_seen(&next, read_at);
            let next_state = layout(&next);
            if next_state != state {
                since = read_at;
                state = next_state;
                changed = true;
            }
            last = next;
            let needed = if changed && !off_side_edge(&last, width) { stable * 3 / 10 } else { stable };
            let same_for = read_at.duration_since(since);
            if same_for >= needed || changed && same_for >= BRIEFLY && self.at_rest(&last) {
                break;
            }
        }
        self.cache = Some((Instant::now(), last.clone()));
        Ok(last)
    }

    /// Was this on the screen already before the last action?
    pub(super) fn was_shown(&mut self, sel: &Selector) -> bool {
        let screen = self.screen_size().unwrap_or((i32::MAX, i32::MAX));
        self.acted.as_ref().is_some_and(|(_, els)| {
            els.as_ref().is_none_or(|els| ui::find(els, sel, screen).is_some() || ui::find_anywhere(els, sel).is_some())
        })
    }

    /// Wait for the server to answer what the app has asked it since the last action, as far as the device can tell (web
    /// pages can). `false`: there was nothing to wait for, and the screen is what it was.
    pub(super) fn wait_for_answers(&mut self, until: Instant) -> Result<bool> {
        let Some(since) = self.acted.as_ref().map(|(t, _)| *t).filter(|_| self.is_web()) else { return Ok(false) };
        let mut waited = false;
        loop {
            let open: Vec<String> = self.device.unanswered(since).into_iter().filter(|c| !self.endless.contains(c)).collect();
            if open.is_empty() {
                return Ok(waited);
            }
            waited = true;
            let was = layout(&self.hierarchy()?);
            while !util::stopping() && Instant::now() < until && self.device.unanswered(since).iter().any(|c| open.contains(c)) {
                std::thread::sleep(Duration::from_millis(30));
            }
            if Instant::now() >= until {
                self.endless.extend(self.device.unanswered(since));
                self.invalidate();
                return Ok(true);
            }
            // (What the page makes of the answer, which may be to ask for more.)
            self.settle(Some(was))?;
        }
    }

    /// Does the app say that it is done with what it was doing (web pages can)? Never when `stable_ms` was raised: then
    /// it is waited for in full.
    pub(super) fn at_rest(&mut self, els: &[Element]) -> bool {
        self.cfg.timeouts.stable_ms <= crate::config::Timeouts::default().stable_ms
            && !els.iter().any(Element::is_loading)
            && self.device.at_rest()
    }

    /// What can be seen, for an error message.
    pub(super) fn on_screen(&self, els: &[Element], screen: (i32, i32)) -> String {
        let list: Vec<String> =
            ui::interesting(els, screen).iter().take(20).map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect();
        format!("on screen are {}", list.join(", "))
    }

    /// Text found in a screenshot by text recognition, as elements in device coordinates. For UI the
    /// accessibility tree does not expose.
    pub(super) fn recognized_elements(&mut self) -> Result<Vec<Element>> {
        use std::sync::mpsc::RecvTimeoutError::Timeout;
        let (rx, mut last, mut told) = (self.start_reading()?, None, false);
        loop {
            match rx.recv_timeout(if told { OCR_LOAD * 2 } else { Duration::from_secs(4) }) {
                Ok(r) => last = Some(r),
                Err(Timeout) if !told => {
                    told = true;
                    self.log(
                        "       (macOS is loading its text reader, to find the keys: up to a minute the first time. Please touch nothing)",
                    );
                }
                // (The last one is the exact one.)
                Err(_) => return last.context("text recognition stopped")?,
            }
        }
    }

    /// Take a screenshot and read its text in the background: its words at once, then everything exactly, which can
    /// take most of a minute the first time (macOS loads the model), and the element may well appear meanwhile.
    pub(super) fn start_reading(&mut self) -> Result<std::sync::mpsc::Receiver<Result<Vec<Element>>>> {
        if std::env::var("GRAPHENE_OCR").is_ok_and(|v| v == "0") {
            bail!("text recognition is off (GRAPHENE_OCR=0)");
        }
        let png = self.device.screenshot()?;
        if device::ocr::is_blank(&png) {
            bail!("nothing is drawn on the screen");
        }
        let scale = self.device.screenshot_scale().max(0.01);
        let element = move |(text, r): (String, Rect)| Element {
            text,
            class: "RecognizedText".into(),
            bounds: r.scale(1.0 / scale),
            clickable: true,
            enabled: true,
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let all = |found: Vec<(String, Rect)>| found.into_iter().map(element).collect::<Vec<_>>();
            if let Ok(words) = device::ocr::read_words(&png) {
                // (Nobody is waiting any more when this fails.)
                if tx.send(Ok(all(words))).is_err() {
                    return;
                }
            }
            let _ = tx.send(device::ocr::read_text(&png).map(all));
        });
        Ok(rx)
    }

    pub fn holds(&mut self, c: &crate::flow::Cond) -> Result<bool> {
        use crate::flow::Cond;
        Ok(match c {
            Cond::Visible(s) => self.shows(s, true),
            Cond::NotVisible(s) => self.shows(s, false),
            Cond::Platform(p) => self.device.platform().to_string().eq_ignore_ascii_case(p),
            Cond::True(x) => self.run_script(x)?.truthy,
            Cond::Late(l) => {
                for c in l.conditions(&self.live)? {
                    if !self.holds(&c)? {
                        return Ok(false);
                    }
                }
                true
            }
        })
    }

    /// Does the screen show (or, with `want` false, not show) the element? For steps that depend on it: waits for a
    /// screen that is still changing or loading, not for one that has been still for a while.
    pub fn shows(&mut self, sel: &Selector, want: bool) -> bool {
        const MOST: Duration = Duration::from_millis(7000);
        const STILL: Duration = Duration::from_millis(1500);
        let t0 = Instant::now();
        let Ok(screen) = self.screen_size() else { return !want };
        loop {
            let Ok(els) = self.hierarchy() else { return !want };
            if ui::find(&els, sel, screen).is_some() == want {
                return true;
            }
            let still = self.seen.is_some_and(|(_, since)| since.elapsed() >= STILL);
            if t0.elapsed() >= MOST || still && !els.iter().any(Element::is_spinner) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
            self.invalidate();
        }
    }

    /// Is `sel` on screen within `ms`? Records no step and no finding.
    pub fn visible_within(&mut self, sel: &Selector, ms: u64) -> bool {
        let was = std::mem::replace(&mut self.healable, false);
        let found = self.resolve(sel, ms, false).is_ok_and(|(e, _)| e.is_some());
        self.healable = was;
        found
    }

    /// The current screen's name and its elements as a numbered listing.
    pub fn screen_listing(&mut self) -> (String, String) {
        let els = self.hierarchy().unwrap_or_default();
        let screen = self.screen_size().unwrap_or((1080, 2400));
        (ui::screen_name(&els), ui::listing(&ui::interesting(&els, screen)))
    }

    /// Numbered listing of the current screen; stores it for element selectors.
    pub fn describe_screen(&mut self) -> Result<String> {
        self.cache = None;
        let els = self.hierarchy()?;
        let screen = self.screen_size()?;
        let list: Vec<Element> = ui::interesting(&els, screen).into_iter().cloned().collect();
        let refs: Vec<&Element> = list.iter().collect();
        let text =
            format!("Screen \"{}\" ({}x{}), {} elements:\n{}", ui::screen_name(&els), screen.0, screen.1, list.len(), ui::listing(&refs));
        self.listing = list;
        Ok(text)
    }

    /// A loading indicator on the last screen of a test gets the time a slow screen may take. One that is still turning
    /// then is reported (`true`): the test is over, and nobody else would see it.
    pub fn await_loading(&mut self) -> bool {
        let slow = self.cfg.checks.slow_screen_ms;
        let limit = Duration::from_millis(slow);
        let Some(last) = self.steps.last().map(|s| s.index) else { return false };
        if slow == 0 || self.stopped || self.away.is_some() {
            return false;
        }
        while !util::stopping() {
            self.invalidate();
            let Ok(els) = self.hierarchy() else { return false };
            let Some(since) = self.turning.iter().map(|(_, t)| *t).min() else { return false };
            if since.elapsed() >= limit {
                let ids = self.still_loading(&els, last);
                if let Some(s) = self.steps.get_mut(last - 1) {
                    s.findings.extend(ids);
                }
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        false
    }

    pub(super) fn still_loading(&mut self, els: &[Element], step: usize) -> Option<String> {
        let slow = self.cfg.checks.slow_screen_ms;
        let stuck = self.turning.iter().map(|(_, t)| t.elapsed()).max().filter(|_| els.iter().any(|e| e.is_spinner()));
        if let Some(t) = stuck.filter(|t| slow > 0 && t.as_millis() as u64 >= slow) {
            let screen = ui::screen_name(els);
            let mut f = Finding::new(
                format!("Still loading after {:.0} s", t.as_secs_f64()),
                Severity::Medium,
                Category::Performance,
                Owner::Unknown,
                format!(
                    "The loading indicator on this screen had been turning for {:.1} s when graphene looked (checks.slow_screen_ms: {slow}). \
                     Check for a request that never finishes or whose failure is not handled, and give the user a way out (a timeout, a retry).",
                    t.as_secs_f64()
                ),
            );
            f.key = format!("still-loading|{screen}|{}", self.flow.clone().unwrap_or_default());
            return self.record_finding(f, Some(step), None);
        }
        None
    }

    /// Labels of the buttons and fields on screen, digits as `#`, for comparing screens between runs.
    pub(super) fn controls(&mut self, els: &[Element]) -> Vec<String> {
        let Ok(screen) = self.screen_size() else { return vec![] };
        // (The keys of the keyboard are not the app's.)
        let keys = keyboard_top(els).unwrap_or(i32::MAX);
        let mut out: Vec<String> = ui::interesting(els, screen)
            .into_iter()
            .filter(|e| e.bounds.y1 < keys)
            .filter(|e| (e.clickable || e.editable) && !e.password)
            .map(control_label)
            .filter(|l| !l.is_empty())
            .collect();
        out.sort();
        out.dedup();
        out.truncate(60);
        out
    }
}
