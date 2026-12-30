//! Finding the element a step means, and where to touch it.

use super::*;

/// Says in an error that a fixed position no longer holds what it did.
pub const MOVED: &str = "is no longer the same element";

/// Says in an error that what a step looks for never came on the screen.
pub const NOT_FOUND_WITHIN: &str = " not found within ";

/// Says in an error that a step typed without naming a field, and no field had the focus.
pub const NO_FIELD: &str = "no field has the focus";

/// Says that a list was scrolled to its end without the element.
pub(super) const NEVER_APPEARED: &str = " never appeared. ";

/// Is this a step's error that a mistake in the test explains as well as one in the app (an element it names that is
/// not on the screen, a field it does not name)?
pub fn test_may_be_wrong(err: &str) -> bool {
    !err.contains(OTHER_VALUE) && (err.contains(NOT_FOUND_WITHIN) || err.contains(NO_FIELD) || err.contains(NEVER_APPEARED))
}

/// Starts the error of a number that is not in the list of what is on the screen.
pub const NO_ELEMENT: &str = "there is no element #";

/// Before what the screen has where the step expects another value: "Total $24.00" for "Total $12.00".
pub const OTHER_VALUE: &str = "The screen shows another value: ";

/// Says in a "not found" error which text on the screen the step may have meant.
pub const DID_YOU_MEAN: &str = "Did you mean ";

/// How long a text that cannot be pressed, and only contains the name of what to press, is passed over.
pub(super) const HEADING: Duration = Duration::from_secs(5);

/// Is what was touched at `place` still there on the screen that followed?
pub(super) fn still_there(els: &[Element], place: Rect, touched: Option<&Element>) -> bool {
    els.iter().any(|e| e.bounds == place && touched.is_none_or(|t| t.class == e.class && (e.editable || t.label() == e.label())))
}

impl Session {
    /// Find `sel` on screen (waiting up to `timeout_ms`) and where to touch it.
    ///
    /// With `touch`, an element that has just arrived where it is (in an alert or sheet that is opening, a list that
    /// is still gliding) is only touched once it has been there for `stable_ms`: a tap during the animation is
    /// ignored by the app, or only stops the list. The rest of the screen may keep moving (a banner). A web page that
    /// says it is done is not waited for that long.
    pub(super) fn resolve(&mut self, sel: &Selector, timeout_ms: u64, touch: bool) -> Result<(Option<Element>, (i32, i32))> {
        let screen = self.screen_size()?;
        let web = self.is_web();
        // How often a web page was scrolled to the element, and what lies over it.
        let (mut reveals, mut covered) = (0, String::new());
        if let Some(n) = sel.element {
            let el = self
                .listing
                .get(n)
                .cloned()
                .with_context(|| format!("{NO_ELEMENT}{n} in the last list of the screen: look at the screen again for its numbers"))?;
            let listing = self.listing.clone();
            self.last_target = Some((el.clone(), record::picked(&el, &listing, screen)));
            if touch {
                self.note_touched(Some(&el), &listing, screen);
            }
            return Ok((Some(el.clone()), el.touch_point()));
        }
        if let Some(p) = sel.resolve_point(screen) {
            if let Some(e) = self.aimed.take() {
                let els = self.hierarchy()?;
                self.last_target = Some((e.clone(), record::stable_selector(&e, &els, screen)));
            }
            return if touch && self.replaying.is_some() { self.resolve_position(sel, p, screen) } else { Ok((None, p)) };
        }
        let started = Instant::now();
        let deadline = started + Duration::from_millis(timeout_ms);
        // (A picture shows the text of a check box, and not whether it is ticked.)
        let state = [sel.enabled, sel.checked, sel.selected, sel.focused].iter().any(Option::is_some);
        let read_text = !state && (sel.text.is_some() || sel.any.is_some() || sel.contains.is_some() || sel.matches.is_some());
        // Screens (fingerprints) already looked for the text in a screenshot.
        let mut read: Vec<u64> = vec![];
        // Digits on their own are only read by the recogniser that may have to load its model first.
        let digits = [&sel.text, &sel.any, &sel.contains, &sel.matches]
            .iter()
            .any(|t| t.as_ref().is_some_and(|t| t.trim().chars().count() <= 2 && t.chars().any(|c| c.is_ascii_digit())));
        let mut worth_waiting = digits && !web;
        // A read of the screen that fails now and then (the device is busy) is tried again.
        let mut misread = 0;
        // The read in progress: the screen it is of, and where its result arrives.
        let mut reading: Option<(u64, std::sync::mpsc::Receiver<Result<Vec<Element>>>)> = None;
        // A replayed step whose element is gone: after a short wait, try healing before waiting it out.
        let mut may_heal = self.healable && self.replaying.is_some() && self.cfg.flows.heal;
        // (fingerprint, since): how long the screen has looked the same.
        let mut same: Option<(u64, Instant)> = None;
        let settled = Duration::from_millis(self.cfg.timeouts.stable_ms);
        // (message, since): an error message the app has been showing instead of the element.
        let mut error: Option<(String, Instant)> = None;
        let visible = |els: &[Element]| -> String {
            // (To touch something, what can be touched is of interest first.)
            let (first, rest): (Vec<_>, Vec<_>) =
                ui::interesting(els, screen).into_iter().partition(|e| touch && (e.clickable || e.editable) && e.class != "Key");
            let list = first.iter().chain(&rest).take(30);
            list.map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect::<Vec<_>>().join(", ")
        };
        let before = self.known_key.as_ref().filter(|_| self.healable).and_then(|k| self.known.of(k)).cloned();
        let mut keyboard_up = true;
        let (mut brought, mut told) = (0, false);
        // (Something may load for ever: then the check is made all the same.)
        let loaded = started + Duration::from_millis((timeout_ms / 2).min(10_000));
        loop {
            let els = match self.hierarchy() {
                Err(_) if misread < 3 => {
                    misread += 1;
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                r => r?,
            };
            misread = 0;
            let sig = ui::fingerprint(&els);
            // Stillness ignores digits that tick (a countdown, a clock) but not positions.
            let layout_sig = still_sig(&els);
            if same.is_none_or(|(s, _)| s != layout_sig) {
                same = Some((layout_sig, self.seen.filter(|(s, _)| *s == layout_sig).map_or_else(Instant::now, |(_, t)| t)));
            }
            let mut found = ui::find(&els, sel, screen);
            // What is typed goes into a field, not into a text that happens to contain the field's name.
            if self.typing && found.is_some_and(|e| !e.editable && !ui::exact(e, sel)) {
                found = ui::find_all(&els, sel, screen).into_iter().find(|e| e.editable).or(found);
            }
            // (On a web page the caption of a field is an element too, and often not tied to the field.)
            let mut by_caption = false;
            if let Some(caption) = found.filter(|e| web && self.typing && !e.editable) {
                let named = ui::find_all(&els, sel, screen).into_iter().find(|e| e.editable && ui::exact(e, sel));
                let field = named.or_else(|| ui::field_of(&els, caption, screen));
                by_caption = field.is_some();
                found = field.or(found);
            }
            // A web page can be longer than the window: bring the element into view, as a person would scroll to it.
            let sure = |e: &Element| by_caption || ui::exact(e, sel);
            if web && reveals < 8 && found.is_none_or(|e| !sure(e)) {
                let other = ui::find_anywhere(&els, sel).filter(|e| found.is_none() || ui::exact(e, sel));
                // (In view, when what it is "below" or "left of" is not.)
                found = other.filter(|e| ui::in_view(e, screen)).or(found);
                let outside = other.filter(|e| !ui::in_view(e, screen)).cloned();
                if let Some(r) = outside.and_then(|e| self.device.reveal(&e).ok().flatten()) {
                    covered = r.over;
                    if r.moved {
                        reveals += 1;
                        self.invalidate();
                        continue;
                    }
                }
            }
            // A check for part of a text ("$") says little while the screen is still loading what it is about.
            let loading = !touch && Instant::now() < loaded && els.iter().any(|e| e.is_loading() && ui::in_view(e, screen));
            if loading && found.is_some_and(|e| sel.contains.is_some() || !ui::exact(e, sel)) {
                found = None;
            }
            // "Add" is gone and "Add to list", which was there beside it when the flow last passed, contains it: not that.
            if let Some(b) = before.as_ref().filter(|_| found.is_some_and(|e| !sure(e))) {
                found = ui::find_all(&els, sel, screen).into_iter().find(|e| !b.was_another(e));
            }
            let steady = same.is_some_and(|(_, t)| t.elapsed() >= settled);
            if let Some(e) = found {
                // "PAY" contained in "Payment from …" may only mean the screen is still loading:
                // take a partial match once the screen has settled, and an exact one at once
                // (to touch it, once the screen is still).
                let there = self.placed.get(&place(e)).map_or(Duration::ZERO, Instant::elapsed);
                let still = !touch || there >= settled || there >= BRIEFLY && self.at_rest(&els);
                // (A web form often enables its button a moment after the last field is filled in.)
                let still = still && (e.enabled || !web || !touch);
                // (A heading that only contains the name, "Pay anyone" for "PAY", does nothing when touched: what is meant may
                // still be on its way from the server, however still the screen is.)
                let heading = touch
                    && !sure(e)
                    && !(e.clickable || e.editable)
                    && crate::known::element_at(&els, e.bounds.center(), screen).is_none()
                    && started.elapsed() < HEADING;
                if (still && !heading && (steady || sure(e))) || Instant::now() >= deadline {
                    let stable = record::stable_selector(e, &els, screen);
                    self.last_target = Some((e.clone(), record::keep_place(sel, stable, e, &els, screen)));
                    let e = e.clone();
                    if self.healable && !sure(&e) {
                        self.log(&format!("       (\"{}\", which contains it)", util::short(&e.label(), 60)));
                    }
                    self.note_touched(Some(&e), &els, screen);
                    return Ok((Some(e.clone()), sel.touch_point(&e)));
                }
            }
            // Its button is below the edge of the screen: bring the rest of the card or row into view.
            if touch && !web && found.is_none() && steady && brought < 2 && ui::belongs_elsewhere(&els, sel, screen) {
                brought += 1;
                let name = sel.next_to.as_ref().and_then(|n| ui::find(&els, n, screen)).map_or(0, |e| e.bounds.center().1);
                if name > screen.1 / 3 {
                    self.drag_list((name - screen.1 / 4).min(screen.1 * 6 / 10))?;
                    self.settle(None)?;
                    continue;
                }
            }
            if found.is_none() && self.tap_once_more(&els)? {
                may_heal = self.healable && self.replaying.is_some() && self.cfg.flows.heal;
                continue;
            }
            // iOS 27 leaves out what is behind the keyboard: put that away once, as a person would, and look again.
            if touch && found.is_none() && keyboard_up && steady && started.elapsed() >= Duration::from_millis(1200) {
                if let Some(top) = keyboard_top(&els) {
                    keyboard_up = false;
                    if self.hide_keyboard(top, sel).is_ok() {
                        continue;
                    }
                }
            }
            // Not in the accessibility tree: look for the text in a screenshot. Only on a screen that has settled
            // (one still loading has not drawn it either, and a read costs a screenshot and text recognition,
            // which is slow when Vision is cold or busy with parallel runs), once per screen. A screen that never
            // settles is read once, halfway through the wait, and so is one that says it is loading.
            let halfway = started.elapsed() * 2 >= Duration::from_millis(timeout_ms);
            let ready = steady && !els.iter().any(Element::is_spinner);
            if found.is_none() && read_text && reading.is_none() && !read.contains(&sig) && (ready || (halfway && read.is_empty())) {
                read.push(sig);
                reading = self.start_reading().ok().map(|rx| (sig, rx));
            }
            match reading.as_ref().map(|(of, rx)| (*of, rx.try_recv())) {
                Some((of, Ok(Ok(r)))) => {
                    // (A second, exact read of the same screen may follow: waited for only where this one saw nothing.)
                    // (Not for a web page, whose texts are elements, but for what is painted on a canvas.)
                    worth_waiting |= r.is_empty() && !web;
                    // (What was read of a screen that has changed since is out of date.)
                    // (A part of the label of something that is known to be another element, as for what is found in the tree.)
                    let another = |e: &Element| {
                        let on = crate::known::element_at(&els, e.bounds.center(), screen);
                        !ui::exact(e, sel) && before.as_ref().is_some_and(|b| b.was_another(e) || on.is_some_and(|x| b.was_another(&x)))
                    };
                    if let Some(e) =
                        ui::find(&r, sel, screen).filter(|e| of == sig && !another(e) && !ui::turned_down(&els, sel, &e.bounds, screen))
                    {
                        if self.healable {
                            self.log(&format!("       (read from the screenshot: \"{}\")", util::short(&e.label(), 60)));
                        }
                        let stable = record::stable_selector(e, &r, screen);
                        self.last_target = Some((e.clone(), record::keep_place(sel, stable, e, &r, screen)));
                        return Ok((Some(e.clone()), sel.touch_point(e)));
                    }
                }
                Some((_, Err(std::sync::mpsc::TryRecvError::Empty))) | None => {}
                Some(_) => reading = None,
            }
            // (On a screen that has settled: one still loading lacks more than this element.)
            let waited = started.elapsed() >= Duration::from_millis(timeout_ms.min(2500));
            if found.is_none() && may_heal && waited && (steady || halfway) {
                may_heal = false;
                if let Some((e, why)) = self.find_renamed(&els, sel, screen) {
                    let new_sel = record::keep_place(sel, record::stable_selector(&e, &els, screen), &e, &els, screen).in_state_of(sel);
                    self.note_heal(sel, &new_sel, &why);
                    self.note_touched(Some(&e), &els, screen);
                    self.last_target = Some((e.clone(), new_sel));
                    return Ok((Some(e.clone()), e.touch_point()));
                }
            }
            // An error the app keeps showing will not turn into the element: stop waiting instead of waiting it out.
            if found.is_none() {
                error = self.checker.error_message(&els).map(|m| match error.take() {
                    Some((prev, since)) if prev == m => (prev, since),
                    _ => (m.to_string(), Instant::now()),
                });
                if let Some((m, since)) = &error {
                    if since.elapsed() >= ERROR_SHOWN {
                        bail!(
                            "{} not found: the app shows \"{}\" instead (graphene stops waiting once an error stays on screen). Visible: {}",
                            sel.describe(),
                            util::short(m, 80),
                            visible(&els)
                        );
                    }
                }
            }
            // (A read of this very screen still in progress may yet find it.)
            let pending = worth_waiting
                && !device::ocr::is_stuck()
                && reading.as_ref().is_some_and(|(of, _)| *of == sig)
                && started.elapsed() < deadline - started + OCR_LOAD;
            if pending && !told && Instant::now() >= deadline {
                told = true;
                self.log(
                    "       (macOS is loading its text reader, to look for it in a picture of the screen: up to a minute the first time)",
                );
            }
            if Instant::now() >= deadline && !pending {
                if !covered.is_empty() {
                    bail!("{} is covered by \"{}\" and stayed so for {timeout_ms} ms", sel.describe(), util::short(&covered, 60));
                }
                // (A test that names a button by a wrong text fails here as an app without the button does: say what is
                // there that it may have meant.)
                let unanswered = self.after_unanswered();
                // (The same text with another amount, or a button that is there and disabled, is no typo of the test's.)
                let other = ui::other_value(&els, sel, screen).map(|v| {
                    format!("{} {v}", Selector { says: None, enabled: None, checked: None, selected: None, ..sel.clone() }.describe())
                });
                let other = other.or_else(|| record::with_other_numbers(&els, sel, screen).map(|l| format!("\"{l}\"")));
                if let Some(why) = ui::why_not(&els, sel, screen) {
                    bail!("{}{NOT_FOUND_WITHIN}{timeout_ms} ms: {why}. Visible: {}", sel.describe(), visible(&els));
                }
                let near = if other.is_some() { vec![] } else { record::closest(&els, sel, screen) };
                let near = match near.as_slice() {
                    [] if other.is_some() => format!(" {OTHER_VALUE}{}.", other.unwrap_or_default()),
                    [] => String::new(),
                    [one] => format!(" {DID_YOU_MEAN}\"{one}\"?"),
                    many => format!(" {DID_YOU_MEAN}{}?", many.iter().map(|l| format!("\"{l}\"")).collect::<Vec<_>>().join(" or ")),
                };
                bail!(
                    "{}{NOT_FOUND_WITHIN}{} ms.{near} Visible: {}{}",
                    sel.describe(),
                    timeout_ms,
                    visible(&els),
                    self.after_blind() + &unanswered + &std::mem::take(&mut self.hint)
                );
            }
            self.invalidate();
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
        }
    }

    /// Where to touch for a fixed position in a flow. It says nothing about what it is meant for, so graphene goes by
    /// what was there when the flow last passed: if that has moved, it is touched where it is now; if something
    /// else is there now, the step fails instead of pressing that.
    pub(super) fn resolve_position(&mut self, sel: &Selector, at: (i32, i32), screen: (i32, i32)) -> Result<(Option<Element>, (i32, i32))> {
        let before = self.known_key.as_ref().and_then(|k| self.known.of(k)).cloned();
        let deadline = Instant::now() + Duration::from_millis(2500);
        let (els, hit) = loop {
            let els = self.hierarchy().unwrap_or_default();
            let hit = crate::known::element_at(&els, at, screen);
            // (The screen may still be on its way to what it was.)
            let Some(b) = before.as_ref().filter(|b| b.target.is_some()) else { break (els, hit) };
            if hit.as_ref().is_some_and(|e| b.is_target(e, &els, screen)) || Instant::now() >= deadline {
                break (els, hit);
            }
            self.invalidate();
            std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
        };
        let there = hit.as_ref().map_or("nothing that can be touched".into(), |e| {
            let unlabelled = e.text.trim().is_empty() && e.desc.trim().is_empty();
            if unlabelled { format!("an unlabelled {}", e.short_class()) } else { format!("\"{}\"", util::short(&e.label(), 60)) }
        });
        if let Some((b, was)) = before.as_ref().and_then(|b| b.target.as_ref().map(|t| (b, t))) {
            if !hit.as_ref().is_some_and(|e| b.is_target(e, &els, screen)) {
                let moved = b.find(&els, screen).filter(|_| self.healable && self.cfg.flows.heal);
                if let (None, Some(_)) = (&moved, hit.as_ref().filter(|e| b.may_be(e))) {
                    self.log(&format!("       (at this position: {there}; last time {})", was.describe()));
                    self.blind = Some((self.steps.len() + 1, there));
                    self.note_touched(hit.as_ref(), &els, screen);
                    return Ok((None, at));
                }
                let Some(e) = moved else {
                    bail!(
                        "{} {MOVED}: {there} is there now, and it was {} when this flow last passed. Not touched. Name the element \
                         instead of its position: {}",
                        sel.describe(),
                        was.describe(),
                        self.on_screen(&els, screen)
                    );
                };
                let new_sel = record::stable_selector(&e, &els, screen);
                self.note_heal(sel, &new_sel, &format!("graphene (it has moved; {there} is at the old position now)"));
                self.note_touched(Some(&e), &els, screen);
                self.last_target = Some((e.clone(), new_sel));
                return Ok((Some(e.clone()), e.touch_point()));
            }
        }
        self.log(&format!("       (at this position: {there})"));
        self.blind = Some((self.steps.len() + 1, there));
        self.note_touched(hit.as_ref(), &els, screen);
        Ok((None, at))
    }

    /// A renamed button that pays, sends, deletes or the like is not pressed on a guess, however good: it may
    /// do at once what the old one only led to. It is named in the step's error instead.
    pub(super) fn unless_final(&mut self, e: Element, why: String) -> Option<(Element, String)> {
        if crate::known::is_final(&e.label(), &self.cfg.explore.avoid) {
            self.hint = format!(
                ". It may be called \"{}\" now ({}). graphene does not press a button like that on a guess: if it is the one, change the step",
                util::short(&e.label(), 60),
                why.trim_start_matches("graphene (").trim_end_matches(')')
            );
            return None;
        }
        Some((e, why))
    }

    /// The element of a step whose selector finds nothing any more, and how it was told.
    pub(super) fn find_renamed(&mut self, els: &[Element], sel: &Selector, screen: (i32, i32)) -> Option<(Element, String)> {
        self.find_by_another_name(els, sel, screen).filter(|(e, _)| record::may_be(e, sel, els, screen))
    }

    fn find_by_another_name(&mut self, els: &[Element], sel: &Selector, screen: (i32, i32)) -> Option<(Element, String)> {
        let before = self.known_key.as_ref().and_then(|k| self.known.of(k)).cloned();
        let another = |e: &Element| before.as_ref().is_some_and(|b| b.was_another(e));
        if let Some(e) = record::heal(els, sel, screen, another) {
            return Some((e, "graphene".into()));
        }
        if let Some(e) = before.as_ref().and_then(|b| b.renamed(els, screen)) {
            return self.unless_final(e, "graphene (the new button in its place since this flow last passed)".into());
        }
        // (Only a text can have been replaced in the code, and only one that says which element is meant.)
        let text = sel.any.as_ref().or(sel.text.as_ref()).or(sel.desc.as_ref()).or(sel.contains.as_ref())?.clone();
        if sel.has_place() || sel.index.is_some() {
            return None;
        }
        let changes = self.replaced.entry(text.clone()).or_insert_with(|| crate::known::replaced_in_code(&self.cfg, &text)).clone();
        let (e, commit) = changes.iter().find_map(|c| c.find(&text, els, screen).filter(|e| !another(e)).map(|e| (e, c.commit.clone())))?;
        self.unless_final(e, format!("graphene (renamed in the app's code by {commit})"))
    }

    /// Remember what the current step touches, for the flow's next run.
    pub(super) fn note_touched(&mut self, e: Option<&Element>, els: &[Element], screen: (i32, i32)) {
        if let Some(e) = e {
            // (A text in a row of a list is that row.)
            let row = crate::known::element_at(els, e.bounds.center(), screen);
            self.touched = row.iter().chain([e]).map(control_label).filter(|l| !l.is_empty()).collect();
            self.touched.dedup();
        }
        if let (true, Some(key)) = (self.healable, self.known_key.clone()) {
            self.known.note(key, crate::known::Touched::new(e, els, screen));
        }
    }

    /// Start a flow: what its steps touched when it last passed.
    pub fn begin_known(&mut self, source: Option<&Path>) {
        self.known = crate::known::Known::load(&self.cfg, source, &self.meta.platform);
        self.blind = None;
    }

    pub fn end_known(&mut self, passed: bool) {
        if passed {
            self.known.save(&self.cfg);
        }
        self.known = Default::default();
        self.blind = None;
    }

    /// After a step that found nothing: the step before it touched a position, which may have been the wrong thing.
    pub(super) fn after_blind(&self) -> String {
        match &self.blind {
            Some((step, there)) if *step == self.steps.len() => format!(
                ". The step before it touched a fixed position, where {there} was: if that is not what it was meant for, name the \
                 element there instead of its position"
            ),
            _ => String::new(),
        }
    }

    /// Find the element to touch, hiding the keyboard when that covers it: the tap would type a key instead.
    pub(super) fn resolve_uncovered(&mut self, sel: &Selector, timeout_ms: u64) -> Result<(Option<Element>, (i32, i32))> {
        let (mut el, mut at) = self.resolve(sel, timeout_ms, true)?;
        if el.as_ref().is_none_or(|e| e.class == "Key") {
            return Ok((el, at));
        }
        if self.is_web() {
            return self.resolve_on_page(sel, timeout_ms, el, at);
        }
        let screen = self.screen_size()?;
        let els = self.hierarchy()?;
        if keyboard_top(&els).is_none() && el.as_ref().is_some_and(|e| ui::under_footer(e, &els, screen)) {
            self.log("       (it is covered at the bottom of the screen: scrolling it into reach)");
            self.drag_list(screen.1 * 30 / 100)?;
            self.settle(None)?;
            (el, at) = self.resolve(sel, timeout_ms, true)?;
        }
        let Some(top) = self.keyboard_over(at.1)? else { return Ok((el, at)) };
        self.hide_keyboard(top, sel)?;
        let (el, at) = self.resolve(sel, timeout_ms, true)?;
        if self.keyboard_over(at.1)?.is_some() {
            bail!("{} is still under the keyboard after hiding it", sel.describe());
        }
        Ok((el, at))
    }

    /// On a web page the browser itself scrolls an element into view, and says what lies over it: a cookie banner, a
    /// dialog that is closing. That gets the time to go away.
    pub(super) fn resolve_on_page(
        &mut self,
        sel: &Selector,
        timeout_ms: u64,
        mut el: Option<Element>,
        mut at: (i32, i32),
    ) -> Result<(Option<Element>, (i32, i32))> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut scrolls = 0;
        loop {
            let Some(e) = &el else { return Ok((el, at)) };
            let Some(r) = self.device.reveal(e)? else { return Ok((el, at)) };
            if r.over.is_empty() && (!r.moved || scrolls >= 5) {
                return Ok((el, at));
            }
            if !r.over.is_empty() && Instant::now() >= deadline {
                bail!("{} is covered by \"{}\": a tap would press that instead", sel.describe(), util::short(&r.over, 60));
            }
            if !r.over.is_empty() {
                std::thread::sleep(Duration::from_millis(self.cfg.timeouts.poll_ms));
            }
            scrolls += 1;
            self.invalidate();
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            (el, at) = self.resolve(sel, left.max(1000), true)?;
        }
    }

    /// The top of the on-screen keyboard, when it covers the height `y`.
    pub(super) fn keyboard_over(&mut self, y: i32) -> Result<Option<i32>> {
        let els = self.hierarchy()?;
        let mut top = keyboard_top(&els);
        // Where its keys are not among the elements (Android), ask the device, if there can be a keyboard there.
        if top.is_none() && y > self.screen_size()?.1 / 3 && els.iter().any(|e| e.focused) {
            top = self.device.keyboard_top();
        }
        Ok(top.filter(|top| y >= *top))
    }

    /// Hide the keyboard (its top at `top`) that covers `sel`, with the keyboard's Done (on its toolbar or its
    /// return key). Without one, say so rather than tap a key or submit the form with another return key.
    pub(super) fn hide_keyboard(&mut self, top: i32, sel: &Selector) -> Result<()> {
        if self.device.platform() == Platform::Android {
            self.log("       (hiding the keyboard, which covers the element)");
            self.device.press(Key::Back)?;
            self.settle(None)?;
            return Ok(());
        }
        let els = self.hierarchy()?;
        let done = els.iter().find(|e| {
            let label = if e.text.trim().is_empty() { &e.desc } else { &e.text };
            label.trim().eq_ignore_ascii_case("done")
                && e.enabled
                && (e.class == "Key" || (e.bounds.y2 <= top + 4 && e.bounds.y1 >= top - 80))
        });
        // A plain "return" closes the keyboard of a one-line field. (In a text view it types a new line, and keys named
        // Go, Search or Send do something.)
        let one_line = !els.iter().any(|e| e.class == "TextView" && e.editable);
        let done = done.or_else(|| els.iter().find(|e| one_line && e.class == "Key" && e.label().trim().eq_ignore_ascii_case("return")));
        let Some(done) = done else {
            bail!(
                "{} is under the keyboard and the keyboard has no Done key: hide it first (a step tapping a blank area \
                 above it, or `enter` where return does not submit)",
                sel.describe()
            );
        };
        let (x, y) = done.bounds.center();
        self.log("       (hiding the keyboard, which covers the element)");
        self.device.tap(x, y)?;
        self.settle(None)?;
        Ok(())
    }

    /// Does this step type a password that is not marked as one? By what the screen says of the field, or else by the
    /// field's name.
    pub fn types_password(&mut self, action: &Action) -> bool {
        self.field_is_password(action).unwrap_or_else(|| action.target().is_some_and(Selector::names_password))
    }

    /// The same, or nothing when the field is not on the screen (yet) and so nobody can say.
    pub(super) fn field_is_password(&mut self, action: &Action) -> Option<bool> {
        let Action::Input { target, text, secret: false, .. } = action else { return Some(false) };
        if text.is_empty() {
            return Some(false);
        }
        let screen = self.screen_size().unwrap_or((i32::MAX, i32::MAX));
        let els = self.hierarchy().unwrap_or_default();
        let Some(t) = target else {
            let fields: Vec<&Element> = ui::interesting(&els, screen).into_iter().filter(|e| e.editable && e.enabled).collect();
            return match (fields.iter().find(|e| e.focused), fields.as_slice()) {
                (Some(e), _) => Some(e.password),
                (None, []) => None,
                (None, all) => Some(all.len() == 1 && all[0].password),
            };
        };
        if let Some(n) = t.element {
            return self.listing.get(n).map(|e| e.password);
        }
        let found = ui::find_all(&els, t, screen);
        let field = found.iter().find(|e| e.editable).copied().or_else(|| ui::field_of(&els, found.first()?, screen));
        // (A code or a hint next to a password is not one. An app that draws its own fields does not say.)
        field.map(|e| e.password || t.names_password())
    }

    /// Where a step that names no field types, when no field has the focus: the only one on the screen. `None`: type
    /// where the focus is. Typing with the focus nowhere would type into nothing, and the steps after it would test a
    /// screen where nothing was typed.
    pub(super) fn field_to_type_into(&mut self, text: &str, secret: bool) -> Result<Option<Selector>> {
        if self.at_field {
            return Ok(None);
        }
        let els = self.hierarchy()?;
        // (iOS says of no element that it has the focus: a keyboard on the screen says that one has.)
        if els.iter().any(|e| e.focused && e.editable) || keyboard_top(&els).is_some() {
            return Ok(None);
        }
        let screen = self.screen_size()?;
        let fields: Vec<&Element> = ui::interesting(&els, screen).into_iter().filter(|e| e.editable && e.enabled).collect();
        let what = if secret { "it".to_string() } else { format!("\"{}\"", util::short(text, 40)) };
        match fields.as_slice() {
            [one] => Ok(Some(record::stable_selector(one, &els, screen))),
            [] => bail!("there is no field on the screen to type {what} into ({NO_FIELD})"),
            many => {
                let names: Vec<String> = many.iter().map(|e| format!("\"{}\"", util::short(&e.label(), 30))).collect();
                bail!(
                    "{NO_FIELD} to type {what} into, and the screen has {}: {}. Name the field, e.g. enter {what} into {}",
                    many.len(),
                    names.join(", "),
                    names[0]
                )
            }
        }
    }
}
