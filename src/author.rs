//! `graphene new`: a person writes a test step by step, without AI and without knowing the names of things. graphene
//! shows what is on the screen with numbers, does what is asked (a number, or a step in plain words), and writes down
//! what worked as a flow. Nothing of this is a test run: it leaves no results, and a step that failed is not kept.

use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

use crate::config::Config;
use crate::device::Element;
use crate::flow::Action;
use crate::scenario;
use crate::session::{Session, StartOptions};
use crate::ui::Selector;
use crate::{record, runner, term, util};

/// The most lines of a screen shown at once; `more` shows the rest.
const SHOWN: usize = 40;

const HELP: &str = "\
  3               tap number 3, or type into it when it is a field
  check 3         the test must see number 3 here
  hold 3          press number 3 for long
  undo            take the last step out of the test
  steps           what the test does so far
  more            everything on the screen
  done            save the test
  quit            leave without saving
Or a step in plain words:
  tap 'Sign in'              enter 'lamp' into Search      scroll to 'Terms'
  verify 'Welcome' is shown  verify 'Error' is not shown   go back
  wait for 'Home'            select 'Express' from Delivery";

pub struct Options {
    pub name: Option<String>,
    pub feature: Option<String>,
    /// Start with the app's data cleared, and have the test do so too.
    pub fresh: bool,
    pub start: StartOptions,
}

/// Lines typed at the keyboard. They end when graphene is asked to stop: reading the keyboard itself would wait on.
pub struct Typed {
    lines: std::sync::mpsc::Receiver<std::io::Result<String>>,
    line: Vec<u8>,
    at: usize,
}

impl Typed {
    pub fn new() -> Typed {
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let mut l = String::new();
                let r = std::io::stdin().read_line(&mut l);
                let over = !matches!(r, Ok(n) if n > 0);
                if over && r.is_ok() || tx.send(r.map(|_| l)).is_err() || over {
                    break;
                }
            }
        });
        Typed { lines, line: vec![], at: 0 }
    }
}

impl Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for Typed {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        use std::sync::mpsc::RecvTimeoutError::{Disconnected, Timeout};
        while self.at >= self.line.len() && !util::stopping() {
            match self.lines.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(l) => (self.line, self.at) = (l?.into_bytes(), 0),
                Err(Timeout) => {}
                Err(Disconnected) => break,
            }
        }
        Ok(&self.line[self.at..])
    }

    fn consume(&mut self, n: usize) {
        self.at += n;
    }
}

/// The test that was written, and the values it was given for passwords (never saved).
pub struct Written {
    pub file: PathBuf,
    pub secrets: Vec<(String, String)>,
}

struct Step {
    says: String,
    check: bool,
    /// How many recorded steps there were before it.
    before: usize,
    /// The step to do again when a later one is taken back.
    again: Action,
}

struct Author<'a> {
    s: &'a mut Session,
    input: &'a mut dyn BufRead,
    out: &'a mut dyn Write,
    /// A person at a keyboard: a password can be typed unseen.
    terminal: bool,
    fresh: bool,
    steps: Vec<Step>,
    secrets: Vec<(String, String)>,
    /// The person has said that it is done, or not to be kept.
    over: bool,
    /// What each number of the screen shown stands for: its place in the listing.
    numbers: Vec<usize>,
    /// The labels on the screen before the last step, to point out what it brought.
    seen: BTreeSet<String>,
}

/// Write a test with the person at `input`. `None`: they left without saving.
pub fn write(cfg: &Config, o: Options, input: &mut dyn BufRead, out: &mut dyn Write, terminal: bool) -> Result<Option<Written>> {
    let mut cfg = cfg.clone();
    cfg.flows.record = true;
    cfg.evidence.screenshots = crate::config::ScreenshotMode::Off;
    // (A person waits for each answer: a name that is not there is said soon.)
    cfg.timeouts.element_ms = cfg.timeouts.element_ms.min(4000);
    let mut s = Session::start(cfg.clone(), o.start)?;
    s.quiet = true;
    let mut a = Author {
        s: &mut s,
        input,
        out,
        terminal,
        fresh: o.fresh,
        steps: vec![],
        secrets: vec![],
        numbers: vec![],
        over: false,
        seen: BTreeSet::new(),
    };
    let r = a.talk(o.name, o.feature);
    // Ended without `done` or `quit` (Ctrl-C, a closed terminal, a device that is gone): the work is not lost. It is kept
    // apart from the tests: `graphene run all` must not count half a test.
    let kept = if a.over || a.steps.is_empty() { None } else { a.keep().ok() };
    s.discard();
    match (r, kept) {
        (Err(e), Some(f)) => Err(e.context(format!("your steps so far are kept in {}", f.display()))),
        (Ok(_), Some(f)) => bail!("the test was not finished. Your steps so far are kept in {}", f.display()),
        (r, None) => r,
    }
}

impl Author<'_> {
    fn say(&mut self, t: &str) -> Result<()> {
        writeln!(self.out, "{}", term::out().text(t))?;
        Ok(())
    }

    /// A line typed by the person; `None` when there will be no more.
    fn ask(&mut self, what: &str) -> Result<Option<String>> {
        write!(self.out, "{}", term::out().prompt(what))?;
        self.out.flush()?;
        let mut l = String::new();
        Ok((self.input.read_line(&mut l)? > 0).then(|| l.trim().to_string()))
    }

    /// The same, not shown as it is typed.
    fn ask_unseen(&mut self, what: &str) -> Result<Option<String>> {
        let echo = |on: &str| std::process::Command::new("stty").arg(on).stdin(std::process::Stdio::inherit()).status();
        let hidden = self.terminal && cfg!(unix) && echo("-echo").is_ok_and(|s| s.success());
        let answer = self.ask(what);
        if hidden {
            let _ = echo("echo");
            self.say("")?;
        }
        answer
    }

    fn talk(&mut self, name: Option<String>, feature: Option<String>) -> Result<Option<Written>> {
        let (device, app) = (self.s.meta.device.clone(), self.s.app.clone());
        self.say(&format!("Writing a test on {device} for {app}. No AI is used.\nOpening the app…"))?;
        self.open()?;
        self.say("\nType the number of what to use, or `help`.")?;
        self.show(false)?;
        let finished = loop {
            let Some(line) = self.ask("\n> ")? else { break false };
            match line.to_lowercase().as_str() {
                "" => self.show(false)?,
                "help" | "?" | "h" => self.say(HELP)?,
                "more" => self.show(true)?,
                "steps" => self.list()?,
                "undo" => self.undo()?,
                "done" | "save" => {
                    if self.steps.is_empty() {
                        self.say("There is nothing to save yet: the test only opens the app. Type a number, or `quit`.")?;
                    } else if self.checks_something()? {
                        break true;
                    }
                }
                "quit" | "exit" | "q" => {
                    let sure = self.steps.is_empty()
                        || self
                            .ask("Leave without saving the test? [y]es, [n]o: ")?
                            .is_none_or(|a| matches!(a.to_lowercase().as_str(), "y" | "yes"));
                    if sure {
                        self.over = !util::stopping();
                        return Ok(None);
                    }
                }
                _ => self.step(&line)?,
            }
        };
        if !finished {
            return Ok(None);
        }
        let saved = self.save(name, feature)?;
        self.over = saved.is_some();
        Ok(saved)
    }

    /// Open the app as the test will: from its start, not where it was left.
    fn open(&mut self) -> Result<()> {
        for a in [Action::Stop, Action::Launch { clear_state: self.fresh }] {
            let out = self.s.perform(&a);
            if !out.ok {
                bail!("the app did not open: {}", out.error.unwrap_or_default());
            }
        }
        Ok(())
    }

    /// What is on the screen, numbered from 1; what the last step brought has a `+`.
    fn show(&mut self, all: bool) -> Result<()> {
        if let Err(e) = self.s.describe_screen() {
            if util::stopping() {
                return Ok(());
            }
            return self.say(&format!("The screen could not be read: {e:#}\nPress Enter to look again."));
        }
        let list = self.s.listing.clone();
        let kinds = kinds(&list);
        self.numbers = (0..list.len()).filter(|&i| kinds[i].is_some()).collect();
        let rows: Vec<(usize, String, &str)> =
            self.numbers.iter().zip(1..).map(|(&i, n)| (n, name_of(&list[i]), kinds[i].unwrap_or(""))).collect();
        let now: BTreeSet<String> = rows.iter().map(|(_, n, _)| n.clone()).collect();
        let shown = if all { rows.len() } else { rows.len().min(SHOWN) };
        let wide = rows[..shown].iter().map(|(_, n, _)| n.chars().count()).max().unwrap_or(0);
        self.say("")?;
        for (n, label, kind) in &rows[..shown] {
            let new = if !self.seen.is_empty() && !self.seen.contains(label) { '+' } else { ' ' };
            let p = term::out();
            let new = p.as_a(term::Role::Pass, &new.to_string());
            let line = format!("{new} {}  {label:<wide$}  {}", p.accent(&format!("{n:>3}")), p.muted(kind));
            writeln!(self.out, "{}", line.trim_end())?;
        }
        if rows.is_empty() {
            self.say("Nothing on this screen has a name. Press Enter to look again.")?;
        }
        if shown < rows.len() {
            self.say(&format!("  … and {} more: `more`", rows.len() - shown))?;
        }
        self.seen = now;
        Ok(())
    }

    fn list(&mut self) -> Result<()> {
        self.say("  1. Open the app")?;
        let says: Vec<String> = self.steps.iter().enumerate().map(|(i, s)| format!("  {}. {}", i + 2, s.says)).collect();
        says.iter().try_for_each(|l| self.say(l))
    }

    fn undo(&mut self) -> Result<()> {
        let Some(gone) = self.steps.pop() else { return self.say("There is no step to take out.") };
        self.s.recorded_steps(Some(gone.before));
        self.say(&format!("Taken out: {}.", gone.says))?;
        if !gone.again.mutates() {
            return Ok(());
        }
        // What it did in the app is still done, and a check of that would be wrong in the test. (Asked: a step before it
        // may pay or send.)
        let n = self.steps.len();
        let ask = match n {
            0 => "The app still has what it did. Open the app again? [Y]es, [n]o: ".to_string(),
            1 => "The app still has what it did. Open the app again and repeat the step before it? [Y]es, [n]o: ".to_string(),
            n => format!("The app still has what it did. Open the app again and repeat the {n} steps before it? [Y]es, [n]o: "),
        };
        if self.ask(&ask)?.is_none_or(|a| matches!(a.to_lowercase().as_str(), "n" | "no")) {
            return self.say("The app stays as it is. Bring it to where the test should go on, or the test may not pass.");
        }
        self.s.record = false;
        let done = self.repeat();
        self.s.record = true;
        done?;
        self.show(false)
    }

    fn repeat(&mut self) -> Result<()> {
        self.open()?;
        let steps: Vec<(String, Action)> = self.steps.iter().map(|s| (s.says.clone(), s.again.clone())).collect();
        for (says, a) in steps {
            let out = runner::run_step(self.s, &a, None);
            if !out.ok {
                return self.say(&format!("✗ {says}: it did not work this time. Bring the app there yourself."));
            }
            self.say(&format!("✓ {says}"))?;
        }
        Ok(())
    }

    /// Do one line of the person's: a number, or steps in words.
    fn step(&mut self, line: &str) -> Result<()> {
        let mut words = line.split_whitespace();
        let (first, second, rest) = (words.next().unwrap_or_default(), words.next(), words.next());
        let (verb, number) = match second {
            None => ("tap", first),
            Some(n) => (first, n),
        };
        if let (Ok(n), None) = (number.parse::<usize>(), rest) {
            let verb = verb.to_lowercase();
            if matches!(verb.as_str(), "tap" | "press" | "click" | "check" | "verify" | "see" | "hold") {
                return self.on_number(&verb, n);
            }
        }
        let compiled = scenario::compile(line);
        if !compiled.complete() {
            let what = compiled.unresolved().first().map_or(line.to_string(), |t| t.to_string());
            let hint = scenario::hint(&what);
            let hint = if hint.is_empty() { hint } else { format!("\n  → {hint}") };
            return self
                .say(&format!("Not understood: \"{what}\". Nothing was done. Type a number, or `help` for the words that work.{hint}"));
        }
        for action in compiled.actions() {
            let mut action = action.clone();
            // A password in the words is kept by a name, like one asked for.
            if let Action::Input { text, .. } = &action
                && !text.contains("${")
                && self.s.types_password(&action)
            {
                let given = text.clone();
                let Some((var, _)) = self.secret("That", Some(&given))? else { return self.say("Nothing was typed.") };
                let name = format!("${{{var}}}");
                if let Action::Input { text, .. } = &mut action {
                    *text = name.clone();
                }
                let says = crate::ui::plain_step(&action.describe());
                if let Action::Input { text, secret, .. } = &mut action {
                    (*text, *secret) = (given, true);
                }
                self.s.record_text = Some(name);
                if !self.perform(&action, Some(says.clone()), &says, false)? {
                    return Ok(());
                }
                continue;
            }
            let steps = match runner::with_values(self.s, vec![action.clone()]) {
                Ok(s) => s,
                Err(e) => return self.say(&format!("Nothing was done: {e:#}")),
            };
            // (Said as it was given: with the name of a value, not the value.)
            let says = crate::ui::plain_step(&action.describe());
            let ok = steps.iter().all(|a| self.perform(a, None, &says, is_check(a)).unwrap_or(false));
            if !ok {
                return Ok(());
            }
        }
        self.show(false)
    }

    fn on_number(&mut self, verb: &str, n: usize) -> Result<()> {
        let place = n.checked_sub(1).and_then(|i| self.numbers.get(i)).copied();
        let Some((i, el)) = place.and_then(|i| Some((i, self.s.listing.get(i)?.clone()))) else {
            return self.say(&format!("There is no number {n} on this screen."));
        };
        let (at, name) = (Selector { element: Some(i), ..Default::default() }, name_of(&el));
        // The number of a text is more often one to check than one to tap; in some apps a text is a button all the same.
        let mut verb = verb;
        if verb == "tap" && kinds(&self.s.listing)[i] == Some("") {
            let ask = format!("\"{name}\" is a text. [C]heck that it is shown, or [t]ap it? ");
            match self.ask(&ask)?.unwrap_or_default().to_lowercase().as_str() {
                "" | "c" | "check" => verb = "check",
                "t" | "tap" => {}
                _ => return self.say("Nothing was done."),
            }
        }
        let done = match verb {
            "check" | "verify" | "see" => {
                if !has_label(&el) {
                    return self.say("That has no text to check. Choose one that has.");
                }
                // (By its words, as the person sees them, and not by an id that would hold with any words.)
                let target = Selector::any(&el.label().split_whitespace().collect::<Vec<_>>().join(" "));
                self.perform(&Action::AssertVisible { target, timeout: None }, None, &format!("Check that \"{name}\" is shown"), true)?
            }
            "hold" => {
                let says = format!("Hold \"{name}\"");
                self.perform(&Action::LongPress(at), Some(says.clone()), &says, false)?
            }
            _ if el.password => {
                let Some((var, value)) = self.secret(&format!("\"{name}\""), None)? else { return self.say("Nothing was typed.") };
                self.s.record_text = Some(format!("${{{var}}}"));
                let says = format!("Type ${{{var}}} into \"{name}\"");
                let a = Action::Input { target: Some(at), text: value, clear: true, enter: false, secret: true };
                self.perform(&a, Some(says.clone()), &says, false)?
            }
            _ if el.editable => {
                let Some(raw) = self.ask(&format!("Type into \"{name}\": "))?.filter(|t| !t.is_empty()) else {
                    return self.say("Nothing was typed.");
                };
                let a = Action::Input { target: Some(at), text: raw.clone(), clear: true, enter: false, secret: false };
                let a = match runner::with_values(self.s, vec![a]) {
                    Ok(mut l) => l.remove(0),
                    Err(e) => return self.say(&format!("Nothing was typed: {e:#}")),
                };
                let says = format!("Type \"{raw}\" into \"{name}\"");
                self.perform(&a, Some(says.clone()), &says, false)?
            }
            _ => {
                let says = format!("Tap \"{name}\"");
                self.perform(&Action::Tap(at), Some(says.clone()), &says, false)?
            }
        };
        if done { self.show(false) } else { Ok(()) }
    }

    /// The name and value of a password (`given`, when it is known already): the test keeps the name.
    fn secret(&mut self, field: &str, given: Option<&str>) -> Result<Option<(String, String)>> {
        self.say(&format!("{field} is a password field. The test keeps a name for the password, never the password itself."))?;
        let name = self.ask("Its name (Enter: TEST_PASSWORD): ")?.unwrap_or_default();
        let name: String = if name.is_empty() { "TEST_PASSWORD".into() } else { name };
        let name = name.trim_start_matches("${").trim_end_matches('}').to_string();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            self.say("A name has letters, digits and _ only.")?;
            return Ok(None);
        }
        let known = self.secrets.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone());
        if let Some(v) = known.or_else(|| util::lookup_var(&name, &Default::default())) {
            if given.is_some_and(|g| g != v) {
                self.say(&format!("{name} already stands for another password. Give this one a name of its own."))?;
                return Ok(None);
            }
            return Ok(Some((name, v)));
        }
        if let Some(g) = given {
            self.secrets.push((name.clone(), g.to_string()));
            return Ok(Some((name, g.to_string())));
        }
        let Some(value) = self.ask_unseen(&format!("The password, for now ({name}): "))?.filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        self.secrets.push((name.clone(), value.clone()));
        Ok(Some((name, value)))
    }

    /// Do it on the device, and keep it in the test when it worked.
    fn perform(&mut self, action: &Action, label: Option<String>, says: &str, check: bool) -> Result<bool> {
        let before = self.s.recorded_steps(None);
        let out = runner::run_step(self.s, action, label.as_deref());
        if out.ok {
            let kept = self.s.recorded_from(before);
            self.steps.push(Step { says: says.to_string(), check, before, again: again(action, &kept) });
            self.say(&format!("✓ {says}"))?;
            if kept.iter().any(|k| serde_yaml::to_string(k).is_ok_and(|y| y.contains("point:"))) {
                self.say("It has no name, so the test finds it by its place on the screen, and may miss it on another device.")?;
            }
        } else {
            self.s.recorded_steps(Some(before));
            let why = out.error.unwrap_or_default();
            // (What else is on the screen is listed with numbers anyway.)
            let why = why.split(" Visible: ").next().unwrap_or_default().lines().next().unwrap_or_default().trim().to_string();
            self.say(&format!("✗ {says}: {why}\nNot added to the test."))?;
        }
        Ok(out.ok)
    }

    /// Whether the test checks anything, or the person wants it all the same.
    fn checks_something(&mut self) -> Result<bool> {
        if self.steps.iter().any(|s| s.check) {
            return Ok(true);
        }
        self.show(false)?;
        let ask = "\nThis test checks nothing yet: it would pass whatever the app shows at the end.\n\
                   What must be on the screen now? Its number, or Enter to save without a check: ";
        let Some(a) = self.ask(ask)?.filter(|a| !a.is_empty()) else { return Ok(true) };
        match a.trim_start_matches("check").trim().parse::<usize>() {
            Ok(n) => self.on_number("check", n)?,
            Err(_) => self.step(&a)?,
        }
        Ok(self.steps.iter().any(|s| s.check))
    }

    /// `None`: there was nobody to name it.
    fn save(&mut self, name: Option<String>, feature: Option<String>) -> Result<Option<Written>> {
        let mut name = name.filter(|n| !n.trim().is_empty());
        while name.is_none() {
            match self.ask("\nName of the test, such as \"Add to the cart\": ")? {
                Some(n) if n.is_empty() => {}
                Some(n) => name = Some(n),
                None => return Ok(None),
            }
        }
        let name = name.unwrap_or_default();
        let feature = match feature {
            Some(f) => Some(f),
            None => self.ask("Feature it belongs to, such as \"Cart\" (Enter: none): ")?.filter(|f| !f.is_empty()),
        };
        let cfg = self.s.cfg.clone();
        let dir = cfg.resolve(&cfg.flows.dir);
        cfg.ensure_workspace();
        std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
        let slug = Some(util::slug(&name)).filter(|s| !s.is_empty()).unwrap_or_else(|| "test".into());
        let mut file = dir.join(format!("{slug}.yaml"));
        let mut n = 2;
        while file.exists() {
            file = dir.join(format!("{slug}-{n}.yaml"));
            n += 1;
        }
        let steps = self.recorded();
        let header = format!("Written with `graphene new` on {}.", &util::now_rfc3339()[..10]);
        let text = record::flow_file(&name, feature.as_deref(), &header, &steps);
        std::fs::write(&file, &text).with_context(|| format!("writing {}", file.display()))?;
        self.say(&format!("\nSaved {}:\n", file.display()))?;
        let shown: Vec<String> = text.lines().filter(|l| !l.starts_with('#')).map(|l| format!("  {l}")).collect();
        self.say(&shown.join("\n"))?;
        Ok(Some(Written { file, secrets: std::mem::take(&mut self.secrets) }))
    }

    /// Keep a test that was not finished, apart from the others.
    fn keep(&mut self) -> Result<PathBuf> {
        let cfg = self.s.cfg.clone();
        let dir = cfg.root.join(crate::config::WORKSPACE).join("unfinished");
        crate::config::ensure_workspace_dir(&cfg.root.join(crate::config::WORKSPACE));
        std::fs::create_dir_all(&dir)?;
        let name = format!("Unfinished {}", util::run_stamp());
        let file = dir.join(format!("{}.yaml", util::slug(&name)));
        std::fs::write(&file, record::flow_file(&name, None, "Begun with `graphene new`, and not finished.", &self.recorded()))?;
        Ok(file)
    }

    fn recorded(&mut self) -> Vec<serde_yaml::Value> {
        let mut steps = self.s.take_recording();
        // (A test starts from a fresh launch: `launch` alone brings back the app where it was left.)
        if steps.first().and_then(serde_yaml::Value::as_str) == Some("launch") {
            steps.insert(0, serde_yaml::Value::String("stop".into()));
        }
        steps
    }
}

/// The step without the numbers of a screen that is gone: with the selectors it was recorded with, but its own text (what
/// is recorded of a password is its name).
fn again(a: &Action, recorded: &[serde_yaml::Value]) -> Action {
    let [one] = recorded else { return a.clone() };
    match (a, crate::flow::parse_step(one)) {
        (Action::Input { text, clear, enter, secret, .. }, Ok(Action::Input { target, .. })) => {
            Action::Input { target, text: text.clone(), clear: *clear, enter: *enter, secret: *secret }
        }
        (Action::Tap(_) | Action::LongPress(_), Ok(b)) => b,
        _ => a.clone(),
    }
}

fn has_label(e: &Element) -> bool {
    !e.text.trim().is_empty() || !e.desc.trim().is_empty()
}

fn name_of(e: &Element) -> String {
    if has_label(e) || !e.id.is_empty() {
        util::short(&e.label().split_whitespace().collect::<Vec<_>>().join(" "), 60)
    } else {
        "(no name)".into()
    }
}

/// What each element is to a person; `None` for what is not worth a line. A nameless button around a text (a row of a
/// list, on Android) is one thing with that text, and the text is what gets the line.
fn kinds(list: &[Element]) -> Vec<Option<&'static str>> {
    let mut kinds: Vec<Option<&'static str>> =
        list.iter().map(|e| (e.class != "Key" && (has_label(e) || e.clickable || e.editable)).then(|| kind(e))).collect();
    let far = |edge: fn(&Element) -> i32| i64::from(list.iter().map(edge).max().unwrap_or(0));
    let screen = far(|e| e.bounds.x2) * far(|e| e.bounds.y2);
    for (i, row) in list.iter().enumerate() {
        // (One that takes most of the screen is a background, not a button with a name.)
        if !row.clickable || row.editable || has_label(row) || row.bounds.area() * 2 > screen {
            continue;
        }
        let end = list[i + 1..].iter().position(|e| e.depth <= row.depth).map_or(list.len(), |n| i + 1 + n);
        let inside = i + 1..end;
        let own = |t: &Element| {
            !t.clickable
                && !t.editable
                && !list[inside.clone()].iter().any(|b| b.clickable && b.depth < t.depth && b.bounds.contains(&t.bounds))
        };
        if let Some(name) = inside.clone().find(|&j| has_label(&list[j]) && own(&list[j])) {
            let switch = list[inside.clone()].iter().find(|e| e.checked.is_some() && own(e));
            kinds[name] = Some(kind(switch.filter(|_| row.enabled && row.checked.is_none()).unwrap_or(row)));
            kinds[i] = None;
        }
    }
    kinds
}

fn kind(e: &Element) -> &'static str {
    match e {
        e if !e.enabled => "off for now",
        e if e.password => "password field",
        e if e.editable => "field",
        e if e.checked == Some(true) => "switch, on",
        e if e.checked == Some(false) => "switch, off",
        e if e.clickable => "button",
        _ => "",
    }
}

fn is_check(a: &Action) -> bool {
    matches!(
        a,
        Action::AssertVisible { .. }
            | Action::AssertNotVisible { .. }
            | Action::WaitFor { .. }
            | Action::ExpectApi { .. }
            | Action::MatchDesign(_)
            | Action::CheckUi
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Rect;

    fn el(text: &str, depth: usize, y: (i32, i32), clickable: bool) -> Element {
        let bounds = Rect { x1: 0, y1: y.0, x2: 400, y2: y.1 };
        Element { text: text.into(), depth, bounds, clickable, enabled: true, ..Default::default() }
    }

    #[test]
    fn a_nameless_row_is_listed_once_by_its_text() {
        let switch = Element { checked: Some(true), ..el("", 3, (110, 150), false) };
        let list = [
            el("", 0, (0, 800), true), // the background
            el("Settings", 1, (0, 40), false),
            el("", 1, (50, 100), true),
            el("Delivery", 2, (50, 70), false),
            el("Express, to the door", 2, (70, 100), false),
            el("", 1, (100, 160), true),
            el("Offers", 2, (110, 150), false),
            switch,
            el("", 1, (160, 200), true), // an icon: nothing inside has a name
            el("", 1, (200, 300), true),
            el("", 2, (200, 240), true),
            el("Remove", 3, (200, 240), false),
            el("Desk lamp", 2, (250, 290), false),
        ];
        let b = Some("button");
        let want = [b, Some(""), None, b, Some(""), None, Some("switch, on"), None, b, None, None, b, b];
        assert_eq!(kinds(&list), want);
        // (A listing without the background, as Android's.)
        assert_eq!(kinds(&list[1..]), want[1..]);
    }
}
