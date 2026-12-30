//! graphene's look in a terminal: its themes, what each kind of line is painted like, and the row that moves while a
//! step runs.
//!
//! Only a person's terminal gets any of it. Output that goes to a file, a pipe or an AI agent is the plain text it
//! always was, to the letter: scripts read it. So everything here takes plain text and paints it at the last moment, and
//! what is kept or sent (`run.json`, reports, MCP) never has a colour in it.
//!
//! As in the reports (`report/brand.rs`), the look is greys, and colour is kept for what it says: passed, failed, how
//! severe. A sign or a word always says the same as the colour, for who does not see it.

// (The tests print with the standard macros: see output.rs.)
#![cfg_attr(test, allow(dead_code))]

use anyhow::{Context, Result, bail};
use std::fmt::Write as _;
use std::io::{IsTerminal, Write as _};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

// ---- Themes ----

/// What a piece of text is, which the theme gives its colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Role {
    /// graphene's name and mark.
    Brand,
    /// Names and headings.
    Strong,
    /// What is only looked at when it is needed: numbers of steps, times, folders.
    Muted,
    /// What can be typed or opened: commands, files.
    Accent,
    Pass,
    Warn,
    Fail,
    Info,
}

use Role::*;

const ROLES: [(&str, Role); 8] = [
    ("brand", Brand),
    ("strong", Strong),
    ("muted", Muted),
    ("accent", Accent),
    ("pass", Pass),
    ("warn", Warn),
    ("fail", Fail),
    ("info", Info),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
    /// The colour the terminal writes in.
    Own,
    /// One of the terminal's own sixteen.
    Ansi(u8),
    Rgb(u8, u8, u8),
}

const fn hex(c: u32) -> Color {
    Color::Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// The background a theme is made for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Back {
    Any,
    Dark,
    Light,
}

#[derive(Debug)]
pub struct Theme {
    pub name: &'static str,
    pub about: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    back: Back,
    /// In the order of [`ROLES`].
    colors: [Color; 8],
}

use Color::{Ansi, Own};

/// The first is the default. It has to be read on black and on white alike, as nothing says which a terminal has.
pub const THEMES: [Theme; 6] = [
    Theme {
        name: "graphene",
        about: "greys, and the logo's green for passed; on dark and light backgrounds",
        back: Back::Any,
        colors: [Own, Own, hex(0x7C7C85), hex(0x4A82C4), hex(0x2B8F55), hex(0xB07A1E), hex(0xD9534F), hex(0x2F8A9C)],
    },
    Theme {
        name: "midnight",
        about: "brighter, for dark backgrounds",
        back: Back::Dark,
        colors: [hex(0xF2F2F5), hex(0xF2F2F5), hex(0x8E8E9A), hex(0x8AB4F8), hex(0x5FD68B), hex(0xF2C55C), hex(0xFF7B7B), hex(0x7DCFE0)],
    },
    Theme {
        name: "paper",
        about: "deeper, for light backgrounds",
        back: Back::Light,
        colors: [hex(0x0A0A0C), hex(0x0A0A0C), hex(0x66666E), hex(0x1D5FBF), hex(0x1A7F45), hex(0x8A5A00), hex(0xC02626), hex(0x0F6E84)],
    },
    Theme {
        name: "colorblind",
        about: "blue for passed and orange for failed, instead of green and red",
        back: Back::Any,
        colors: [Own, Own, hex(0x7C7C85), hex(0x7F7FB8), hex(0x2E86D1), hex(0x94852A), hex(0xCF5F14), hex(0x9A6FB0)],
    },
    Theme { name: "terminal", about: "the sixteen colours your terminal is set to", back: Back::Any, colors: SIXTEEN },
    Theme { name: "mono", about: "no colour, only bold and dim", back: Back::Any, colors: [Own; 8] },
];

/// Also what stands in for the colours of any theme in a terminal that has no others.
const SIXTEEN: [Color; 8] = [Own, Own, Ansi(8), Ansi(4), Ansi(2), Ansi(3), Ansi(1), Ansi(6)];

/// How many colours the terminal has.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Depth {
    Full,
    C256,
    C16,
}

/// A theme as it is painted here: with the user's own colours in it, for this terminal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    colors: [Color; 8],
    depth: Depth,
}

impl Look {
    fn color(&self, r: Role) -> Color {
        match (self.colors[r as usize], self.depth) {
            (Color::Rgb(..), Depth::C16) => SIXTEEN[r as usize],
            (c, _) => c,
        }
    }

    /// The codes that begin text of this kind.
    fn codes(&self, r: Role) -> String {
        let mono = self.colors.iter().all(|c| *c == Own);
        let mut codes = vec![];
        if matches!(r, Brand | Strong) || mono && matches!(r, Fail | Warn | Accent) {
            codes.push("1".to_string());
        }
        if mono && r == Muted {
            codes.push("2".into());
        }
        match self.color(r) {
            Own => {}
            Ansi(n) if n < 8 => codes.push(format!("{}", 30 + n)),
            Ansi(n) => codes.push(format!("{}", 82 + n)),
            Color::Rgb(r, g, b) if self.depth == Depth::Full => codes.push(format!("38;2;{r};{g};{b}")),
            Color::Rgb(r, g, b) => codes.push(format!("38;5;{}", nearest_256(r, g, b))),
        }
        codes.join(";")
    }
}

/// The nearest of the 256 colours: of the cube of 6×6×6, or of the greys.
fn nearest_256(r: u8, g: u8, b: u8) -> u8 {
    const STEPS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| (0..6).min_by_key(|&i| (STEPS[i] - v as i32).abs()).unwrap_or(0);
    let off = |x: [i32; 3]| x.iter().zip([r, g, b]).map(|(a, b)| (a - b as i32).pow(2)).sum::<i32>();
    let c = [near(r), near(g), near(b)];
    let grey = ((r as i32 + g as i32 + b as i32) / 3 - 8 + 5).clamp(0, 239) / 10;
    let by_cube = off(c.map(|i| STEPS[i]));
    if off([8 + 10 * grey; 3]) < by_cube { 232 + grey as u8 } else { (16 + 36 * c[0] + 6 * c[1] + c[2]) as u8 }
}

// ---- Which one: the user's choice ----

/// `~/.graphene/theme.yaml`: the look is the person's, not the project's, so it is not in `graphene.yaml`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Choice {
    theme: Option<String>,
    colors: std::collections::BTreeMap<String, String>,
}

pub fn file() -> PathBuf {
    crate::util::graphene_home().join("theme.yaml")
}

pub fn find(name: &str) -> Result<&'static Theme> {
    let names = || THEMES.iter().map(|t| t.name).collect::<Vec<_>>().join(", ");
    THEMES.iter().find(|t| t.name.eq_ignore_ascii_case(name.trim())).with_context(|| format!("there is no theme \"{name}\": {}", names()))
}

fn parse_color(s: &str) -> Option<Color> {
    const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
    let s = s.trim().to_lowercase();
    if let Some(h) = s.strip_prefix('#') {
        let n = u32::from_str_radix(h, 16).ok()?;
        return match h.len() {
            6 => Some(hex(n)),
            3 => Some(hex((n >> 8 & 15) * 0x110000 + (n >> 4 & 15) * 0x1100 + (n & 15) * 0x11)),
            _ => None,
        };
    }
    let at = |n: &str| NAMES.iter().position(|x| *x == n).map(|i| i as u8);
    match s.as_str() {
        "default" => Some(Own),
        "gray" | "grey" => Some(Ansi(8)),
        _ => s.strip_prefix("bright-").map_or_else(|| at(&s).map(Ansi), |n| at(n).map(|i| Ansi(i + 8))),
    }
}

/// The colours of `text` (theme.yaml), or of the theme `named` in the environment with the user's own on top.
fn chosen(text: &str, named: Option<&str>) -> Result<(&'static Theme, [Color; 8])> {
    let c: Choice = if text.trim().is_empty() { Choice::default() } else { serde_yaml::from_str(text)? };
    let theme = named.or(c.theme.as_deref()).map_or(Ok(&THEMES[0]), find)?;
    let mut colors = theme.colors;
    for (role, color) in &c.colors {
        let Some((_, r)) = ROLES.iter().find(|(n, _)| n == role) else {
            bail!("there is no colour \"{role}\": {}", ROLES.map(|(n, _)| n).join(", "));
        };
        colors[*r as usize] = parse_color(color)
            .with_context(|| format!("{role}: \"{color}\" is no colour: \"#4A82C4\", red, bright-blue, gray or default"))?;
    }
    Ok((theme, colors))
}

/// `text` (theme.yaml) with another theme named in it. The rest stays as it was typed.
fn with_theme(text: &str, name: &str) -> String {
    let line = format!("theme: {name}");
    let mut found = false;
    let mut out: Vec<&str> =
        text.lines().map(|l| if l.starts_with("theme:") && !std::mem::replace(&mut found, true) { line.as_str() } else { l }).collect();
    if !found {
        out.insert(0, &line);
    }
    out.join("\n") + "\n"
}

/// Keep `name` as the theme from now on.
pub fn choose(name: &str) -> Result<&'static Theme> {
    let theme = find(name)?;
    let f = file();
    let text = std::fs::read_to_string(&f).unwrap_or_default();
    std::fs::create_dir_all(crate::util::graphene_home())?;
    std::fs::write(&f, with_theme(&text, theme.name)).with_context(|| format!("writing {}", f.display()))?;
    Ok(theme)
}

struct Setup {
    theme: &'static str,
    look: Look,
    out: bool,
    err: bool,
    /// Is the standard output a terminal, which has an edge to break lines at?
    edge: bool,
    /// The same for the standard error, whose last row can also be written over.
    moves: bool,
}

static SETUP: OnceLock<Setup> = OnceLock::new();

/// Find out what the terminal can show and which theme it gets. Returns what is wrong with the user's choice, if anything.
pub fn init() -> Option<String> {
    let var = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let (theme, colors, wrong) = match chosen(&std::fs::read_to_string(file()).unwrap_or_default(), var("GRAPHENE_THEME").as_deref()) {
        Ok((t, c)) => (t, c, None),
        Err(e) => (&THEMES[0], THEMES[0].colors, Some(format!("the theme is not used ({}): {e:#}", file().display()))),
    };
    let term = var("TERM").unwrap_or_default();
    let able = if cfg!(windows) { ansi_on_windows() } else { !term.is_empty() && term != "dumb" };
    let depth = if var("COLORTERM").is_some_and(|c| c.contains("truecolor") || c.contains("24bit")) || cfg!(windows) {
        Depth::Full
    } else if term.contains("256") {
        Depth::C256
    } else {
        Depth::C16
    };
    // (https://no-color.org: no colours. Bold and dim are none.)
    let colors = if var("NO_COLOR").is_some() { [Own; 8] } else { colors };
    let (out, err) = (std::io::stdout().is_terminal() && able, std::io::stderr().is_terminal() && able);
    let forced = match var("GRAPHENE_COLOR").as_deref() {
        Some("always") => Some(true),
        Some("never") => Some(false),
        _ => None,
    };
    let _ = SETUP.set(Setup {
        theme: theme.name,
        look: Look { colors, depth },
        out: forced.unwrap_or(out),
        err: forced.unwrap_or(err),
        edge: out && forced != Some(false),
        moves: err && forced != Some(false),
    });
    wrong
}

/// Windows' older consoles show the codes as letters unless they are told what they are.
#[cfg(windows)]
fn ansi_on_windows() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
    }
    const ANSI: u32 = 4;
    // Output and errors: -11 and -12. One that is no console has no mode, and gets no codes either.
    [-11i32, -12].into_iter().all(|which| {
        let mut mode = 0;
        // SAFETY: `mode` outlives the call; a handle that is no console makes it fail and nothing else.
        unsafe {
            let h = GetStdHandle(which as u32);
            GetConsoleMode(h, &mut mode) == 0 || SetConsoleMode(h, mode | ANSI) != 0
        }
    })
}

#[cfg(not(windows))]
fn ansi_on_windows() -> bool {
    false
}

/// How many columns the terminal has.
pub fn width() -> usize {
    size().0
}

/// Its columns and rows.
pub fn size() -> (usize, usize) {
    window().filter(|(w, h)| *w > 0 && *h > 0).unwrap_or((80, 24))
}

#[cfg(unix)]
fn window() -> Option<(usize, usize)> {
    #[repr(C)]
    #[derive(Default)]
    struct Size {
        rows: u16,
        cols: u16,
        x: u16,
        y: u16,
    }
    unsafe extern "C" {
        fn ioctl(fd: i32, what: std::ffi::c_ulong, ...) -> i32;
    }
    const ASK: std::ffi::c_ulong = if cfg!(any(target_os = "linux", target_os = "android")) { 0x5413 } else { 0x4008_7468 };
    let mut s = Size::default();
    // SAFETY: the terminal's size is written to `s`, which has the layout of `struct winsize`; what is no terminal fails.
    [2, 1].into_iter().find(|fd| unsafe { ioctl(*fd, ASK, &mut s as *mut Size) } == 0).map(|_| (s.cols as usize, s.rows as usize))
}

#[cfg(windows)]
fn window() -> Option<(usize, usize)> {
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        size: [i16; 2],
        cursor: [i16; 2],
        attributes: u16,
        /// Left, top, right, bottom.
        window: [i16; 4],
        most: [i16; 2],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn GetConsoleScreenBufferInfo(handle: *mut std::ffi::c_void, info: *mut Info) -> i32;
    }
    let mut i = Info::default();
    // SAFETY: `i` has the layout of CONSOLE_SCREEN_BUFFER_INFO; what is no console fails.
    let ok = [-12i32, -11].into_iter().any(|w| unsafe { GetConsoleScreenBufferInfo(GetStdHandle(w as u32), &mut i) } != 0);
    let long = |a: i16, b: i16| (b - a + 1).max(0) as usize;
    ok.then(|| (long(i.window[0], i.window[2]), long(i.window[1], i.window[3])))
}

/// How wide the text of a page is at most: lines across a whole wide screen are hard to follow.
pub fn measure() -> usize {
    width().min(96)
}

// ---- Painting ----

/// Paints text for one place it goes to, or leaves it as it is.
#[derive(Debug, Clone, Copy)]
pub struct Paint(Option<Look>);

/// For what goes to the standard output.
pub fn out() -> Paint {
    Paint(SETUP.get().filter(|s| s.out).map(|s| s.look))
}

/// For what goes to the standard error: all that is said during a run.
pub fn err() -> Paint {
    Paint(SETUP.get().filter(|s| s.err).map(|s| s.look))
}

/// The theme in use.
pub fn current() -> &'static str {
    SETUP.get().map_or(THEMES[0].name, |s| s.theme)
}

/// The colour a severity has.
pub fn severity(word: &str) -> Role {
    match word {
        "critical" | "high" => Fail,
        "medium" => Warn,
        _ => Info,
    }
}

/// A run's status: its colour, its sign and its words.
pub fn status(s: &str) -> (Role, &'static str, String) {
    let (role, sign) = match s {
        "passed" => (Pass, "✓"),
        "passed_with_issues" => (Warn, "!"),
        "stopped" => (Muted, "–"),
        _ => (Fail, "✗"),
    };
    (role, sign, s.replace('_', " "))
}

pub fn seconds(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 60.0 { format!("{s:.1}s") } else { format!("{}m {:02}s", s as u64 / 60, s as u64 % 60) }
}

impl Paint {
    /// For what is kept, sent or read by a program.
    pub const PLAIN: Paint = Paint(None);

    /// For showing a theme that is not in use.
    pub fn of(self, t: &Theme) -> Paint {
        Paint(self.0.map(|l| Look { colors: t.colors, ..l }))
    }

    pub fn on(self) -> bool {
        self.0.is_some()
    }

    /// `text` as what it is. (Its control characters are left out: a name in the app must not move the cursor.)
    pub fn as_a(self, r: Role, text: &str) -> String {
        let Some(look) = self.0 else { return text.into() };
        let clean: String = text.chars().filter(|c| !c.is_control() || *c == '\n').collect();
        let codes = look.codes(r);
        if codes.is_empty() || clean.is_empty() { clean } else { format!("\x1b[{codes}m{clean}\x1b[0m") }
    }

    pub fn strong(self, text: &str) -> String {
        self.as_a(Strong, text)
    }

    pub fn muted(self, text: &str) -> String {
        self.as_a(Muted, text)
    }

    pub fn accent(self, text: &str) -> String {
        self.as_a(Accent, text)
    }

    /// A word on a ground of its colour.
    pub fn badge(self, r: Role, text: &str) -> String {
        match self.0 {
            Some(look) => format!("\x1b[1;7;{}m {text} \x1b[0m", look.codes(r)).replace(";m", "m"),
            None => text.into(),
        }
    }

    /// Text with `commands` in it, and with its "names" when `names` says so.
    fn words(self, text: &str, names: bool) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find(|c| c == '`' || names && c == '"') {
            let mark = if rest[i..].starts_with('`') { '`' } else { '"' };
            let Some(n) = rest[i + 1..].find(mark) else { break };
            let (before, inside, after) = (&rest[..i], &rest[i..i + n + 2], &rest[i + n + 2..]);
            out.push_str(before);
            out.push_str(
                &self.as_a(if mark == '`' { Accent } else { Strong }, if mark == '`' { inside.trim_matches('`') } else { inside }),
            );
            rest = after;
        }
        out + rest
    }

    /// One line graphene says, by the sign it begins with.
    pub fn line(self, l: &str) -> String {
        if !self.on() {
            return l.into();
        }
        let t = l.trim_start();
        let pad = &l[..l.len() - t.len()];
        let first = t.chars().next().unwrap_or(' ');
        let after = t[first.len_utf8().min(t.len())..].trim_start();
        let space = if after.is_empty() { "" } else { " " };
        let sign = |r: Role| format!("{pad}{}{space}{}", self.as_a(r, &first.to_string()), self.words(after, false));
        match first {
            '▶' | '■' => {
                let (name, more) = after.split_at(after.find("  ").unwrap_or(after.len()));
                format!("{pad}{} {}{}", self.accent(&first.to_string()), self.strong(name), self.muted(more))
            }
            '⚑' => {
                let word = after.split([' ', ',']).nth(1).unwrap_or("");
                let known = ["critical", "high", "medium", "low"].contains(&word);
                let role = if known { severity(word) } else { Warn };
                let (head, more) = after.split_at(after.find([',', ' ']).filter(|_| !known).or(after.find(',')).unwrap_or(0));
                format!("{pad}{}{}", self.as_a(role, &format!("⚑ {head}")), self.words(more, false))
            }
            '✓' => sign(Pass),
            '✗' => sign(Fail),
            '↻' | '≠' => sign(Warn),
            '!' | '?' if t[1..].starts_with(' ') => sign(Warn),
            '↺' | '🤖' => sign(Info),
            '-' if t[1..].starts_with(' ') => sign(Muted),
            '–' | '·' | '○' | '(' | '…' => format!("{pad}{}", self.muted(t)),
            '0'..='9' if t.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(". ") => {
                let (n, step) = t.split_at(t.find(". ").unwrap_or(0) + 1);
                format!("{pad}{}{}", self.muted(n), self.words(step, true))
            }
            _ => {
                for (word, role) in [("error:", Fail), ("note:", Info), ("graphene:", Info)] {
                    if let Some(rest) = t.strip_prefix(word) {
                        return format!("{pad}{}{}", self.as_a(role, word), self.words(rest, false));
                    }
                }
                format!("{pad}{}", self.words(t, false))
            }
        }
    }

    /// Several lines, each as [`Self::line`] paints it.
    pub fn text(self, t: &str) -> String {
        if !self.on() {
            return t.into();
        }
        t.split('\n').map(|l| self.line(l)).collect::<Vec<_>>().join("\n")
    }

    /// A question to the person: the letters to answer with stand out.
    pub fn prompt(self, t: &str) -> String {
        if !self.on() {
            return t.into();
        }
        let mut out = String::new();
        for (i, part) in t.split('[').enumerate() {
            match part.split_once(']') {
                Some((key, rest)) if i > 0 => {
                    let _ = write!(out, "{}{rest}", self.accent(&format!("[{key}]")));
                }
                _ => out.push_str(part),
            }
        }
        match out.strip_suffix("> ") {
            Some(before) => format!("{before}{} ", self.accent("›")),
            None => out,
        }
    }

    /// A result written in Markdown, as a page: headings, lists, commands and bold without their signs.
    pub fn markdown(self, t: &str) -> String {
        if !self.on() {
            return t.into();
        }
        let mut code = false;
        let mut out = vec![];
        for l in t.lines() {
            let s = l.trim_start();
            let pad = &l[..l.len() - s.len()];
            if s.starts_with("```") {
                code = !code;
                continue;
            }
            if code {
                out.push(format!("  {} {l}", self.muted("│")));
                continue;
            }
            let level = s.chars().take_while(|c| *c == '#').count();
            if pad.is_empty() && (1..=6).contains(&level) && s[level..].starts_with(' ') {
                let title = s[level..].trim().replace("**", "").replace('`', "");
                out.push(if level == 1 { self.as_a(Brand, &title) } else { self.strong(&title) });
                if level == 1 {
                    out.push(self.rule());
                }
                continue;
            }
            match s.strip_prefix("- ").or(s.strip_prefix("* ")) {
                Some(rest) => out.push(format!("{pad}  {} {}", self.muted("•"), self.bold_words(rest))),
                None if s.starts_with(['⚑', '✓', '✗', '○', '–', '·', '?']) => {
                    // (What is missing is the point of such a list.)
                    let l = self.line(l);
                    let l = ["NO TEST", "NOT CONFIRMED"].iter().fold(l, |l, w| l.replace(w, &self.as_a(Warn, w)));
                    out.push(l.replace("FAILED", &self.as_a(Fail, "FAILED")));
                }
                None => out.push(format!("{pad}{}", self.bold_words(s))),
            }
        }
        out.join("\n")
    }

    /// `**bold**` and `commands`.
    fn bold_words(self, t: &str) -> String {
        let parts: Vec<&str> = t.split("**").collect();
        if parts.len() % 2 == 0 {
            return self.words(t, false);
        }
        parts.iter().enumerate().map(|(i, p)| if i % 2 == 1 { self.strong(p) } else { self.words(p, false) }).collect()
    }

    pub fn rule(self) -> String {
        self.muted(&"─".repeat(measure().saturating_sub(1)))
    }

    /// graphene's name, and what this is about beside it.
    pub fn header(self, about: &[&str]) -> String {
        let about = about.iter().filter(|a| !a.is_empty()).copied().collect::<Vec<_>>().join(" · ");
        format!("{} {}  {}", self.as_a(Brand, "⬢"), self.as_a(Brand, "graphene"), self.muted(&about))
    }

    /// A step that is done: how it went, its number, what it was, and how long it took at the end of the row.
    pub fn step(self, sign: char, number: &str, what: &str, took: Duration) -> String {
        let role = match sign {
            '✓' => Pass,
            '✗' => Fail,
            _ => Muted,
        };
        let time = seconds(took);
        let number = if number.is_empty() { String::new() } else { format!("{number:>3}  ") };
        let used = 4 + number.len() + columns_of(what) + time.len();
        let gap = " ".repeat(measure().saturating_sub(used + 1).max(2));
        format!("  {} {}{}{gap}{}", self.as_a(role, &sign.to_string()), self.muted(&number), self.words(what, true), self.muted(&time))
    }
}

/// How many columns a character takes: two for the scripts of East Asia and for emoji, none for what joins the one before.
fn columns_of_char(c: char) -> usize {
    match c as u32 {
        0..=0x1F | 0x7F..=0x9F | 0x300..=0x36F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE6F => 2,
        0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F680..=0x1F6FF | 0x1F900..=0x1FAFF | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

pub fn columns_of(s: &str) -> usize {
    s.chars().map(columns_of_char).sum()
}

/// A painted line in rows of at most `max` columns, broken between words, the later rows under where its text begins. A
/// word that is longer than a row (a path) is left whole, so that it can be copied.
fn wrapped(l: &str, max: usize) -> String {
    let mut code = false;
    let mut plain: Vec<char> = vec![];
    for c in l.chars() {
        if !code && c != '\x1b' {
            plain.push(c);
        }
        code = c == '\x1b' || code && c != 'm';
    }
    if plain.iter().map(|c| columns_of_char(*c)).sum::<usize>() <= max {
        return l.into();
    }
    // (Its text begins after the last wide gap near its start, and after its sign.)
    let near = plain.len().min(40);
    let mut at = (1..near).rev().find(|&i| plain[i] != ' ' && plain[i - 1] == ' ' && (i < 2 || plain[i - 2] == ' ')).unwrap_or(0);
    if plain.get(at + 1) == Some(&' ') && !plain[at].is_alphanumeric() {
        at += 2;
    }
    let hang = " ".repeat(if at * 2 > max { 0 } else { at });
    let (mut out, mut word, mut style) = (String::new(), String::new(), String::new());
    // Columns used in this row, and by the word since the last space.
    let (mut used, mut wide, mut code) = (0, 0, None::<String>);
    let mut end = |out: &mut String, word: &mut String, wide: &mut usize, style: &str| {
        if used + *wide > max && used > hang.len() && *wide > 0 && word != " " {
            out.truncate(out.trim_end_matches(' ').len());
            // (The colour does not run over the edge.)
            let _ = write!(out, "{}\n{hang}{style}", if style.is_empty() { "" } else { "\x1b[0m" });
            used = hang.len();
        }
        out.push_str(word);
        used += *wide;
        word.clear();
        *wide = 0;
    };
    let mut before = String::new();
    for c in l.chars() {
        match (&mut code, c) {
            (Some(k), _) => {
                k.push(c);
                if c == 'm' {
                    style = if k == "\x1b[0m" { String::new() } else { k.clone() };
                    word.push_str(k);
                    code = None;
                }
            }
            (None, '\x1b') => code = Some(c.into()),
            (None, ' ') => {
                end(&mut out, &mut word, &mut wide, &before);
                before.clone_from(&style);
                word.push(' ');
                wide = 1;
                end(&mut out, &mut word, &mut wide, &before);
            }
            _ => {
                word.push(c);
                wide += columns_of_char(c);
            }
        }
    }
    end(&mut out, &mut word, &mut wide, &before);
    out
}

/// `s` in at most `max` columns.
pub fn fit(s: &str, max: usize) -> String {
    if columns_of(s) <= max {
        return s.into();
    }
    let mut used = 1;
    let kept: String =
        s.chars().take_while(|c| (used + columns_of_char(*c) <= max).then(|| used += columns_of_char(*c)).is_some()).collect();
    kept.trim_end().to_string() + "…"
}

// ---- The row that moves ----

/// What graphene is doing now, in the last row of the terminal. It is wiped before anything else is written, and never
/// left behind.
struct Live {
    number: String,
    what: String,
    /// What a step is waiting for.
    note: String,
    since: Instant,
    drawn: bool,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn live() -> MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

const WIPE: &str = "\r\x1b[2K";
/// What is done before anyone could read it is not shown.
const SOON: Duration = Duration::from_millis(120);

impl Live {
    fn row(&self, p: Paint, wide: usize) -> String {
        const TURN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let took = self.since.elapsed();
        let time = seconds(took);
        let turn = TURN[(took.as_millis() / 100) as usize % TURN.len()].to_string();
        let number = if self.number.is_empty() { String::new() } else { format!("{:>3}  ", self.number) };
        // (One column is left free: a full row makes some terminals begin the next.)
        let room = wide.saturating_sub(4 + number.len() + 2 + time.len() + 1);
        let what = fit(&self.what, room);
        let note = fit(&self.note, room.saturating_sub(columns_of(&what) + 2));
        let note = if columns_of(&note) < 8 { String::new() } else { format!("  {}", p.muted(&note)) };
        format!("  {} {}{}{note}  {}", p.accent(&turn), p.muted(&number), p.words(&what, true), p.muted(&time))
    }

    fn draw(&mut self) {
        if self.since.elapsed() >= SOON {
            let _ = write!(std::io::stderr(), "{WIPE}{}", self.row(err(), width()));
            self.drawn = true;
        }
    }

    fn wipe(&mut self) {
        if std::mem::take(&mut self.drawn) {
            let _ = write!(std::io::stderr(), "{WIPE}");
        }
    }
}

/// Show what is being done now, until [`still`] or the next one.
pub fn doing(number: &str, what: &str) {
    if !SETUP.get().is_some_and(|s| s.moves) {
        return;
    }
    static TICK: std::sync::Once = std::sync::Once::new();
    TICK.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                if let Some(l) = live().as_mut() {
                    l.draw();
                }
            }
        });
    });
    let mut l = live();
    if let Some(was) = l.as_mut() {
        was.wipe();
    }
    *l = Some(Live { number: number.into(), what: what.into(), note: String::new(), since: Instant::now(), drawn: false });
}

/// What the thing being done is waiting for.
pub fn doing_note(note: &str) {
    if let Some(l) = live().as_mut() {
        l.note = note.trim().trim_matches(['(', ')']).lines().next().unwrap_or("").into();
    }
}

pub fn still() {
    if let Some(mut l) = live().take() {
        l.wipe();
    }
}

/// [`doing`], for as long as this is kept.
pub struct Busy(());

pub fn busy(what: &str) -> Busy {
    doing("", what);
    Busy(())
}

impl Drop for Busy {
    fn drop(&mut self) {
        still();
    }
}

/// `eprintln!`. What it says is for people, so it is painted here, line by line, unless whoever says it has done so.
pub fn say(a: std::fmt::Arguments) {
    let mut t = a.to_string();
    if !t.contains('\x1b') {
        t = err().text(&t);
    }
    if SETUP.get().is_some_and(|s| s.moves) {
        t = t.split('\n').map(|l| wrapped(l, width())).collect::<Vec<_>>().join("\n");
    }
    t.push('\n');
    let mut l = live();
    if let Some(l) = l.as_mut() {
        l.wipe();
    }
    let _ = std::io::stderr().write_all(t.as_bytes());
    if let Some(l) = l.as_mut() {
        l.draw();
    }
}

/// `print!`: as it is, as a program may read it. (What has been painted is for people, and is broken into rows for them.)
pub fn print(a: std::fmt::Arguments) {
    let text = SETUP.get().is_some_and(|s| s.edge).then(|| a.to_string());
    let rows = text.filter(|t| t.contains('\x1b')).map(|t| t.split('\n').map(|l| wrapped(l, width())).collect::<Vec<_>>().join("\n"));
    let mut l = live();
    if let Some(l) = l.as_mut() {
        l.wipe();
    }
    let _ = match rows {
        Some(t) => std::io::stdout().write_all(t.as_bytes()),
        None => std::io::stdout().write_fmt(a),
    };
}

/// An empty line between two tests, where there is room for it.
pub fn gap() {
    if err().on() {
        say(format_args!(""));
    }
}

// ---- The logo ----

/// graphene's mark, `rows` high, from the shapes the reports draw it with. Each character is 2×2 dots.
pub fn mark(p: Paint, rows: usize) -> Vec<String> {
    use crate::report::brand::{Part, part_at};
    const DOTS: [char; 16] = [' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█'];
    // (A character is twice as high as it is wide, and the mark 173×200.)
    let cols = (rows as f32 * 2.0 * 173.2 / 200.0).round() as usize;
    let part = |x: usize, y: usize| part_at((x as f32 + 0.5) / (cols * 2) as f32, (y as f32 + 0.5) / (rows * 2) as f32);
    (0..rows)
        .map(|r| {
            (0..cols)
                .map(|c| {
                    let at = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| part(c * 2 + dx, r * 2 + dy));
                    let dots = at.iter().enumerate().filter(|(_, t)| t.is_some()).map(|(i, _)| 1 << i).sum::<usize>();
                    let check = at.iter().filter(|t| **t == Some(Part::Check)).count();
                    let role = if check * 2 > at.iter().flatten().count() { Pass } else { Brand };
                    if dots == 0 { " ".into() } else { p.as_a(role, &DOTS[dots].to_string()) }
                })
                .collect()
        })
        .collect()
}

/// The styles of `--help` and of clap's own errors.
pub fn clap_styles(p: Paint) -> clap::builder::Styles {
    use clap::builder::styling::{Ansi256Color, AnsiColor, Color as C, RgbColor, Style, Styles};
    let Some(look) = p.0 else { return Styles::plain() };
    const NAMED: [AnsiColor; 16] = [
        AnsiColor::Black,
        AnsiColor::Red,
        AnsiColor::Green,
        AnsiColor::Yellow,
        AnsiColor::Blue,
        AnsiColor::Magenta,
        AnsiColor::Cyan,
        AnsiColor::White,
        AnsiColor::BrightBlack,
        AnsiColor::BrightRed,
        AnsiColor::BrightGreen,
        AnsiColor::BrightYellow,
        AnsiColor::BrightBlue,
        AnsiColor::BrightMagenta,
        AnsiColor::BrightCyan,
        AnsiColor::BrightWhite,
    ];
    let style = |r: Role| {
        let color = match look.color(r) {
            Own => None,
            Ansi(n) => Some(C::Ansi(NAMED[n as usize & 15])),
            Color::Rgb(r, g, b) if look.depth == Depth::Full => Some(C::Rgb(RgbColor(r, g, b))),
            Color::Rgb(r, g, b) => Some(C::Ansi256(Ansi256Color(nearest_256(r, g, b)))),
        };
        let s = Style::new().fg_color(color);
        if matches!(r, Brand | Strong) { s.bold() } else { s }
    };
    Styles::styled()
        .header(style(Strong))
        .usage(style(Strong))
        .literal(style(Accent))
        .placeholder(style(Muted))
        .error(style(Fail).bold())
        .valid(style(Pass))
        .invalid(style(Warn))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Paint = Paint(Some(Look { colors: THEMES[1].colors, depth: Depth::Full }));

    /// The text without its codes: what a person reads.
    fn read(s: &str) -> String {
        regex_lite::Regex::new("\x1b\\[[0-9;]*m").unwrap().replace_all(s, "").into_owned()
    }

    #[test]
    fn every_theme_can_be_read_on_its_background() {
        let light = |c: (u8, u8, u8)| {
            let f = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2)
        };
        let contrast = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
        let (dark, white) = (light((0x1E, 0x1E, 0x1E)), light((255, 255, 255)));
        for t in &THEMES {
            // (No colour has 4.5 to both a dark and a white background; 3.5 is more than WCAG asks of signs and bold words.)
            let (backs, least) = match t.back {
                Back::Any => (vec![dark, white], 3.5),
                Back::Dark => (vec![dark], 4.5),
                Back::Light => (vec![white], 4.5),
            };
            for (c, (role, _)) in t.colors.iter().zip(ROLES) {
                let Color::Rgb(r, g, b) = *c else { continue };
                for back in &backs {
                    let has = contrast(light((r, g, b)), *back);
                    assert!(has >= least, "{} {role}: {has:.2}", t.name);
                }
            }
        }
    }

    #[test]
    fn painting_changes_no_word() {
        for l in [
            "  12. Tap \"Shop\"",
            "       ✗ \"Total\" not found within 8 s",
            "       ⚑ GF-002 high, app: Wrong total",
            "       ⚑ GF-003 (step 4) No answer",
            "▶ Cart: add an item  [Cart]",
            "       (hiding the keyboard, which covers the element)",
            "note: 2 devices are busy",
            "3 tests passed without a rule",
            "it costs \"5",
            "日本語の行",
            "✓",
            "",
        ] {
            assert_eq!(Paint::PLAIN.line(l), l);
            assert_eq!(read(&FULL.line(l)), l);
        }
        assert_eq!(read(&FULL.line("error: run `graphene init`")), "error: run graphene init");
        assert_eq!(read(&FULL.prompt("Run it now? [Y]es, [n]o: ")), "Run it now? [Y]es, [n]o: ");
        assert_eq!(read(&FULL.prompt("\n> ")), "\n› ");
    }

    #[test]
    fn a_finding_has_the_colour_of_its_severity() {
        let of = |r: Role| format!("\x1b[{}m", FULL.0.unwrap().codes(r));
        assert!(FULL.line("  ⚑ GF-001 high, app: X").contains(&of(Fail)));
        assert!(FULL.line("  ⚑ GF-001 medium, app: X").contains(&of(Warn)));
        assert!(FULL.line("  ⚑ GF-001 low, server: X").contains(&of(Info)));
        assert_eq!(read(&FULL.badge(Pass, "PASSED")), " PASSED ");
    }

    #[test]
    fn a_name_in_the_app_cannot_move_the_cursor() {
        let s = FULL.step('✓', "3", "Tap \"\x1b[2Jx\"", Duration::from_millis(400));
        assert!(!s.contains("\x1b[2J"), "{s:?}");
    }

    #[test]
    fn markdown_is_shown_without_its_signs() {
        let page = "# Run\n\nSee **two** tests with `graphene list`.\n- one\n```\nlet a = \"**\";\n```\n";
        assert_eq!(Paint::PLAIN.markdown(page), page);
        let shown = read(&FULL.markdown(page));
        assert!(shown.starts_with("Run\n─") && shown.contains("See two tests with graphene list.\n  • one\n"), "{shown}");
        assert!(shown.contains("│ let a = \"**\";"), "{shown}");
    }

    #[test]
    fn a_users_colours_go_on_top_of_a_theme() {
        let (t, c) = chosen("theme: midnight\ncolors:\n  accent: \"#f0a\"\n  pass: bright-blue\n", None).unwrap();
        assert_eq!((t.name, c[Accent as usize], c[Pass as usize]), ("midnight", hex(0xFF00AA), Ansi(12)));
        assert_eq!(c[Fail as usize], THEMES[1].colors[Fail as usize]);
        assert_eq!(chosen("theme: midnight", Some("paper")).unwrap().0.name, "paper");
        assert_eq!(chosen("", None).unwrap().0.name, "graphene");
        for (text, says) in [("theme: neon", "neon"), ("colors: { acent: red }", "acent"), ("colors: { pass: greenish }", "greenish")] {
            let e = format!("{:#}", chosen(text, None).unwrap_err());
            assert!(e.contains(says), "{e}");
        }
    }

    #[test]
    fn choosing_a_theme_keeps_the_rest_of_the_file() {
        let own = "# mine\ntheme: paper\ncolors:\n  pass: blue\n";
        assert_eq!(with_theme(own, "mono"), "# mine\ntheme: mono\ncolors:\n  pass: blue\n");
        assert_eq!(with_theme("", "mono"), "theme: mono\n");
        assert_eq!(with_theme("colors:\n  pass: blue\n", "mono"), "theme: mono\ncolors:\n  pass: blue\n");
    }

    #[test]
    fn colours_fit_the_terminal() {
        assert_eq!(nearest_256(255, 0, 0), 196);
        assert_eq!(nearest_256(0x7C, 0x7C, 0x85), 244);
        let few = Look { colors: THEMES[1].colors, depth: Depth::C16 };
        assert_eq!(few.codes(Fail), "31");
        assert_eq!(few.codes(Muted), "90");
    }

    #[test]
    fn a_long_line_goes_on_under_its_text() {
        let l = "       ✗ \"Total\" not found within 8 s. Visible: \"Cart (0)\", \"Search\", \"Add to cart\", \"Corner Shop\"";
        let shown = wrapped(&FULL.line(l), 40);
        let rows: Vec<String> = read(&shown).lines().map(str::to_string).collect();
        assert!(rows.len() > 2 && rows.iter().all(|r| columns_of(r) <= 40), "{rows:?}");
        assert!(rows[1..].iter().all(|r| r.starts_with("         ") && !r.starts_with("          ")), "{rows:?}");
        assert_eq!(rows.iter().map(|r| r.trim()).collect::<Vec<_>>().join(" "), l.trim());
        // A colour ends with its row and goes on in the next.
        let note = wrapped(&FULL.line("       (the keyboard is hidden, as it covers the element to tap)"), 40);
        assert!(note.lines().count() == 2 && note.lines().all(|r| r.contains("\x1b[38") && r.ends_with("\x1b[0m")), "{note:?}");
        let finding = "  GF-001  high      unclear  Step failed: the thing that was looked for is not there";
        assert!(wrapped(finding, 60).lines().nth(1).unwrap().starts_with(&(" ".repeat(29) + "l")), "{}", wrapped(finding, 60));
        let path = format!("Run folder: /{}", "a".repeat(80));
        assert!(wrapped(&path, 40).ends_with(&"a".repeat(80)));
        assert_eq!(wrapped("short", 40), "short");
    }

    #[test]
    fn the_moving_row_never_takes_a_second_one() {
        let l = Live {
            number: "12".into(),
            what: "Tap \"注文を確定する\" in the long list of things to do".into(),
            note: "waiting for the crash report".into(),
            since: Instant::now(),
            drawn: false,
        };
        for wide in [20, 40, 60, 100] {
            assert!(columns_of(&read(&l.row(FULL, wide))) < wide, "{wide}: {}", read(&l.row(FULL, wide)));
        }
    }
}
