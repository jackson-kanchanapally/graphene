//! Screenshots and videos, and comparing the screen with a picture or a design.

use super::*;

/// Set to renew the pictures screens are compared with, instead of comparing.
pub const RENEW_SCREENSHOTS: &str = "GRAPHENE_UPDATE_SCREENSHOTS";

/// Starts the error of a design that could not be read (from Figma or its cache).
pub const DESIGN_UNREAD: &str = "the design could not be read: ";

/// Starts the error of a `strict` design step whose screen differs: the step made the issue already.
pub const DIFFERS_FROM_DESIGN: &str = "the screen differs from its design: ";

/// Starts the error of a screen that is not the one a design shows.
pub const NOT_THE_DESIGN: &str = "the screen does not look like the design";

/// A picture that took this long to read may be of a screen that has gone.
pub(super) const OLD_PICTURE: Duration = Duration::from_secs(2);

/// Is there nothing drawn between the title bar and the tab bar of this screenshot? Counts neighbouring points that
/// differ, so a colour or a gradient is plain, and a line of text is not.
pub(super) fn plain_picture(png: &[u8]) -> bool {
    let Ok(img) = image::load_from_memory(png).map(|i| i.to_rgb8()) else { return false };
    let (w, h) = img.dimensions();
    let (mut points, mut edges) = (0u32, 0u32);
    for y in (h * 14 / 100..h * 92 / 100).step_by(4) {
        for x in (4..w).step_by(4) {
            let (a, b) = (img.get_pixel(x - 4, y), img.get_pixel(x, y));
            points += 1;
            edges += u32::from((0..3).any(|i| a[i].abs_diff(b[i]) > 24));
        }
    }
    points > 0 && edges * 2000 < points
}

impl Session {
    /// Take a screenshot now; returns its path relative to the run folder.
    pub fn capture(&mut self, name: &str, mark: Option<Rect>) -> Option<String> {
        let png = match self.device.screenshot() {
            Ok(p) => p,
            Err(e) => {
                self.log(&format!("       (screenshot failed: {e})"));
                return None;
            }
        };
        self.remember_shot(&png);
        let scale = self.device.screenshot_scale();
        let mark = if self.cfg.evidence.annotate { mark.map(|r| r.scale(scale)) } else { None };
        let rel = format!("screenshots/{name}.jpg");
        self.evidence.save(png, self.dir.join(&rel), mark);
        Some(rel)
    }

    /// The current screen as PNG. Reuses the step's screenshot when nothing has changed the screen since.
    pub fn screenshot_png(&mut self) -> Result<Vec<u8>> {
        if let (Some((t, shown, png)), Some((_, els))) = (&self.shot, &self.cache) {
            if t.elapsed() < Duration::from_millis(2000) && *shown == layout(els) {
                return Ok(png.clone());
            }
        }
        let png = self.device.screenshot()?;
        self.remember_shot(&png);
        Ok(png)
    }

    /// Keep a screenshot for reuse, with the layout read just before it (when there is one).
    pub(super) fn remember_shot(&mut self, png: &[u8]) {
        self.shot = self.cache.as_ref().map(|(_, els)| (Instant::now(), layout(els), png.to_vec()));
    }

    /// Evidence that a flow passed: a screenshot of the screen it ended on, on its last step (unless that step has
    /// one, or `evidence.pass_screenshot` / `evidence.screenshots: off` say not to).
    pub fn flow_evidence(&mut self) {
        self.check_quiet_tap(true);
        self.await_loading();
        if !self.cfg.evidence.pass_screenshot || self.cfg.evidence.screenshots == crate::config::ScreenshotMode::Off {
            return;
        }
        let Some(last) = self.steps.last() else { return };
        if last.screenshot.is_some() || last.status != StepStatus::Passed {
            return;
        }
        let i = last.index;
        if let (Some(shot), Some(rec)) = (self.capture(&format!("{i:03}-passed"), None), self.steps.get_mut(i - 1)) {
            rec.screenshot = Some(shot);
        }
    }

    pub(super) fn step_screenshot(&mut self, step: Option<usize>) -> Option<String> {
        if let Some(i) = step {
            if let Some(s) = self.steps.get(i - 1).and_then(|s| s.screenshot.clone()) {
                return Some(s);
            }
            let mark = self.step_mark.filter(|(n, _)| *n == i).map(|(_, r)| r);
            let shot = self.capture(&format!("{i:03}-evidence"), mark);
            if let (Some(s), Some(rec)) = (shot.clone(), self.steps.get_mut(i - 1)) {
                rec.screenshot = Some(s);
            }
            return shot;
        }
        None
    }

    /// The screen, or a part of it (in element units), as PNG in full size.
    pub(super) fn part_of_screen(&mut self, part: Option<Rect>) -> Result<Vec<u8>> {
        let png = self.device.screenshot()?;
        match part {
            Some(r) => {
                let scale = self.device.screenshot_scale();
                crate::evidence::crop(&png, r.scale(scale))
            }
            None => Ok(png),
        }
    }

    /// Keep a picture as the current step's screenshot.
    pub(super) fn own_picture(&mut self, name: &str, png: Vec<u8>) {
        let rel = format!("screenshots/{name}.jpg");
        self.evidence.save(png, self.dir.join(&rel), None);
        self.own_shot = Some(rel);
    }

    pub(super) fn same_screenshot(&mut self, path: &Path, crop: Option<&Selector>, least: f64, wait: u64) -> Result<()> {
        let mut path = self.cfg.resolve(&path.to_string_lossy());
        if path.extension().is_none() {
            path.set_extension("png");
        }
        let part = match crop {
            Some(c) => Some(self.resolve(c, wait, false)?.0.context("a point is not a part of the screen")?.bounds),
            None => None,
        };
        let renew = std::env::var_os(RENEW_SCREENSHOTS).is_some();
        if !renew && !path.is_file() {
            bail!("there is no picture to compare with at {}: `graphene run … --update-screenshots` takes it", path.display());
        }
        // The screen may still be changing into what it should look like.
        let deadline = Instant::now() + Duration::from_millis(3000);
        let before = if path.is_file() { Some(std::fs::read(&path)?) } else { None };
        loop {
            let now = self.part_of_screen(part)?;
            let seen = before.as_ref().map(|b| crate::evidence::alike(b, &now));
            match seen {
                Some(Ok((same, _))) if same >= least => return Ok(()),
                _ if renew => {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    std::fs::write(&path, now).with_context(|| path.display().to_string())?;
                    self.meta.notes.push(format!("Updated the picture {}", path.display()));
                    return Ok(());
                }
                _ if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(400)),
                Some(Ok((same, marked))) => {
                    self.own_picture(&format!("{:03}-differences", self.steps.len() + 1), marked);
                    bail!(
                        "only {same:.1}% looks like {} ({least}% is needed); what differs is red in the screenshot. If the new look is \
                         right: `graphene run … --update-screenshots`",
                        path.display()
                    );
                }
                Some(Err(e)) => return Err(e.context(path.display().to_string())),
                None => bail!("{} could not be read", path.display()),
            }
        }
    }

    /// `match_design`: compare the screen with its design (design.rs). What differs is one issue of this screen, or with
    /// `strict` a failed step.
    pub(super) fn match_design(&mut self, d: &crate::design::Step) -> Result<()> {
        use crate::design::{self, Link};
        let sent = d.figma.is_empty();
        // The device's mode: for the dark frame, and to choose between a light and a dark one.
        let dark_mode = if self.variant.as_deref().is_some_and(|v| v.contains("dark")) {
            Some(true)
        } else {
            self.device.setting(crate::device::Setting::Appearance).ok().map(|a| a.trim().eq_ignore_ascii_case("dark"))
        };
        let dark = d.dark.is_some() && dark_mode == Some(true);
        let url = if dark { d.dark.clone().unwrap_or_default() } else { d.figma.clone() };
        let unread = |e: anyhow::Error| anyhow::anyhow!("{DESIGN_UNREAD}{e:#}");
        let vars = d.vars();
        let local = sent || design::is_file(&url);
        // (Each design: what Figma gave, its link, and what to call it.)
        let mut sources = vec![];
        let mut note = None;
        if sent {
            let dir = self.cfg.resolve(design::SENT);
            let files = design::sent(&dir);
            if files.is_empty() {
                return Err(unread(anyhow::anyhow!(
                    "no designs from Figma yet in {}: run `graphene figma`, then in Figma select the screens (or the \
                     section around them) and run the graphene plugin. Or give the step a link or a design file",
                    design::SENT
                )));
            }
            for f in files {
                let (answer, link) = design::from_file(&f, &d.ignore_layers).map_err(unread)?;
                sources.push((answer, link, f.file_name().unwrap_or_default().to_string_lossy().to_string()));
            }
        } else if local {
            let (answer, link) = design::from_file(&self.cfg.resolve(url.trim()), &d.ignore_layers).map_err(unread)?;
            sources.push((answer, link, url.trim().to_string()));
        } else {
            let link = Link::parse(&url).map_err(unread)?;
            let (answer, n) = design::load(&self.cfg.resolve(crate::config::WORKSPACE), &link, &vars).map_err(unread)?;
            note = n;
            sources.push((answer, link, String::new()));
        }
        let note_free = note.is_none();
        if dark {
            let which = if local { url.trim().to_string() } else { format!("frame {}", sources[0].1.node) };
            self.log(&format!("       (dark mode: compared with {which})"));
        }
        if let Some(n) = note {
            self.log(&format!("       ({n})"));
            self.meta.notes.push(n);
        }
        let mut frames = vec![];
        let mut whence = vec![];
        for (answer, link, label) in &sources {
            for f in design::frames(answer, &d.ignore_layers).map_err(unread)? {
                // (A frame of a section is fetched as a picture by its own id.)
                whence.push((Link { file: link.file.clone(), node: if local { link.node.clone() } else { f.id.clone() } }, label.clone()));
                frames.push(f);
            }
        }
        // (Of frames alike, the one of the test's feature, or else named like the test.)
        let about = self.feature.clone().or_else(|| self.flow.clone()).unwrap_or_default();
        let closest = |seen: &design::Seen| design::pick(&frames, seen, &d.ignore, d.tolerance, d.colours, dark_mode, &about);
        // (The screen may still be loading what the design shows: look again for a few seconds, while it changes, by its
        // texts alone. Then once with its colours.)
        let deadline = Instant::now() + Duration::from_millis(4000);
        let mut before = String::new();
        let (els, screen) = loop {
            self.invalidate();
            let els = self.hierarchy()?;
            let screen = self.screen_size()?;
            let seen = self.seen_for_design(&els, screen, None)?;
            let now = texts(&els);
            let settled = now == before;
            before = now;
            if closest(&seen).is_some_and(|(_, r)| r.fits(frames.len())) || Instant::now() >= deadline || settled {
                break (els, screen);
            }
            std::thread::sleep(Duration::from_millis(600));
        };
        let png = self.device.screenshot()?;
        let seen = self.seen_for_design(&els, screen, Some(&png))?;
        let (k, report) = closest(&seen).context("the design has no frames")?;
        let frame = &frames[k];
        let (link, label) = whence[k].clone();
        let name = frame.label();
        let url = if sent || (frames.len() > 1 && !local) {
            if local { format!("{label}, frame \"{}\"", frame.name) } else { format!("{url} → frame {}", frame.id) }
        } else {
            url
        };
        let step = self.steps.len() + 1;
        self.own_picture(&format!("{step:03}-screen"), png);
        // (Only with differences to show, and not while Figma can't be read.)
        let wanted = !report.diffs.is_empty() && note_free && report.fits(frames.len()) && !local;
        let workspace = self.cfg.resolve(crate::config::WORKSPACE);
        let picture = wanted.then(|| design::picture(&workspace, &link, &vars)).flatten().map(|p| {
            let rel = format!("screenshots/{step:03}-design.jpg");
            self.evidence.save(p, self.dir.join(&rel), None);
            rel
        });
        if !report.fits(frames.len()) {
            if frames.len() > 1 {
                bail!(
                    "{NOT_THE_DESIGN}: none of the {} frames is this screen (the closest, {name}, has {} of its {} \
                     texts on it, and {} of the screen's {}). Were this screen's frames sent from Figma? Texts that are \
                     sample data go in `ignore`",
                    frames.len(),
                    report.matched,
                    report.texts,
                    report.found,
                    report.shown
                );
            }
            bail!(
                "{NOT_THE_DESIGN} {name}: only {} of its {} texts are on it. Is the step on the right \
                 screen, and the link to the right frame? Texts that are sample data go in `ignore`",
                report.matched,
                report.texts
            );
        }
        // (Of several, which one: the frame's name alone is often "Frame 12".)
        let chosen = if frames.len() > 1 { format!(" (the closest of {} frames)", frames.len()) } else { String::new() };
        if report.diffs.is_empty() {
            self.log(&format!("       matches the design {name}{chosen}"));
            return Ok(());
        }
        let lines: Vec<String> = report.diffs.iter().map(ToString::to_string).collect();
        let places = if lines.len() == 1 { "1 place".to_string() } else { format!("{} places", lines.len()) };
        // (Listed with the findings at the end of the run, not here between the steps.)
        self.log(&format!("       ≠ differs in {places} from the design {name}{chosen}"));
        let mut description = format!("The screen differs in {places} from its design {name} ({url}):\n");
        for l in &lines {
            description.push_str(&format!("- {l}\n"));
        }
        if !dark && d.dark.is_some() {
            description.push_str("\n(Compared with the light frame: the device was not in dark mode.)\n");
        }
        let title = format!("Differs in {places} from the design {name}");
        // (With `strict` the step fails: this is its issue, and no other is made for it.)
        let severity = if d.strict { Severity::Medium } else { Severity::Low };
        let mut f = Finding::new(title, severity, Category::Design, Owner::Client, description);
        f.points = lines.clone();
        f.key = format!("design|{}|{}", self.flow.clone().unwrap_or_default(), if frame.id.is_empty() { &link.node } else { &frame.id });
        if let Some(p) = picture {
            f.evidence.push(p);
        }
        self.record_finding(f, Some(step), None);
        if d.strict {
            bail!("{DIFFERS_FROM_DESIGN}{places} from {name}, first {}", lines.first().cloned().unwrap_or_default());
        }
        Ok(())
    }

    /// The screen as `match_design` compares it: its elements in points, with colours from the browser or a screenshot.
    /// Without a screenshot, its texts and places alone.
    pub(super) fn seen_for_design(&mut self, els: &[Element], screen: (i32, i32), png: Option<&[u8]>) -> Result<crate::design::Seen> {
        use crate::design::{self, Align, Item, Rect as R, Rgb, Seen};
        let density = self.device.density().max(0.01);
        let shown = ui::interesting(els, screen);
        let boxes: Vec<crate::device::Rect> = shown.iter().map(|e| e.bounds).collect();
        let styles = if png.is_some() { self.device.styles(&boxes).unwrap_or(None) } else { None };
        let img = png.and_then(|p| image::load_from_memory(p).ok()).map(|i| i.to_rgb8());
        // Screenshot pixels per element unit.
        let px = img.as_ref().map_or(1.0, |i| i.width() as f32 / screen.0.max(1) as f32);
        let part = |r: &crate::device::Rect, inset: f32| -> (u32, u32, u32, u32) {
            let x = ((r.x1 as f32 + inset) * px).max(0.0) as u32;
            let y = ((r.y1 as f32 + inset) * px).max(0.0) as u32;
            let w = (((r.x2 - r.x1) as f32 - 2.0 * inset) * px).max(1.0) as u32;
            let h = (((r.y2 - r.y1) as f32 - 2.0 * inset) * px).max(1.0) as u32;
            (x, y, w, h)
        };
        let mut items = vec![];
        for (k, e) in shown.iter().enumerate() {
            let b = &e.bounds;
            let rect = R {
                x: b.x1 as f32 / density,
                y: b.y1 as f32 / density,
                w: (b.x2 - b.x1) as f32 / density,
                h: (b.y2 - b.y1) as f32 / density,
            };
            let control = e.clickable || e.editable;
            // (What the screen shows: an element's id or kind is no text of it.)
            let label = if e.text.trim().is_empty() { e.desc.trim() } else { e.text.trim() };
            let mut it = Item {
                label: label.to_string(),
                rect,
                control,
                editable: e.editable,
                icon: e.class.contains("Image") || e.class.ends_with("Icon"),
                ..Default::default()
            };
            match styles.as_ref().and_then(|s| s.at.get(k).cloned().flatten()) {
                Some(st) => {
                    it.color = Rgb::css(&st.color);
                    it.fill = control.then(|| st.background.as_deref().and_then(Rgb::css)).flatten();
                    it.size = st.size;
                    it.weight = st.weight;
                    it.family = (!st.family.is_empty()).then(|| st.family.clone());
                    it.align = Align::from_css(&st.align);
                    if control {
                        it.radius = st.radius.map(|r| r / density);
                        it.border = st.border.as_deref().and_then(Rgb::css);
                    }
                }
                None => {
                    if let Some(img) = &img {
                        if control {
                            // (The control's own colour: above its text, inside its border, away from rounded ends and
                            // from an icon at either end.)
                            let (w, h) = (b.x2 - b.x1, b.y2 - b.y1);
                            let band = crate::device::Rect {
                                x1: b.x1 + w / 5,
                                y1: b.y1 + (h * 3 / 20).max(2),
                                x2: b.x2 - w / 5,
                                y2: b.y1 + (h * 3 / 10).max(3),
                            };
                            let (x, y, w, hh) = part(&band, 0.0);
                            it.fill = design::main_colour(img, x, y, w, hh);
                        } else {
                            let (x, y, w, h) = part(b, 0.0);
                            it.color = design::ink_colour(img, x, y, w, h);
                        }
                    }
                }
            }
            items.push(it);
        }
        let background = styles
            .as_ref()
            .and_then(|s| s.page.as_deref().and_then(Rgb::css))
            .or_else(|| img.as_ref().and_then(|i| design::main_colour(i, 0, i.height() / 10, i.width(), i.height() * 8 / 10)));
        Ok(Seen { width: screen.0 as f32 / density, height: screen.1 as f32 / density, background, items })
    }

    /// Film the screen into `videos/<name>.mp4` of this run.
    pub fn start_recording(&mut self, name: &str) -> Result<()> {
        if self.filming {
            bail!("the screen is being recorded already (stop that recording first)");
        }
        let name = name.trim().trim_end_matches(".mp4");
        let rel = Path::new(name);
        let inside = rel.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
        if name.is_empty() || name.ends_with('/') || !inside {
            bail!("invalid path `{name}`: a file name is needed, inside the run's folder");
        }
        let to = self.dir.join("videos").join(format!("{name}.mp4"));
        std::fs::create_dir_all(to.parent().unwrap_or(&self.dir))?;
        self.device.start_recording(&to)?;
        self.filming = true;
        Ok(())
    }

    pub fn stop_recording(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.filming) {
            return Ok(());
        }
        for f in self.device.stop_recording()? {
            self.log(&format!("       video: {}", f.display()));
            self.meta.notes.push(format!("Video: {}", f.strip_prefix(&self.dir).unwrap_or(&f).display()));
        }
        Ok(())
    }
}
