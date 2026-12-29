//! `graphene run` alone in a terminal: the saved tests with how each last went, to choose from with the arrow keys.
//!
//! Tests may pay or send, so what Enter would run is always written out in the last row, and pasted text never presses it.

use anyhow::Result;
use std::collections::BTreeSet;
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;

use crate::again::{How, Last};
use crate::config::Config;
use crate::flow::{self, Saved};
use crate::term::{self, Paint, Role};
use crate::util;

struct Item {
    test: Saved,
    last: Option<Last>,
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    All,
    /// Those that did not pass when they last ran.
    Failed,
    /// A feature, and all of its tests that are listed.
    Feature(String),
    Test(usize),
}

#[derive(Debug, PartialEq)]
enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    End,
    Mark,
    Enter,
    Back,
    Clear,
    Leave,
    /// Ctrl-C: at once, whatever is typed.
    Quit,
    Text(String),
}

/// What was chosen.
#[derive(Debug, PartialEq)]
pub enum Choice {
    Tests(Vec<PathBuf>),
    Failed,
    Nothing,
}

struct Menu {
    items: Vec<Item>,
    typed: String,
    marked: BTreeSet<usize>,
    at: usize,
    top: usize,
}

impl Menu {
    fn new(mut items: Vec<Item>) -> Menu {
        // (By feature, those of none last; within one as the files are.)
        items.sort_by_key(|i| (i.test.feature.is_empty(), i.test.feature.to_lowercase()));
        let mut m = Menu { items, typed: String::new(), marked: BTreeSet::new(), at: 0, top: 0 };
        m.start_at_a_test();
        m
    }

    fn fits(&self, i: usize) -> bool {
        let t = &self.items[i].test;
        let has = format!("{} {} {} {} {}", t.stem, t.name, t.feature, t.id, t.tags.join(" ")).to_lowercase();
        self.typed.to_lowercase().split_whitespace().all(|w| has.contains(w))
    }

    fn rows(&self) -> Vec<Row> {
        let listed: Vec<usize> = (0..self.items.len()).filter(|&i| self.fits(i)).collect();
        let mut out = vec![];
        if self.typed.trim().is_empty() {
            out.push(Row::All);
            if self.items.iter().any(failed) {
                out.push(Row::Failed);
            }
        }
        let grouped = self.items.iter().any(|i| !i.test.feature.is_empty());
        let mut feature = None;
        for i in listed {
            let f = &self.items[i].test.feature;
            if grouped && feature != Some(f) {
                out.push(Row::Feature(f.clone()));
                feature = Some(f);
            }
            out.push(Row::Test(i));
        }
        out
    }

    /// The tests a row stands for.
    fn of(&self, r: &Row) -> Vec<usize> {
        let all = 0..self.items.len();
        match r {
            Row::All => all.collect(),
            Row::Failed => all.filter(|&i| failed(&self.items[i])).collect(),
            Row::Feature(f) => all.filter(|&i| self.items[i].test.feature == *f && self.fits(i)).collect(),
            Row::Test(i) => vec![*i],
        }
    }

    /// (Never on "All tests": an Enter too many must not run everything.)
    fn start_at_a_test(&mut self) {
        self.at = self.rows().iter().position(|r| matches!(r, Row::Test(_))).unwrap_or(0);
        self.top = 0;
    }

    /// What Enter runs: what is marked, else the row it is on.
    fn chosen(&self) -> Vec<usize> {
        if !self.marked.is_empty() {
            return self.marked.iter().copied().collect();
        }
        self.rows().get(self.at).map(|r| self.of(r)).unwrap_or_default()
    }

    fn press(&mut self, k: Key, page: usize) -> Option<Choice> {
        let rows = self.rows();
        let end = rows.len().saturating_sub(1);
        match k {
            Key::Up => self.at = if self.at == 0 { end } else { self.at - 1 },
            Key::Down => self.at = if self.at >= end { 0 } else { self.at + 1 },
            Key::PageUp => self.at = self.at.saturating_sub(page),
            Key::PageDown => self.at = (self.at + page).min(end),
            Key::First => self.at = 0,
            Key::End => self.at = end,
            Key::Mark => {
                let of = rows.get(self.at).map(|r| self.of(r)).unwrap_or_default();
                // (A row of several is unmarked only when all of it is marked.)
                let on = of.iter().all(|i| self.marked.contains(i));
                for i in of {
                    if on {
                        self.marked.remove(&i)
                    } else {
                        self.marked.insert(i)
                    };
                }
                self.at = (self.at + 1).min(end);
            }
            Key::Enter => {
                let chosen = self.chosen();
                if self.marked.is_empty() && rows.get(self.at) == Some(&Row::Failed) {
                    return Some(Choice::Failed);
                }
                if !chosen.is_empty() {
                    return Some(Choice::Tests(chosen.into_iter().map(|i| self.items[i].test.path.clone()).collect()));
                }
            }
            Key::Text(t) if t == " " && self.typed.is_empty() => return self.press(Key::Mark, page),
            Key::Text(t) => {
                self.typed += &t;
                self.start_at_a_test();
            }
            Key::Back => {
                if self.typed.pop().is_some() {
                    self.start_at_a_test();
                }
            }
            Key::Clear => {
                self.typed.clear();
                self.start_at_a_test();
            }
            Key::Leave if !self.typed.is_empty() => return self.press(Key::Clear, page),
            Key::Leave | Key::Quit => return Some(Choice::Nothing),
        }
        None
    }

    fn lines(&mut self, p: Paint, wide: usize, high: usize) -> Vec<String> {
        // (One column is left free: a full row makes some terminals begin the next.)
        let wide = wide.saturating_sub(1);
        let rows = self.rows();
        let room = room(high);
        self.at = self.at.min(rows.len().saturating_sub(1));
        if self.at < self.top {
            self.top = self.at;
        }
        if self.at >= self.top + room {
            self.top = self.at + 1 - room;
        }
        self.top = self.top.min(rows.len().saturating_sub(room));

        let mut head = Line::new(wide);
        head.put(p, Some(Role::Brand), "Choose tests to run");
        let marked = if self.marked.is_empty() { String::new() } else { format!(" · {} marked", self.marked.len()) };
        head.put(p, Some(Role::Muted), &format!("   {}{marked}", many(self.items.len())));
        let mut search = Line::new(wide);
        search.put(p, Some(Role::Accent), "› ");
        if self.typed.is_empty() {
            search.put(p, Some(Role::Muted), "type to search");
        } else {
            search.put(p, Some(Role::Strong), &self.typed);
            search.put(p, Some(Role::Accent), "▏");
        }
        let mut out = vec![head.out, search.out, String::new()];
        let stems = self.items.iter().map(|i| term::columns_of(&i.test.stem)).max().unwrap_or(0).min(34);
        for (n, r) in rows.iter().enumerate().skip(self.top).take(room) {
            out.push(self.line(r, n == self.at, stems, p, wide));
        }
        if rows.iter().all(|r| !matches!(r, Row::Test(_))) {
            out.push(p.muted(&term::fit("  No test has these words. Esc clears them.", wide)));
        }
        while out.len() < 3 + room.min(rows.len().max(1)) {
            out.push(String::new());
        }
        let below = rows.len().saturating_sub(self.top + room);
        let more = match (self.top, below) {
            (0, 0) => String::new(),
            (up, 0) => format!("  ↑ {up} more"),
            (0, down) => format!("  ↓ {down} more"),
            (up, down) => format!("  ↑ {up} more · ↓ {down} more"),
        };
        out.push(p.muted(&term::fit(&more, wide)));
        let mut enter = Line::new(wide);
        let chosen = self.chosen();
        let what = match chosen[..] {
            [] => "nothing to run".into(),
            [i] => format!("run {}", self.items[i].test.stem),
            _ => format!("run {}", many(chosen.len())),
        };
        enter.put(p, Some(Role::Accent), "enter ");
        enter.put(p, Some(Role::Strong), &what);
        enter.put(p, Some(Role::Muted), "   tab mark · ↑↓ move · esc leave");
        out.push(enter.out);
        out
    }

    fn line(&self, r: &Row, here: bool, stems: usize, p: Paint, wide: usize) -> String {
        let of = self.of(r);
        let marked = of.iter().filter(|i| self.marked.contains(i)).count();
        let mark = if marked == 0 {
            "○"
        } else if marked == of.len() {
            "●"
        } else {
            "◐"
        };
        let mut l = Line::new(wide);
        l.put(p, Some(Role::Accent), if here { "❯ " } else { "  " });
        l.put(p, Some(if marked > 0 { Role::Accent } else { Role::Muted }), &format!("{mark} "));
        let count = format!("  {}", of.len());
        match r {
            Row::All => {
                l.put(p, Some(Role::Strong), "All tests");
                l.put(p, Some(Role::Muted), &count);
            }
            Row::Failed => {
                l.put(p, Some(Role::Fail), "Did not pass when last run");
                l.put(p, Some(Role::Muted), &count);
            }
            Row::Feature(f) => {
                l.put(p, Some(Role::Strong), if f.is_empty() { "No feature" } else { f });
                l.put(p, Some(Role::Muted), &count);
            }
            Row::Test(i) => {
                let Item { test, last } = &self.items[*i];
                let (role, sign, when) = match last {
                    None => (Role::Muted, "·", "never run".to_string()),
                    Some(l) => {
                        let (role, sign, how) = match l.how {
                            How::Passed => (Role::Pass, "✓", "passed"),
                            How::Failed => (Role::Fail, "✗", "failed"),
                            How::NotRun => (Role::Warn, "–", "not run"),
                            How::Broken => (Role::Fail, "✗", "broken"),
                        };
                        (role, sign, format!("{how} {}", ago(&l.at)).trim_end().to_string())
                    }
                };
                l.put(p, None, "  ");
                l.put(p, Some(role), sign);
                // (The time at the end of the row, the name in what is left. In a narrow window the name matters more.)
                let when = if l.left < 45 { String::new() } else { when };
                let time = term::columns_of(&when) + 2;
                let mut room = Line::new(l.left.saturating_sub(time));
                let stem = term::fit(&test.stem, stems);
                let pad = " ".repeat(stems - term::columns_of(&stem) + 2);
                room.put(p, if here { Some(Role::Strong) } else { None }, &format!(" {stem}{pad}"));
                // (The tags stay whole beside a long name: they tell a test that pays from one that stops before.)
                let tags = if test.tags.is_empty() { String::new() } else { format!("  ({})", test.tags.join(", ")) };
                let name = term::fit(&test.name, room.left.saturating_sub(term::columns_of(&tags)));
                room.put(p, if here { None } else { Some(Role::Muted) }, &name);
                room.put(p, Some(Role::Muted), &tags);
                l.out += &room.out;
                l.out += &" ".repeat(room.left + 2);
                l.out += &p.as_a(if role == Role::Fail { role } else { Role::Muted }, &when);
            }
        }
        l.out
    }
}

/// How many rows of tests there is room for, beside the head and the foot.
fn room(high: usize) -> usize {
    high.saturating_sub(5).max(1)
}

fn failed(i: &Item) -> bool {
    i.last.as_ref().is_some_and(|l| l.how != How::Passed)
}

fn many(n: usize) -> String {
    format!("{n} test{}", if n == 1 { "" } else { "s" })
}

/// A row that is filled from the left and never gets longer than the terminal is wide.
struct Line {
    out: String,
    left: usize,
}

impl Line {
    fn new(wide: usize) -> Line {
        Line { out: String::new(), left: wide }
    }

    fn put(&mut self, p: Paint, role: Option<Role>, text: &str) {
        if self.left == 0 {
            return;
        }
        // (A line break in a name would push the rest down.)
        let one: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let t = term::fit(&one, self.left);
        self.left -= term::columns_of(&t).min(self.left);
        self.out += &role.map_or(t.clone(), |r| p.as_a(r, &t));
    }
}

/// "5 min ago", "yesterday"… for a time as in `run.json`.
fn ago(at: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(at) else { return String::new() };
    let min = (chrono::Local::now().timestamp() - then.timestamp()).max(0) / 60;
    match min {
        0 => "just now".into(),
        1..60 => format!("{min} min ago"),
        60..1440 => format!("{} h ago", min / 60),
        1440..2880 => "yesterday".into(),
        _ => format!("{} days ago", min / 1440),
    }
}

/// The keys in what was read at once.
fn keys(read: &[u8]) -> Vec<Key> {
    let text = String::from_utf8_lossy(read);
    let mut out: Vec<Key> = vec![];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let key = match c {
            '\x1b' if matches!(chars.peek(), Some('[' | 'O')) => {
                chars.next();
                let mut code = String::new();
                for c in chars.by_ref() {
                    code.push(c);
                    if c.is_ascii_alphabetic() || c == '~' {
                        break;
                    }
                }
                match code.as_str() {
                    "A" => Key::Up,
                    "B" => Key::Down,
                    "5~" => Key::PageUp,
                    "6~" => Key::PageDown,
                    "H" | "1~" => Key::First,
                    "F" | "4~" => Key::End,
                    _ => continue,
                }
            }
            '\x1b' => Key::Leave,
            '\t' => Key::Mark,
            '\r' | '\n' => Key::Enter,
            '\x7f' | '\x08' => Key::Back,
            '\x03' | '\x04' => Key::Quit,
            '\x10' => Key::Up,
            '\x0e' => Key::Down,
            '\x15' => Key::Clear,
            c if c.is_control() => continue,
            c => match out.last_mut() {
                Some(Key::Text(t)) => {
                    t.push(c);
                    continue;
                }
                _ => Key::Text(c.into()),
            },
        };
        out.push(key);
    }
    // Pasted: its line breaks are part of the text, not a word to run something.
    if out.iter().any(|k| matches!(k, Key::Text(_))) {
        out.retain(|k| !matches!(k, Key::Enter | Key::Mark));
    }
    out
}

/// Whether there is a person at a terminal who can use the menu.
pub fn possible() -> bool {
    term::out().on() && std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Let the person choose. `None`: the terminal cannot be read key by key.
pub fn choose(cfg: &Config) -> Result<Option<Choice>> {
    let results = crate::again::results(cfg);
    let items = flow::saved(&cfg.resolve(&cfg.flows.dir))
        .into_iter()
        .map(|test| Item { last: results.get(&test.path.canonicalize().unwrap_or(test.path.clone())).cloned(), test })
        .collect();
    let mut menu = Menu::new(items);
    let Some(_raw) = Raw::enter() else { return Ok(None) };
    let (mut input, mut out) = (std::io::stdin().lock(), std::io::stdout().lock());
    let mut shown = String::new();
    loop {
        let (wide, high) = term::size();
        let page = menu.lines(term::out(), wide, high).iter().map(|l| format!("{l}\x1b[K")).collect::<Vec<_>>().join("\r\n");
        if page != shown {
            write!(out, "\x1b[H{page}\x1b[J")?;
            out.flush()?;
            shown = page;
        }
        // (A read ends after a moment also without a key, for a new size of the window and for a closed terminal.)
        let mut buf = [0; 256];
        let mut n = input.read(&mut buf)?;
        // An arrow key begins as Esc does: what follows it may take a moment.
        if buf[..n] == [0x1b] {
            n += input.read(&mut buf[1..])?;
        }
        if util::stopping() {
            return Ok(Some(Choice::Nothing));
        }
        if n == 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for k in keys(&buf[..n]) {
            if let Some(c) = menu.press(k, room(high)) {
                return Ok(Some(c));
            }
        }
    }
}

/// The terminal read key by key, on a page of its own. Put back as it was when this is dropped.
struct Raw(Mode);

impl Raw {
    fn enter() -> Option<Raw> {
        let was = key_by_key()?;
        let _ = write!(std::io::stdout(), "\x1b[?1049h\x1b[?25l");
        Some(Raw(was))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = write!(std::io::stdout(), "\x1b[?25h\x1b[?1049l");
        let _ = std::io::stdout().flush();
        put_back(&self.0);
    }
}

#[cfg(not(windows))]
type Mode = String;

#[cfg(not(windows))]
fn stty(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("stty").args(args).stdin(std::process::Stdio::inherit()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(not(windows))]
fn key_by_key() -> Option<Mode> {
    let was = stty(&["-g"])?;
    // (Without `isig`, Ctrl-C is a key: it leaves the menu, and the terminal is put back.)
    stty(&["-icanon", "-echo", "-isig", "min", "0", "time", "1"])?;
    Some(was)
}

#[cfg(not(windows))]
fn put_back(was: &Mode) {
    let _ = stty(&[was]);
}

#[cfg(windows)]
type Mode = u32;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
    fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
    fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
}

/// The console's input: -10.
#[cfg(windows)]
const INPUT: u32 = -10i32 as u32;

#[cfg(windows)]
fn key_by_key() -> Option<Mode> {
    // Ctrl-C as a signal, whole lines and echo; and arrow keys as the codes other terminals send.
    const LINES: u32 = 1 | 2 | 4;
    const CODES: u32 = 0x200;
    let mut was = 0;
    // SAFETY: `was` outlives the call; an input that is no console makes it fail and nothing else.
    let ok = unsafe {
        let h = GetStdHandle(INPUT);
        GetConsoleMode(h, &mut was) != 0 && SetConsoleMode(h, was & !LINES | CODES) != 0
    };
    ok.then_some(was)
}

#[cfg(windows)]
fn put_back(was: &Mode) {
    // SAFETY: the mode is the one the console had.
    unsafe { SetConsoleMode(GetStdHandle(INPUT), *was) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> Menu {
        let item = |stem: &str, name: &str, feature: &str, how: Option<How>| Item {
            test: Saved {
                path: format!("flows/{stem}.yaml").into(),
                stem: stem.into(),
                name: name.into(),
                feature: feature.into(),
                tags: if stem == "pay" { vec!["money".into()] } else { vec![] },
                ..Default::default()
            },
            last: how.map(|how| Last { how, variants: Default::default(), devices: Default::default(), at: "2020-01-01T10:00:00Z".into() }),
        };
        Menu::new(vec![
            item("search", "Search", "", None),
            item("pay", "Checkout: pay with a card", "Checkout", Some(How::Failed)),
            item("cart-add", "Cart: add", "Cart", Some(How::Passed)),
            item("cart-remove", "Cart: remove", "Cart", Some(How::Failed)),
        ])
    }

    fn tests(stems: &[&str]) -> Option<Choice> {
        Some(Choice::Tests(stems.iter().map(|s| format!("flows/{s}.yaml").into()).collect()))
    }

    /// The menu as it is read, without its colours.
    fn page(m: &mut Menu, wide: usize, high: usize) -> Vec<String> {
        m.lines(Paint::PLAIN, wide, high)
    }

    #[test]
    fn enter_runs_the_row_it_is_on_and_never_all_by_itself() {
        let mut m = menu();
        let page = page(&mut m, 100, 30).join("\n");
        for part in ["All tests  4", "Did not pass when last run  2", "Cart  2", "✗ pay", "(money)", "never run", "enter run cart-add"] {
            assert!(page.contains(part), "{part}: {page}");
        }
        assert_eq!(m.press(Key::Enter, 5), tests(&["cart-add"]));
        assert_eq!((m.press(Key::Up, 5), m.press(Key::Enter, 5)), (None, tests(&["cart-add", "cart-remove"])));
        assert_eq!((m.press(Key::Up, 5), m.press(Key::Enter, 5)), (None, Some(Choice::Failed)));
        assert_eq!((m.press(Key::First, 5), m.press(Key::Enter, 5)), (None, tests(&["cart-add", "cart-remove", "pay", "search"])));
        assert_eq!(m.press(Key::Leave, 5), Some(Choice::Nothing));
    }

    #[test]
    fn typing_narrows_the_list_and_marks_are_kept() {
        let mut m = menu();
        m.press(Key::Text("card pay".into()), 5);
        assert_eq!(m.rows(), [Row::Feature("Checkout".into()), Row::Test(2)]);
        m.press(Key::Mark, 5);
        m.press(Key::Clear, 5);
        m.press(Key::Text("remove".into()), 5);
        m.press(Key::Text(" ".into()), 5);
        assert_eq!(m.typed, "remove ", "a space in the search is no mark");
        m.press(Key::Mark, 5);
        assert!(page(&mut m, 100, 30).last().unwrap().starts_with("enter run 2 tests"));
        assert_eq!(m.press(Key::Enter, 5), tests(&["cart-remove", "pay"]));
        // Words no test has run nothing.
        let mut m = menu();
        m.press(Key::Text("wishlist".into()), 5);
        assert!(m.press(Key::Enter, 5).is_none() && page(&mut m, 100, 30).join("\n").contains("No test has these words"));
        // Esc first clears what was typed.
        assert_eq!((m.press(Key::Leave, 5), m.typed.as_str()), (None, ""));
    }

    #[test]
    fn a_feature_is_marked_as_a_whole() {
        let mut m = menu();
        m.press(Key::Mark, 5);
        m.press(Key::Up, 5);
        m.press(Key::Up, 5);
        assert!(page(&mut m, 100, 30).iter().any(|l| l.contains("❯ ◐ Cart")), "{:?}", page(&mut m, 100, 30));
        m.press(Key::Mark, 5);
        assert_eq!(m.marked.len(), 2);
        m.press(Key::Up, 5);
        m.press(Key::Mark, 5);
        assert!(m.marked.is_empty());
    }

    #[test]
    fn it_stays_inside_the_window() {
        for (wide, high) in [(20, 6), (40, 8), (100, 9), (200, 60)] {
            let mut m = menu();
            for _ in 0..12 {
                let page = page(&mut m, wide, high);
                assert!(page.len() <= high.max(6), "{wide}x{high}: {page:?}");
                assert!(page.iter().all(|l| term::columns_of(l) < wide), "{wide}x{high}: {page:?}");
                assert!(page.iter().any(|l| l.starts_with('❯')), "{wide}x{high}: {page:?}");
                m.press(Key::Down, 5);
            }
            m.press(Key::Text("wishlist".into()), 5);
            let page = page(&mut m, wide, high);
            assert!(page.iter().all(|l| term::columns_of(l) < wide), "{wide}x{high}: {page:?}");
        }
    }

    #[test]
    fn a_long_name_does_not_hide_the_tags() {
        let mut m = menu();
        m.items[2].test.name = "Checkout: pay with a card that was saved on another day by somebody else".into();
        let page = page(&mut m, 80, 30);
        let row = page.iter().find(|l| l.contains("✗ pay")).unwrap();
        assert!(row.contains("…  (money)") && row.ends_with("days ago"), "{row}");
        let ends: BTreeSet<usize> = page.iter().filter(|l| l.contains("days ago")).map(|l| term::columns_of(l)).collect();
        assert_eq!(ends, [79].into(), "the times end in one column: {page:?}");
    }

    #[test]
    fn keys_are_told_apart() {
        assert_eq!(keys(b"\x1b[A\x1b[B\x1bOA\r"), [Key::Up, Key::Down, Key::Up, Key::Enter]);
        assert_eq!(keys(b"\x1b"), [Key::Leave]);
        assert_eq!(keys("é1".as_bytes()), [Key::Text("é1".into())]);
        assert_eq!(keys(b"pay\n"), [Key::Text("pay".into())], "pasted text runs nothing");
        assert_eq!(keys(b"\x03"), [Key::Quit]);
        assert_eq!(keys(b"\x1b[200~"), []);
    }
}
