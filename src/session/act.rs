//! Doing what a step says: taps, swipes, typing, scrolling.

use super::*;

/// The distance between two places on earth.
pub(super) fn metres(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la, lb) = (a.0.to_radians(), b.0.to_radians());
    let (dla, dlo) = ((lb - la) / 2.0, (b.1 - a.1).to_radians() / 2.0);
    let h = dla.sin().powi(2) + la.cos() * lb.cos() * dlo.sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().min(1.0).asin()
}

/// A flicked iOS list glides on as far as its speed takes it in this time (`UIScrollView.DecelerationRate.normal`).
pub(super) const GLIDE_MS: i32 = 500;

/// How long an app gets to react to a tap before it counts as lost.
pub(super) const UNANSWERED: Duration = Duration::from_millis(1500);

/// A tap on a button that has had no effect yet.
pub(super) struct Unanswered {
    pub(super) step: usize,
    pub(super) label: String,
    pub(super) at: (i32, i32),
    /// It opens a menu: tapped twice, nothing else can have come of it.
    pub(super) menu: bool,
    pub(super) state: u64,
    pub(super) calls: usize,
    pub(super) when: Instant,
    pub(super) again: bool,
}

pub(super) struct QuietTap {
    pub(super) step: usize,
    pub(super) label: String,
    /// The screen it was tapped on, as a fingerprint.
    pub(super) screen: u64,
    /// How many API calls had been captured.
    pub(super) calls: usize,
    pub(super) at: Instant,
}

/// Is some text between `area` (top, bottom) before a swipe still there after it, so that no row was skipped?
pub(super) fn rows_in_common(before: &[Element], after: &[Element], area: (i32, i32)) -> bool {
    let rows = |els: &[Element]| -> std::collections::HashSet<String> {
        els.iter().filter(|e| e.bounds.y1 >= area.0 && e.bounds.y2 <= area.1).map(|e| e.label()).filter(|l| !l.is_empty()).collect()
    };
    !rows(before).is_disjoint(&rows(after))
}

/// The lists that are only a part of the screen and can be scrolled for themselves, the largest one last.
pub(super) fn lists_in(els: &[Element], screen: (i32, i32), vertical: bool) -> Vec<Element> {
    // (Where a swipe over the screen begins and ends: a list that is there has been scrolled by it.)
    let (w, h) = screen;
    let ends = if vertical { [(w / 2, h * 22 / 100), (w / 2, h * 82 / 100)] } else { [(w * 2 / 10, h / 2), (w * 8 / 10, h / 2)] };
    let part = |b: &Rect| b.w() > 40 && b.h() > 40 && !ends.iter().all(|(x, y)| (b.x1..b.x2).contains(x) && (b.y1..b.y2).contains(y));
    let mut lists: Vec<Element> = els.iter().filter(|e| e.scrollable && part(&e.bounds)).cloned().collect();
    lists.sort_by_key(|e| e.bounds.area());
    lists.drain(..lists.len().saturating_sub(5));
    lists
}

/// How long a list that was scrolled to its end gets to show more, when nothing says that more is coming.
pub(super) const MORE: Duration = Duration::from_millis(1200);

/// A script other than Latin in what a field shows, when ASCII was typed into it: its name.
pub(super) fn foreign_script(shown: &str) -> Option<&'static str> {
    shown
        .chars()
        .find(|c| c.is_alphanumeric() && *c as u32 >= 0x0370)
        .map(|c| match c as u32 {
            0x0900..=0x097F => "Devanagari",
            0x0980..=0x09FF => "Bengali",
            0x0B80..=0x0BFF => "Tamil",
            0x0C00..=0x0C7F => "Telugu",
            0x0600..=0x06FF => "Arabic",
            0x0400..=0x04FF => "Cyrillic",
            0x3040..=0x30FF | 0x4E00..=0x9FFF => "Japanese or Chinese",
            0xAC00..=0xD7AF => "Korean",
            _ => "non-Latin",
        })
        .filter(|_| shown.chars().filter(|c| c.is_alphanumeric()).all(|c| c as u32 >= 0x0370))
}

/// Is each key of `keys` still where it was?
pub(super) fn same_keys(
    before: &std::collections::HashMap<char, (i32, i32)>,
    now: &std::collections::HashMap<char, (i32, i32)>,
    keys: &str,
) -> bool {
    keys.chars().all(|c| matches!((before.get(&c), now.get(&c)), (Some(a), Some(b)) if (a.0 - b.0).abs() <= 8 && (a.1 - b.1).abs() <= 8))
}

impl Session {
    /// Where each key of `keys` is on screen: single-character elements first, then text recognition, which
    /// also places the digits a phone-style keypad hides (see `ocr::keypad_digits`).
    pub(super) fn keypad_keys(&mut self, keys: &str) -> Result<std::collections::HashMap<char, (i32, i32)>> {
        let mut map = std::collections::HashMap::new();
        let single = |s: &str| {
            let mut cs = s.trim().chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        for e in self.hierarchy()? {
            if let Some(c) = single(&e.text).or_else(|| single(&e.desc)).filter(|_| e.enabled) {
                map.entry(c).or_insert(e.bounds.center());
            }
        }
        if keys.chars().all(|c| map.contains_key(&c)) {
            return Ok(map);
        }
        let found: Vec<(String, Rect)> = self.recognized_elements()?.into_iter().map(|e| (e.text, e.bounds)).collect();
        for (c, p) in device::ocr::keypad_digits(&found) {
            map.entry(c).or_insert(p);
        }
        for (t, r) in &found {
            if let Some(c) = single(t) {
                map.entry(c).or_insert(r.center());
            }
        }
        Ok(map)
    }

    /// After typing `text` into the field at `r`: the keyboard of another language turns typed digits and letters
    /// into its own script (१० for 10). Fail with the reason instead of going on with a wrong value.
    pub(super) fn check_typed_script(&mut self, text: &str, r: Rect) -> Result<()> {
        if !text.chars().any(|c| c.is_ascii_alphanumeric()) || !text.is_ascii() {
            return Ok(());
        }
        self.invalidate();
        let (cx, cy) = r.center();
        let els = self.hierarchy()?;
        let field = els.iter().filter(|e| e.editable && !e.password).find(|e| {
            let b = e.bounds;
            b.x1 <= cx && cx <= b.x2 && b.y1 <= cy && cy <= b.y2
        });
        if let Some(f) = field {
            if let Some(other) = foreign_script(&f.text) {
                bail!(
                    "typed \"{}\" but the field shows \"{}\": the device keyboard is set to another language ({other}). \
                     Switch it to English (the globe key, or Settings > General > Keyboard) and run the step again",
                    util::short(text, 40),
                    util::short(&f.text, 40)
                );
            }
        }
        Ok(())
    }

    /// Tap the keypad's submit key: the labelled key right of "0" (DONE, CHECK, PAY…), read from accessibility
    /// or, on pads hidden from it, from a screenshot. An unlabelled key there is not guessed: it is often delete.
    pub(super) fn submit_keypad(&mut self, pos: &std::collections::HashMap<char, (i32, i32)>) -> Result<()> {
        let zero = *pos.get(&'0').context("graphene could not find the keypad's 0 key, next to which its submit key is")?;
        let row = pos.get(&'8').map(|p| (zero.1 - p.1).abs()).filter(|g| *g > 0).unwrap_or(60);
        self.invalidate();
        let labels = |els: Vec<Element>| -> Vec<(String, Rect)> {
            els.into_iter().filter(|e| e.enabled).map(|e| (if e.text.trim().is_empty() { e.desc } else { e.text }, e.bounds)).collect()
        };
        let mut at = device::ocr::submit_key(&labels(self.hierarchy()?), zero, row);
        if at.is_none() {
            if let Ok(r) = self.recognized_elements() {
                at = device::ocr::submit_key(&labels(r), zero, row);
            }
        }
        let (x, y) = at.context(
            "no labelled key right of 0 on the keypad to submit with (an unlabelled one is not guessed: it is often delete). \
             Tap the submit key with a step of its own",
        )?;
        self.device.tap(x, y)
    }

    /// Scroll a vertical list by `by` (positive: further down), slowly enough that it does not glide on.
    pub(super) fn drag_list(&mut self, by: i32) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let from = h / 2 + by / 2;
        self.invalidate();
        self.device.swipe((w / 2, from), (w / 2, from - by), 900)
    }

    /// Scroll the list by `by` (positive: to what is further down) and have it stop there. `false` when the device
    /// can't, and nothing happened.
    pub(super) fn drag_exactly(&mut self, by: i32) -> Result<bool> {
        let (w, h) = self.screen_size()?;
        let by = by.clamp(-h * 66 / 100, h * 66 / 100);
        let from = h * 52 / 100 + by / 2;
        self.invalidate();
        self.device.drag((w / 2, from), (w / 2, from - by))
    }

    /// Scroll the list by about `by` (positive: to what is further down), as far as one flick goes. A list glides on
    /// after a flick for about half a second's worth of its speed.
    pub(super) fn glide(&mut self, by: i32) -> Result<()> {
        const MS: i32 = 300;
        let (w, h) = self.screen_size()?;
        let finger = (by.abs() * MS / (MS + GLIDE_MS)).clamp(h * 8 / 100, h * 6 / 10) * by.signum();
        self.invalidate();
        self.device.swipe((w / 2, h / 2 + finger / 2), (w / 2, h / 2 - finger / 2), MS as u64)
    }

    pub(super) fn swipe_dir(&mut self, d: Dir) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let (from, to) = match d {
            Dir::Up => ((w / 2, h * 7 / 10), (w / 2, h * 3 / 10)),
            Dir::Down => ((w / 2, h * 3 / 10), (w / 2, h * 7 / 10)),
            Dir::Left => ((w * 8 / 10, h / 2), (w * 2 / 10, h / 2)),
            Dir::Right => ((w * 2 / 10, h / 2), (w * 8 / 10, h / 2)),
        };
        self.invalidate();
        self.device.swipe(from, to, 300)
    }

    /// Scroll a list that is only a part of the screen.
    pub(super) fn swipe_in(&mut self, list: Rect, d: Dir) -> Result<()> {
        let (w, h) = self.screen_size()?;
        let r = Rect { x1: list.x1.max(0), y1: list.y1.max(0), x2: list.x2.min(w), y2: list.y2.min(h) };
        let ((x, y), (dx, dy)) = (r.center(), (r.w() * 4 / 10, r.h() * 4 / 10));
        let (from, to) = match d {
            Dir::Up => ((x, y + dy), (x, y - dy)),
            Dir::Down => ((x, y - dy), (x, y + dy)),
            Dir::Left => ((x + dx, y), (x - dx, y)),
            Dir::Right => ((x - dx, y), (x + dx, y)),
        };
        self.invalidate();
        if self.device.drag(from, to)? { Ok(()) } else { self.device.swipe(from, to, 300) }
    }

    /// Wait for what a list loads when its end is reached: a moment, or for as long as something is on its way (up to
    /// `until`). `false` when the screen stayed as it was in `before`.
    pub(super) fn more_comes(&mut self, before: &[Element], since: Instant, until: Instant) -> Result<bool> {
        let brief = Instant::now() + MORE;
        let before = ui::signature(before) + &texts(before);
        loop {
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms.min(150)));
            self.invalidate();
            let els = self.hierarchy()?;
            if ui::signature(&els) + &texts(&els) != before {
                self.settle(None)?;
                return Ok(true);
            }
            let coming = els.iter().any(Element::is_loading) || self.device.unanswered(since).iter().any(|c| !self.endless.contains(c));
            if Instant::now() >= until {
                // (A call that never ends, such as one that waits for news, is not waited for again.)
                self.endless.extend(self.device.unanswered(since));
                return Ok(false);
            }
            if util::stopping() || !coming && Instant::now() >= brief {
                return Ok(false);
            }
        }
    }

    /// Scroll until the element is in view: straight to it where its place is known, else screen by screen, waiting for what
    /// a list still loads and going into the lists within.
    fn scroll_to(&mut self, target: &Selector, dir: Dir, max: usize, el_timeout: u64) -> Result<Option<Rect>> {
        let screen = self.screen_size()?;
        // A web page says where everything on it is. (What it only loads while it is scrolled, it does not.)
        if self.is_web() {
            for _ in 0..5 {
                let els = self.hierarchy()?;
                let Some(e) = ui::find(&els, target, screen).or_else(|| ui::find_anywhere(&els, target)).cloned() else { break };
                let Some(r) = self.device.reveal(&e)? else { break };
                self.invalidate();
                if !r.moved {
                    return Ok(Some(r.bounds));
                }
            }
        }
        let vertical = matches!(dir, Dir::Up | Dir::Down);
        let (top, bottom) = (screen.1 * 12 / 100, screen.1 * 9 / 10);
        let (mut unchanged, mut swipes, mut nudges) = (0, 0, 0);
        // A swipe can carry the list further than one screen, past the target: then look back, in short drags.
        let (mut overshot, mut back) = (false, false);
        // Is the list one that moves with the swipes made for a target whose place is known?
        let mut glides = true;
        // A screen on which nothing moves may have nothing on it yet: it gets the time other steps give it.
        let (began, mut moved) = (Instant::now(), false);
        let deadline = began + Duration::from_millis(el_timeout);
        // A list whose end was reached may be about to load more. And when the screen goes no further, there are
        // the lists inside it: those left to scroll, the largest one last, and the one being scrolled.
        let mut rested = false;
        let mut lists: Option<Vec<Element>> = None;
        let mut inside: Option<Rect> = None;
        while swipes <= max {
            let els = self.hierarchy()?;
            if let Some(e) = ui::find(&els, target, screen) {
                // Bring it fully on screen if it is cut off at the bottom, or under the header after a swipe.
                let off = e.bounds.y2 > bottom || (swipes > 0 && e.bounds.y1 < top);
                if !off || !vertical || nudges >= 3 {
                    return Ok(Some(e.bounds));
                }
                let (found, before, y) = (e.bounds, still_sig(&els), screen.1 / 2);
                let by = (found.center().1 - y).clamp(-screen.1 * 35 / 100, screen.1 * 35 / 100);
                if !self.drag_exactly(by)? {
                    self.drag_list(by)?;
                }
                nudges += 1;
                if still_sig(&self.settle(None)?) == before {
                    return Ok(Some(found));
                }
                continue;
            }
            // (Before anything is scrolled: what the tap before was to open may not have come, and never will.)
            if swipes == 0 && self.unanswered.as_ref().is_some_and(|u| !u.again) {
                if !self.tap_once_more(&els)? {
                    std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
                    self.invalidate();
                }
                continue;
            }
            // Its place further down or up is known: go there in one go.
            if let Some(e) = ui::find_beyond(&els, target, screen).filter(|_| vertical && glides && inside.is_none()) {
                let y = e.bounds.center().1;
                let after = if self.drag_exactly(y - screen.1 / 2)? {
                    self.hierarchy()?
                } else {
                    swipes += 1;
                    self.glide(y - screen.1 / 2)?;
                    self.settle(None)?
                };
                let now = ui::find(&after, target, screen).or_else(|| ui::find_beyond(&after, target, screen));
                glides = now.is_some_and(|e| (e.bounds.center().1 - y).abs() > 20);
                continue;
            }
            let before = in_sight(&els, screen);
            let on = if matches!(dir, Dir::Up) { 1 } else { -1 };
            if let Some(list) = inside {
                self.swipe_in(list, dir)?;
            } else if back {
                self.drag_list(-on * screen.1 * 3 / 10)?;
            } else if !(vertical && self.drag_exactly(on * screen.1 * 6 / 10)?) {
                self.swipe_dir(dir)?;
            }
            let after = self.settle(Some(layout(&els)))?;
            swipes += 1;
            overshot |= !back && vertical && !rows_in_common(&els, &after, (top, bottom));
            if in_sight(&after, screen) == before {
                unchanged += 1;
                if unchanged >= 2 && moved && !rested {
                    rested = true;
                    if self.more_comes(&after, began, Instant::now() + Duration::from_millis(el_timeout))? {
                        unchanged = 0;
                    }
                    continue;
                }
                if unchanged >= 2 {
                    if lists.is_none() && !back {
                        lists = Some(lists_in(&after, screen, vertical));
                    }
                    if let Some(list) = lists.as_mut().and_then(Vec::pop) {
                        // (On a web page, one that is further up or down than what is in view.)
                        let shown = if self.is_web() { self.device.reveal(&list)?.map(|r| r.bounds) } else { None };
                        self.invalidate();
                        inside = Some(shown.unwrap_or(list.bounds));
                        (unchanged, rested) = (0, false);
                        continue;
                    }
                    inside = None;
                    let (mut more, all) = (false, ui::signature(&after) + &texts(&after));
                    while !moved && !more && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
                        self.invalidate();
                        let now = self.hierarchy()?;
                        more = ui::signature(&now) + &texts(&now) != all;
                    }
                    if more {
                        (unchanged, swipes) = (0, 0);
                        continue;
                    }
                    if back || !overshot {
                        break;
                    }
                    (back, unchanged, swipes) = (true, 0, 0);
                }
            } else {
                (moved, unchanged, rested) = (true, 0, false);
            }
        }
        let els = self.hierarchy()?;
        if let Some(e) = ui::find(&els, target, screen) {
            return Ok(Some(e.bounds));
        }
        let there = self.on_screen(&els, screen);
        let limit = if swipes > max { format!(" (It stopped after {max} swipes: `max` allows more.)") } else { String::new() };
        bail!("scrolled but {}{NEVER_APPEARED}{there}{}{limit}", target.describe(), self.after_unanswered())
    }

    /// Open the app and wait for its first screen.
    fn open_app(&mut self, clear_state: bool) -> Result<Option<Rect>> {
        let app = self.app.clone();
        let t0 = Instant::now();
        self.device.launch(&app, clear_state)?;
        // Wait for first meaningful, stable screen.
        let deadline = t0 + Duration::from_millis(self.cfg.timeouts.launch_ms);
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let els = self.read_tree().unwrap_or_default();
            self.note_seen(&els, Instant::now());
            if els.iter().filter(|e| e.clickable || !e.text.is_empty()).count() >= 2 || Instant::now() > deadline {
                break;
            }
        }
        self.launched = Some(());
        let ms = t0.elapsed().as_millis() as u64;
        self.meta.metrics.launch_ms.push(ms);
        if let Ok(Some(mb)) = self.device.memory_mb(&app) {
            self.meta.metrics.memory_mb.push(mb);
        }
        if ms > 5000 && self.away.is_none() {
            let f = Finding::new(
                format!("Slow app launch ({:.1}s to first screen)", ms as f64 / 1000.0),
                Severity::Low,
                Category::Performance,
                Owner::Client,
                format!(
                    "The app took {ms} ms from launch until interactive content appeared (target < 2-3 s). Profile startup work on the main thread, lazy-load SDKs and defer non-critical network calls."
                ),
            );
            // (This step, which is only listed once it is done.)
            self.record_finding(f, Some(self.steps.len() + 1), None);
        }
        Ok(None)
    }

    /// Tap the keys of a PIN pad on the screen.
    pub(super) fn enter_on_keypad(&mut self, keys: &str, submit: bool, el_timeout: u64) -> Result<Option<Rect>> {
        if keys.is_empty() {
            bail!(
                "no keys to enter: the variable is empty or not set for graphene. Set it in graphene's environment, or \
                 on macOS store it in the Keychain: `security add-generic-password -U -s {} -a <NAME> -w`",
                crate::util::KEYCHAIN_SERVICE
            );
        }
        if !self.secrets.iter().any(|s| s == keys) {
            self.secrets.push(keys.to_string());
        }
        // A PIN pad often opens a moment after the tap before it (a sheet sliding up, a call to the
        // server): wait for its keys as for any element, instead of failing on the screen before it.
        let mut deadline = Instant::now() + Duration::from_millis(el_timeout);
        let mut before: Option<std::collections::HashMap<char, (i32, i32)>> = None;
        let pos = loop {
            let looked = Instant::now();
            let pos = self.keypad_keys(keys)?;
            // What took long to read is an old picture: the pad may be gone, and the keys of a PIN would be tapped
            // on whatever is there now. They count once they are seen again.
            let old = looked.elapsed() >= OLD_PICTURE;
            let all = |on: &std::collections::HashMap<char, (i32, i32)>| keys.chars().all(|c| on.contains_key(&c));
            let seen = before.as_ref().is_some_and(all);
            if all(&pos) && (!old || before.as_ref().is_some_and(|b| same_keys(b, &pos, keys))) {
                break pos;
            }
            if old && (before.is_none() || all(&pos) && !seen) {
                deadline = Instant::now() + Duration::from_millis(el_timeout);
            } else if Instant::now() >= deadline {
                if seen {
                    bail!("the keypad went away while graphene was reading it, so no key was tapped: did somebody use the device?");
                }
                break pos;
            }
            before = old.then_some(pos).or(before);
            std::thread::sleep(Duration::from_millis(250));
            self.invalidate();
        };
        let n = keys.chars().count();
        for (i, c) in keys.chars().enumerate() {
            // Never name the key itself: it is usually part of a PIN.
            let &(x, y) = pos
                .get(&c)
                .with_context(|| format!("key {} of {n} is not on the screen (checked accessibility and text recognition)", i + 1))?;
            self.device.tap(x, y)?;
            std::thread::sleep(Duration::from_millis(120));
        }
        if submit {
            self.submit_keypad(&pos)?;
        }
        Ok(None)
    }

    /// Type into a field: the one named, or the one the screen shows is meant.
    fn type_into(
        &mut self,
        target: Option<&Selector>,
        text: &str,
        (clear, enter): (bool, bool),
        mut secret: bool,
        el_timeout: u64,
    ) -> Result<Option<Rect>> {
        if text.is_empty() && !clear {
            bail!(
                "there is no text to type: the variable is empty or not set for graphene. Pass it with `-e NAME=…`, set it in \
                 graphene's environment, or on macOS store it in the Keychain: `security add-generic-password -U -s {} -a <NAME> -w`",
                crate::util::KEYCHAIN_SERVICE
            );
        }
        let mut rect = None;
        let target = match target {
            Some(t) => Some(t.clone()),
            None => self.field_to_type_into(text, secret)?,
        };
        if let Some(t) = &target {
            let (el, (x, y)) = self.resolve_uncovered(t, el_timeout)?;
            self.device.tap(x, y)?;
            std::thread::sleep(Duration::from_millis(200));
            if clear {
                let n = el.as_ref().map(|e| e.text.chars().count()).unwrap_or(0);
                if n > 0 {
                    self.device.clear_text(n + 2)?;
                }
            }
            secret |= el.as_ref().is_some_and(|e| e.password);
            rect = el.map(|e| e.bounds);
        }
        if secret && !self.secrets.iter().any(|s| s == text) {
            self.secrets.push(text.to_string());
        }
        // (The keys go to the page itself when the field is gone, or never took the focus: a space would scroll it.)
        if !text.is_empty() && self.last_target.as_ref().is_some_and(|(e, _)| e.editable) {
            let until = Instant::now() + Duration::from_secs(1);
            while !self.device.field_has_focus()? {
                if Instant::now() >= until {
                    bail!("the field lost the focus, or the page took it away, before anything was typed into it");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if !text.is_empty() {
            self.device.input_text(text)?;
        }
        if !secret {
            if let Some(r) = rect {
                self.check_typed_script(text, r)?;
            }
        }
        if enter {
            self.device.press(Key::Enter)?;
        }
        Ok(rect)
    }

    /// Swipe from one point or element to another.
    fn swipe_between(&mut self, from: &Selector, to: &Selector, ms: u64, el_timeout: u64) -> Result<Option<Rect>> {
        let s = self.screen_size()?;
        if let (Some(f), Some(t)) = (from.resolve_point(s), to.resolve_point(s)) {
            return self.device.swipe(f, t, ms).map(|_| None);
        }
        // (Scrolling to one may move the other.)
        self.resolve(to, el_timeout, false)?;
        let (el, f) = self.resolve_uncovered(from, el_timeout)?;
        let (_, t) = match to.resolve_point(s) {
            Some(p) => (None, p),
            None => {
                let els = self.hierarchy()?;
                let e =
                    ui::find(&els, to, s).with_context(|| format!("{} is not in view together with {}", to.describe(), from.describe()))?;
                (Some(e.clone()), to.touch_point(e))
            }
        };
        self.device.swipe(f, t, ms)?;
        Ok(el.map(|e| e.bounds))
    }

    /// Check that something is not on the screen, or goes away in time.
    fn assert_gone(&mut self, target: &Selector, patience: u64) -> Result<Option<Rect>> {
        let screen = self.screen_size()?;
        let deadline = Instant::now() + Duration::from_millis(patience);
        let (mut waited, mut still) = (false, "still ");
        loop {
            self.invalidate();
            let els = self.hierarchy()?;
            // (Further down a web page is still on it.)
            let below = self.is_web().then(|| ui::find_anywhere(&els, target)).flatten();
            match ui::find(&els, target, screen).or(below.filter(|e| e.bounds.x2 > device::web::COVERED)) {
                // (A screen of which nothing can be read, as while the app is busy, does not show that it is gone.)
                None if Instant::now() < deadline && ui::interesting(&els, screen).is_empty() => {}
                // (An error the server is about to answer with is not on the screen yet.)
                None if !waited => {
                    waited = true;
                    if !self.wait_for_answers(deadline)? {
                        return Ok(None);
                    }
                    still = "";
                }
                None => return Ok(None),
                Some(e) if Instant::now() >= deadline => {
                    let r = e.bounds;
                    // What else the screen says (an error's reason, usually right below it).
                    let visible: Vec<String> = ui::interesting(&els, screen)
                        .iter()
                        .filter(|e| !e.text.trim().is_empty())
                        .take(20)
                        .map(|e| format!("\"{}\"", util::short(&e.text, 60)))
                        .collect();
                    bail!(
                        "{} is {still}visible (at [{},{}][{},{}]). Visible: {}",
                        target.describe(),
                        r.x1,
                        r.y1,
                        r.x2,
                        r.y2,
                        visible.join(", ")
                    )
                }
                Some(_) => std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms)),
            }
        }
    }

    /// Check that the app made a call, and how the server answered.
    fn expect_call(&mut self, url_contains: &str, method: Option<&str>, status: Option<u16>, patience: u64) -> Result<Option<Rect>> {
        let deadline = Instant::now() + Duration::from_millis(patience);
        loop {
            self.poll_network(None);
            let all = self.net.all();
            let hit = all.iter().rev().find(|e| e.url.contains(url_contains) && method.is_none_or(|m| e.method.eq_ignore_ascii_case(m)));
            if let Some(e) = hit {
                if let Some(s) = status {
                    if e.status != s {
                        bail!("{} {} returned {} (expected {s})", e.method, network::redact::clean_url(e, &self.cfg.network), e.status);
                    }
                }
                return Ok(None);
            }
            if Instant::now() >= deadline {
                if self.net.mode == "off" {
                    bail!("no API capture active (network.capture is off), cannot verify {url_contains}");
                }
                bail!("no request matching `{url_contains}` was captured");
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Execute the action itself. Returns the rect acted on (for annotation).
    pub(super) fn exec(&mut self, a: &Action) -> Result<Option<Rect>> {
        let el_timeout = self.patience.unwrap_or(0).max(self.cfg.timeouts.element_ms);
        match a {
            Action::Launch { clear_state } => self.open_app(*clear_state),
            Action::Stop => {
                let app = self.app.clone();
                self.device.stop(&app).map(|_| None)
            }
            Action::Install(p) => {
                let p = self.cfg.resolve(p).to_string_lossy().to_string();
                self.device.install(&p).map(|_| None)
            }
            Action::Tap(sel) => {
                let (el, (x, y)) = self.resolve_uncovered(sel, el_timeout)?;
                if let Some(e) = &el {
                    if !e.enabled {
                        bail!("{} is disabled", sel.describe());
                    }
                }
                self.before_tap = self.cache.as_ref().map(|(_, els)| ui::fingerprint(els));
                self.state_before = self.cache.as_ref().map(|(_, els)| ui::state(els));
                if el.as_ref().is_some_and(Element::is_ios_switch) {
                    // A switch can miss a touch that lasts no time at all.
                    self.device.long_press(x, y, 100)?;
                } else {
                    self.device.tap(x, y)?;
                }
                Ok(Some(el.map(|e| e.bounds).unwrap_or(Rect { x1: x - 20, y1: y - 20, x2: x + 20, y2: y + 20 })))
            }
            Action::LongPress(sel) => {
                let (el, (x, y)) = self.resolve_uncovered(sel, el_timeout)?;
                self.device.long_press(x, y, 1000)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::Hover(sel) => {
                let (el, (x, y)) = self.resolve_uncovered(sel, el_timeout)?;
                self.device.hover(x, y)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::Keypad { keys, submit } => self.enter_on_keypad(keys, *submit, el_timeout),
            Action::Input { target, text, clear, enter, secret, .. } => {
                self.type_into(target.as_ref(), text, (*clear, *enter), *secret, el_timeout)
            }
            Action::Swipe(d) => self.swipe_dir(*d).map(|_| None),
            Action::SwipePoints { from, to, ms } => self.swipe_between(from, to, *ms, el_timeout),
            Action::ScrollTo { target, dir, max } => self.scroll_to(target, *dir, *max, el_timeout),
            Action::Press(Key::Reload) if !self.is_web() => self.swipe_dir(Dir::Down).map(|_| None),
            Action::Press(k) => self.device.press(*k).map(|_| None),
            Action::Wait(ms) => {
                let until = Instant::now() + Duration::from_millis(*ms);
                while !util::stopping() && Instant::now() < until {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(200)));
                }
                self.invalidate();
                Ok(None)
            }
            Action::WaitFor { target, timeout } | Action::AssertVisible { target, timeout } => {
                let patience = timeout.unwrap_or(el_timeout);
                let until = Instant::now() + Duration::from_millis(patience);
                let (mut el, _) = self.resolve(target, patience, false)?;
                // (What was there before the last action says nothing of what came of it, until the server has answered.)
                if self.was_shown(target) && self.wait_for_answers(until)? {
                    (el, _) = self.resolve(target, patience, false)?;
                }
                Ok(el.map(|e| e.bounds))
            }
            Action::AssertNotVisible { target, timeout } => self.assert_gone(target, timeout.unwrap_or(el_timeout)),
            Action::Screenshot(_) | Action::CheckUi | Action::Note(_) => Ok(None),
            Action::MultiTap { target, times, delay } => {
                let (el, (x, y)) = self.resolve_uncovered(target, el_timeout)?;
                for i in 0..*times {
                    if i > 0 {
                        std::thread::sleep(Duration::from_millis(*delay));
                    }
                    self.device.tap(x, y)?;
                }
                Ok(el.map(|e| e.bounds))
            }
            Action::SwipeFrom { from, dir, ms } => {
                let (el, (x, y)) = self.resolve_uncovered(from, el_timeout)?;
                let (w, h) = self.screen_size()?;
                let to = match dir {
                    Dir::Left => (w / 10, y),
                    Dir::Right => (w * 9 / 10, y),
                    Dir::Up => (x, h / 10),
                    Dir::Down => (x, h * 9 / 10),
                };
                self.device.swipe((x, y), to, *ms)?;
                Ok(el.map(|e| e.bounds))
            }
            Action::EraseText(n) => {
                // No more key presses than the longest field on the screen needs.
                let longest = self.hierarchy()?.iter().filter(|e| e.editable).map(|e| e.text.chars().count()).max();
                self.device.clear_text(longest.map_or(*n, |l| (*n).min(l + 2)))?;
                Ok(None)
            }
            Action::HideKeyboard => {
                let els = self.hierarchy()?;
                let Some(top) = keyboard_top(&els).or_else(|| self.device.keyboard_top()) else { return Ok(None) };
                if self.hide_keyboard(top, &Selector::any("the rest of the screen")).is_err() {
                    // Without a key for it: many lists put the keyboard away when they are dragged.
                    let (w, h) = self.screen_size()?;
                    self.invalidate();
                    self.device.swipe((w / 2, h / 2), (w / 2, h / 2 - h * 3 / 100), 100)?;
                    let after = self.settle(None)?;
                    if keyboard_top(&after).is_some() {
                        bail!("the keyboard has no Done key and stays open: hide it with a step that taps a blank area above it");
                    }
                }
                Ok(None)
            }
            Action::WaitStill(ms) => {
                let deadline = Instant::now() + Duration::from_millis(*ms);
                let still = Duration::from_millis(self.cfg.timeouts.stable_ms);
                while Instant::now() < deadline {
                    self.invalidate();
                    self.hierarchy()?;
                    if self.seen.is_some_and(|(_, since)| since.elapsed() >= still) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
                }
                Ok(None)
            }
            Action::ClearState => {
                let app = self.app.clone();
                self.permissions.clear();
                self.device.clear_data(&app).map(|_| None)
            }
            Action::ClearKeychain => self.device.clear_keychain().map(|_| None),
            Action::Permissions(list) => {
                let app = self.app.clone();
                for (name, to) in list {
                    let done = self.device.set_permission(&app, name, to);
                    // (Allowing everything is what Maestro does unasked: no reason to fail where it can't be done.)
                    match done {
                        Err(e) if name == "all" && to == "allow" => {
                            self.meta.notes.push(format!("Could not allow the app's permissions beforehand: {e:#}"));
                        }
                        r => r?,
                    }
                    if name == "all" {
                        self.permissions.clear();
                    }
                    self.permissions.insert(name.clone(), to.clone());
                }
                Ok(None)
            }
            Action::Location(lat, lon) => self.device.set_location(lat, lon).map(|_| None),
            Action::AddMedia(files) => files.iter().try_for_each(|f| self.device.add_media(f)).map(|_| None),
            Action::CopyText(target) => {
                let (el, _) = self.resolve(target, el_timeout, false)?;
                let el = el.context("a point has no text to copy")?;
                let text = if el.text.is_empty() { el.label() } else { el.text.clone() };
                self.live.values.insert("maestro.copiedText".into(), text);
                Ok(Some(el.bounds))
            }
            Action::Script(x) => {
                self.run_script(x)?;
                Ok(None)
            }
            Action::Check(x) => {
                let v = self.run_script(x)?;
                if !v.truthy {
                    bail!("`{}` is not true (it is {})", x.code, if v.text.is_empty() { "empty".into() } else { v.text });
                }
                Ok(None)
            }
            Action::Invalid(_, why) => bail!("{why}"),
            Action::Arguments(a) => {
                self.device.next_launch(a);
                Ok(None)
            }
            Action::ScreenshotOf(name, target) => {
                let (el, _) = self.resolve(target, el_timeout, false)?;
                let el = el.context("a point is not a part of the screen")?;
                let png = self.part_of_screen(Some(el.bounds))?;
                self.own_picture(&format!("{:03}-{}", self.steps.len() + 1, util::slug(name)), png);
                Ok(None)
            }
            Action::SameScreenshot { path, crop, least } => self.same_screenshot(path, crop.as_ref(), *least, el_timeout).map(|_| None),
            Action::MatchDesign(d) => self.match_design(d).map(|_| None),
            Action::Record(Some(name)) => self.start_recording(name).map(|_| None),
            Action::Record(None) => self.stop_recording().map(|_| None),
            Action::ToggleNetwork => {
                let off = matches!(self.net_condition, Some(network::Condition::Offline));
                self.set_network(if off { network::Condition::Normal } else { network::Condition::Offline }).map(|_| None)
            }
            Action::Travel { points, speed } => {
                for w in points.windows(2) {
                    let far = metres(w[0], w[1]);
                    let t0 = Instant::now();
                    loop {
                        let done = (t0.elapsed().as_secs_f64() * speed / far.max(0.1)).min(1.0);
                        let at = |a: f64, b: f64| format!("{:.6}", a + (b - a) * done);
                        self.device.set_location(&at(w[0].0, w[1].0), &at(w[0].1, w[1].1))?;
                        if done >= 1.0 {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                Ok(None)
            }
            Action::Block(_) | Action::Late(_) | Action::InApp(..) => bail!("this step is run by its flow"),
            Action::Network(c) => self.set_network(c.clone()).map(|_| None),
            Action::Device(changes) => {
                for (s, v) in changes {
                    self.change_setting(*s, v)?;
                }
                // Let the app redraw with the new setting.
                std::thread::sleep(Duration::from_millis(800));
                Ok(None)
            }
            Action::OpenLink(u) => self.device.open_link(u).map(|_| None),
            Action::ExpectApi { url_contains, method, status, timeout } => {
                self.expect_call(url_contains, method.as_deref(), *status, timeout.unwrap_or(el_timeout))
            }
        }
    }

    /// Run JavaScript: its value. What it prints goes to the log.
    pub(super) fn run_script(&mut self, x: &crate::flow::Script) -> Result<crate::expr::Val> {
        let done = x.run(&self.live)?;
        for line in &done.logs {
            self.log(&format!("       {line}"));
        }
        self.live.values.insert("maestro.copiedText".into(), done.copied);
        Ok(done.val)
    }

    /// A button that was tapped without any effect since: no element changed, no API call. The app gets 1.5 s to
    /// react; at the end of a flow (`wait`) graphene waits for that, before another action it does not.
    pub fn check_quiet_tap(&mut self, wait: bool) {
        const REACT: Duration = Duration::from_millis(1500);
        let Some(q) = self.quiet_tap.take() else { return };
        if q.at.elapsed() < REACT {
            if !wait {
                return;
            }
            std::thread::sleep(REACT - q.at.elapsed());
        }
        self.invalidate();
        let Ok(els) = self.hierarchy() else { return };
        self.poll_network(Some(q.step));
        if ui::fingerprint(&els) != q.screen || self.net.all().len() != q.calls {
            return;
        }
        // (An error the tap caused is the reason, and is reported.)
        let step = &self.steps[q.step - 1];
        if self
            .findings
            .items
            .iter()
            .any(|f| f.step == Some(step.index) && (f.category == Category::Crash || f.title.starts_with("JavaScript error")))
        {
            return;
        }
        let mut f = Finding::new(
            format!("Nothing happened after tapping \"{}\"", util::short(&q.label, 40)),
            Severity::Low,
            Category::Functional,
            Owner::Client,
            "The button was tapped, but no text or control on the screen changed and no API call was made. Either it does nothing, \
             or it gives no sign that it worked (a message, a changed label, a loading indicator). If only its look changed (a \
             colour, an icon), tell accessibility about that state too: selected, checked or a value.",
        );
        f.key = format!("quiet-tap|{}", q.label);
        if let Some(id) = self.record_finding(f, Some(q.step), None) {
            if let Some(s) = self.steps.get_mut(q.step - 1) {
                s.findings.push(id);
            }
        }
    }

    /// What comes next is not there, and nothing at all has come of the tap before it: no element changed, no API call was
    /// made. An app that is still busy (just after it opened) loses a tap now and then, so graphene taps once more, as a
    /// person would. Not what pays, sends or deletes, and nothing that may have sent a call graphene could not see.
    pub(super) fn tap_once_more(&mut self, els: &[Element]) -> Result<bool> {
        let Some(u) = self.unanswered.as_ref().filter(|u| !u.again && u.when.elapsed() >= UNANSWERED) else { return Ok(false) };
        let (step, at, state, calls) = (u.step, u.at, u.state, u.calls);
        let sees_calls = self.net.proxy_port().is_some() && self.uncaptured.is_empty();
        let safe = (u.menu || sees_calls) && !crate::known::is_final(&u.label, &self.cfg.explore.avoid);
        let label = util::short(&u.label, 40);
        self.poll_network(Some(step));
        if ui::state(els) != state || self.net.all().len() != calls {
            self.unanswered = None;
            return Ok(false);
        }
        if let Some(u) = &mut self.unanswered {
            u.again = true;
        }
        if !safe {
            return Ok(false);
        }
        self.log(&format!("       (nothing came of the tap on \"{label}\": tapping it once more)"));
        self.device.tap(at.0, at.1)?;
        self.settle(None)?;
        Ok(true)
    }

    /// For the error of a step whose element is not there: the tap before it did nothing, which is what to look at first.
    pub(super) fn after_unanswered(&self) -> String {
        let same = |u: &&Unanswered| self.cache.as_ref().is_some_and(|(_, els)| ui::state(els) == u.state);
        self.unanswered.as_ref().filter(same).map_or(String::new(), |u| {
            format!(
                ". Nothing on the screen changed after step {}, the tap on \"{}\": look at that step first",
                u.step,
                util::short(&u.label, 40)
            )
        })
    }
}
