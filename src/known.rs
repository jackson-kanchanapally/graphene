//! What each step of a flow touched the last time the flow passed, and what the app's own code says about a text
//! that is gone.
//!
//! A selector only says what an element was called. When a button is renamed ("Add" → "Put in basket") nothing in the two
//! texts is alike, and when a screen is laid out anew a fixed position (`point`) holds another button. Both are told
//! from the screen as it was when the flow last passed: one button gone, one new in its place, the rest the same.
//! Where there is no such run, the git history of the app's code may show which text replaced which.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::{Config, WORKSPACE};
use crate::device::{Element, Rect};
use crate::ui::{self, Selector};

/// An element as it was when the flow passed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Target {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub class: String,
    pub bounds: Rect,
    /// For one without a label: where it is relative to one that has.
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "as_in_a_flow")]
    pub beside: Option<Selector>,
}

/// Only what the selector says, as a flow file has it.
fn as_in_a_flow<S: serde::Serializer>(sel: &Option<Selector>, to: S) -> Result<S::Ok, S::Error> {
    sel.as_ref().map(crate::record::selector_value).serialize(to)
}

/// One step: what it touched, and the labels of everything that could be touched then.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Touched {
    /// Nothing that can be touched was known to be at the position.
    pub target: Option<Target>,
    pub others: BTreeSet<String>,
}

/// The steps of one flow on one platform, by what they say ("tap \"Add\"") and how often they said it before.
#[derive(Debug, Default)]
pub struct Known {
    file: Option<PathBuf>,
    before: BTreeMap<String, Touched>,
    now: BTreeMap<String, Touched>,
    said: HashMap<String, usize>,
}

/// A label without its digits: amounts, counts and dates change from run to run.
fn shape(label: &str) -> String {
    let mut out = String::new();
    for c in ui::fold_ws(label).chars() {
        match c {
            c if c.is_ascii_digit() => {
                if !out.ends_with('#') {
                    out.push('#')
                }
            }
            '.' | ',' if out.ends_with('#') => {}
            c => out.push(c),
        }
    }
    out
}

fn touchable(els: &[Element], screen: (i32, i32)) -> Vec<&Element> {
    ui::interesting(els, screen).into_iter().filter(|e| (e.clickable || e.editable) && e.class != "Key").collect()
}

/// The element a touch at `at` lands on: the smallest one there that can be touched.
pub fn element_at(els: &[Element], at: (i32, i32), screen: (i32, i32)) -> Option<Element> {
    let holds = |b: &Rect| b.x1 <= at.0 && at.0 < b.x2 && b.y1 <= at.1 && at.1 < b.y2;
    touchable(els, screen).into_iter().filter(|e| holds(&e.bounds)).min_by_key(|e| e.bounds.area()).cloned()
}

impl Target {
    fn of(e: &Element, els: &[Element], screen: (i32, i32)) -> Target {
        let unlabelled = e.text.trim().is_empty() && e.desc.trim().is_empty();
        Target {
            label: if unlabelled { String::new() } else { e.label() },
            id: e.id.clone(),
            class: e.class.clone(),
            bounds: e.bounds,
            beside: if unlabelled { crate::record::beside(e, els, screen) } else { None },
        }
    }

    /// Is `e`, on the screen `els`, this element?
    fn is(&self, e: &Element, els: &[Element], screen: (i32, i32)) -> bool {
        if e.class != self.class {
            return false;
        }
        if !self.id.is_empty() && self.id == e.id {
            return true;
        }
        if let Some(sel) = &self.beside {
            return ui::find(els, sel, screen).is_some_and(|f| f.bounds == e.bounds);
        }
        let now = Target::of(e, els, screen);
        if self.label.is_empty() {
            // Nothing to tell it by but its place.
            return now.label.is_empty() && near(&self.bounds, &e.bounds, screen);
        }
        shape(&self.label) == shape(&now.label)
    }

    pub fn describe(&self) -> String {
        match (&self.beside, self.label.is_empty()) {
            (_, false) => format!("\"{}\"", crate::util::short(&self.label, 60)),
            (Some(b), _) => format!("the {}", b.describe()),
            _ => format!("an unlabelled {}", self.class),
        }
    }
}

fn near(a: &Rect, b: &Rect, screen: (i32, i32)) -> bool {
    let ((ax, ay), (bx, by)) = (a.center(), b.center());
    (ax - bx).abs() * 100 <= screen.0 * 12 && (ay - by).abs() * 100 <= screen.1 * 8
}

fn same_size(a: &Rect, b: &Rect) -> bool {
    let like = |a: i32, b: i32| a.min(b) * 100 >= a.max(b) * 65;
    like(a.w(), b.w()) && like(a.h(), b.h())
}

impl Touched {
    pub fn new(target: Option<&Element>, els: &[Element], screen: (i32, i32)) -> Touched {
        Touched {
            target: target.map(|e| Target::of(e, els, screen)),
            others: touchable(els, screen).iter().map(|e| shape(&e.label())).filter(|l| !l.is_empty()).collect(),
        }
    }

    /// The element itself, wherever it is on this screen; not where several could be it.
    pub fn find(&self, els: &[Element], screen: (i32, i32)) -> Option<Element> {
        let t = self.target.as_ref()?;
        match touchable(els, screen).into_iter().filter(|e| t.is(e, els, screen)).collect::<Vec<_>>().as_slice() {
            [one] => Some((*one).clone()),
            _ => None,
        }
    }

    pub fn is_target(&self, e: &Element, els: &[Element], screen: (i32, i32)) -> bool {
        self.target.as_ref().is_some_and(|t| t.is(e, els, screen))
    }

    /// Was `e` there too when the step touched another element? Then it is not that one under a new name.
    pub fn was_another(&self, e: &Element) -> bool {
        let l = shape(&e.label());
        self.others.contains(&l) && self.target.as_ref().is_none_or(|t| shape(&t.label) != l)
    }

    /// Can `e`, where the element was, be what is there this time: a row of a list with another name? Not when it was
    /// on the screen before too, beside the element, or is of another kind or size.
    pub fn may_be(&self, e: &Element) -> bool {
        self.target.as_ref().is_none_or(|t| e.class == t.class && same_size(&t.bounds, &e.bounds) && !t.label.is_empty())
            && !self.was_another(e)
    }

    /// The element under its new name: the old name is gone, most of the rest of the screen is as it was, and one
    /// new element of the same kind is there, in the same place or of the same size. With two, there is no telling.
    pub fn renamed(&self, els: &[Element], screen: (i32, i32)) -> Option<Element> {
        let t = self.target.as_ref().filter(|t| !t.label.is_empty())?;
        let old = shape(&t.label);
        let all = touchable(els, screen);
        let labels: BTreeSet<String> = all.iter().map(|e| shape(&e.label())).collect();
        let rest = self.others.iter().filter(|l| **l != old).count();
        let stayed = self.others.iter().filter(|l| **l != old && labels.contains(*l)).count();
        if labels.contains(&old) || stayed == 0 || stayed * 2 < rest {
            return None;
        }
        let new: Vec<&Element> = all
            .into_iter()
            .filter(|e| e.class == t.class && e.enabled && !(e.text.trim().is_empty() && e.desc.trim().is_empty()))
            .filter(|e| !self.others.contains(&shape(&e.label())))
            .filter(|e| near(&t.bounds, &e.bounds, screen) || same_size(&t.bounds, &e.bounds))
            .collect();
        match new.as_slice() {
            [one] => Some((*one).clone()),
            many => match many.iter().filter(|e| near(&t.bounds, &e.bounds, screen) && same_size(&t.bounds, &e.bounds)).collect::<Vec<_>>()
                [..]
            {
                [one] => Some((**one).clone()),
                _ => None,
            },
        }
    }
}

impl Known {
    /// What is known of the flow in `source` (nothing is, or will be, of one that has no file).
    pub fn load(cfg: &Config, source: Option<&Path>, platform: &str) -> Known {
        let Some(source) = source else { return Known::default() };
        let full = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
        let name = full.strip_prefix(&cfg.root).unwrap_or(&full).with_extension("");
        // (Two flows of one name in different folders are two flows.)
        let tag = name.to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let stem = crate::util::slug(&name.file_name().unwrap_or_default().to_string_lossy());
        let file = cfg.resolve(WORKSPACE).join("known").join(format!("{stem}-{platform}-{:08x}.json", tag as u32));
        let before = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Known { file: Some(file), before, ..Default::default() }
    }

    /// The name of the step about to run.
    pub fn key(&mut self, said: &str) -> String {
        let n = self.said.entry(said.to_string()).or_default();
        *n += 1;
        format!("{said} #{n}")
    }

    pub fn of(&self, key: &str) -> Option<&Touched> {
        self.before.get(key)
    }

    pub fn note(&mut self, key: String, t: Touched) {
        if self.file.is_some() {
            self.now.insert(key, t);
        }
    }

    /// Keep what this run touched. Only for a flow that passed: a failed one may have touched the wrong thing.
    pub fn save(&self, cfg: &Config) {
        let Some(file) = self.file.as_ref().filter(|_| !self.now.is_empty()) else { return };
        // (Steps that did not run this time, under an `if`, stay known.)
        let mut all = self.before.clone();
        all.extend(self.now.clone());
        cfg.ensure_workspace();
        let Ok(json) = serde_json::to_vec_pretty(&all) else { return };
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, json);
    }
}

/// A text of the app that its code has replaced.
#[derive(Debug, Clone)]
pub struct Replaced {
    pub commit: String,
    /// What took its place, as patterns (`Add \(count) items` → `Add … items`).
    by: Vec<String>,
}

impl Replaced {
    /// The one element on screen that has the new text. With several (a large change), the one that shares a word with
    /// the old text.
    pub fn find(&self, old: &str, els: &[Element], screen: (i32, i32)) -> Option<Element> {
        let hit = |e: &&Element| {
            let label = ui::fold_ws(&e.label());
            self.by.iter().any(|p| regex_lite::Regex::new(p).is_ok_and(|r| r.is_match(&label)))
        };
        let old = ui::fold_ws(old);
        let alike = |e: &&Element| ui::fold_ws(&e.label()).split(' ').any(|w| w.chars().count() >= 3 && old.split(' ').any(|o| o == w));
        let hits: Vec<&Element> = touchable(els, screen).into_iter().filter(hit).collect();
        let like: Vec<&Element> = hits.iter().copied().filter(alike).collect();
        match (hits.as_slice(), like.as_slice()) {
            ([one], _) | (_, [one]) => Some((*one).clone()),
            _ => None,
        }
    }
}

/// Words for what cannot be undone, besides those in `explore.avoid`: apps are not all in English.
const FINAL: &[&str] = &[
    "send",
    "transfer",
    "withdraw",
    "buy",
    "erase",
    "remove",
    "publish",
    "donate",
    "order now",
    "book now",
    "confirm", // English
    "pagar",
    "eliminar",
    "borrar",
    "enviar",
    "comprar",
    "transferir",
    "excluir",
    "apagar",
    "confirmar", // Spanish, Portuguese
    "payer",
    "supprimer",
    "acheter",
    "envoyer",
    "effacer",
    "virer", // French
    "zahlen",
    "löschen",
    "kaufen",
    "senden",
    "überweisen",
    "entfernen", // German
    "paga",
    "elimina",
    "acquista",
    "invia",
    "cancella", // Italian
    "оплат",
    "удал",
    "отправ",
    "купить",
    "ödeme",
    "sil",
    "gönder", // Russian, Turkish
    "भुगतान",
    "हटा",
    "भेज",
    "खरीद",
    "دفع",
    "حذف",
    "إرسال",
    "شراء", // Hindi, Arabic
    "支付",
    "付款",
    "删除",
    "刪除",
    "发送",
    "購買",
    "购买",
    "转账",
    "支払",
    "削除",
    "送信",
    "購入",
    "결제",
    "삭제",
    "보내기",
    "구매", // Chinese, Japanese, Korean
];

/// Does a button with this label pay, send, delete or the like?
pub fn is_final(label: &str, avoid: &[String]) -> bool {
    let label = label.to_lowercase();
    let words: Vec<&str> = label.split(|c: char| !c.is_alphanumeric() && c.is_ascii() || c.is_whitespace()).collect();
    // (A short word is one of its own: "sil" is not in "silver". A longer one may be part of another.)
    let says = |w: &str| if w.is_ascii() && w.len() <= 4 { words.contains(&w) } else { label.contains(w) };
    avoid.iter().any(|a| label.contains(&a.to_lowercase())) || FINAL.iter().any(|w| says(w))
}

/// How long the search of the app's git history may take.
const SEARCH: Duration = Duration::from_secs(8);

/// The changes in the app's git history that took `text` out of its code and put others in its place, newest first.
pub fn replaced_in_code(cfg: &Config, text: &str) -> Vec<Replaced> {
    if text.trim().chars().count() < 2 || crate::util::which("git").is_none() {
        return vec![];
    }
    // (The code may be in a repository of its own, apart from the tests.)
    let dirs = if cfg.source_dirs.is_empty() { vec![cfg.root.clone()] } else { cfg.source_dirs.iter().map(|d| cfg.resolve(d)).collect() };
    let deadline = Instant::now() + SEARCH;
    dirs.iter().flat_map(|d| replacements(&history(d, text, deadline), text)).collect()
}

/// The latest changes to the code in `dir` that added or removed `text`.
fn history(dir: &Path, text: &str, deadline: Instant) -> String {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(["log", "-n", "5", "--no-color", "--no-ext-diff", "--no-textconv", "--format=%x01%h %s", "-p", "-U0"]);
    cmd.arg(format!("-S{}", text.trim())).args(["--", "."]);
    let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return String::new() };
    let Some(mut out) = child.stdout.take() else { return String::new() };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = std::io::Read::read_to_end(&mut out, &mut buf);
        let _ = tx.send(buf);
    });
    let log = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    let _ = child.kill();
    let _ = child.wait();
    log.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// The texts in a line of code, markup or a strings file, in any of their usual quotes or in none: `"Add"`, `'Add'`,
/// `<string name="add">Add</string>`, `<Text>Add</Text>`, `add=Add`, and a line that is only a text.
pub fn literals(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = line;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        // (The apostrophe in "don't" opens nothing.)
        if matches!(c, '"' | '`') || c == '\'' && !before.is_alphanumeric() {
            let mut escaped = false;
            let end = rest.char_indices().find(|(_, x)| {
                let end = *x == c && !escaped;
                escaped = *x == '\\' && !escaped;
                end
            });
            if let Some((i, _)) = end {
                out.push(rest[..i].to_string());
                rest = &rest[i + c.len_utf8()..];
            }
        }
        before = c;
    }
    let quoted = !out.is_empty();
    if let Some(b) = line.rfind("</") {
        if let Some(a) = line[..b].rfind('>') {
            out.push(line[a + 1..b].trim().to_string());
        }
    } else if !quoted {
        let value = line.split_once('=').or_else(|| line.split_once(": ")).map_or(line, |(_, v)| v);
        // (`Save to {{name}}` is a text, `if (a) {` is not.)
        let mut bare = value.to_string();
        while let Some(a) = bare.rfind('{') {
            let Some(b) = bare[a..].find('}').map(|b| a + b) else { break };
            if !bare[a + 1..b].chars().all(|c| c.is_alphanumeric() || "_. ".contains(c)) {
                break;
            }
            bare.replace_range(a..=b, "");
        }
        if !bare.contains(|c: char| ";{}<>()=[]".contains(c)) {
            out.push(value.trim().to_string());
        }
    }
    out.retain(|l| l.chars().any(char::is_alphabetic));
    out
}

/// A text in code as a pattern for what it shows, values left open. `None` when hardly more than a value is left.
fn pattern(literal: &str) -> Option<String> {
    let mut out = String::from("^");
    let mut letters = 0;
    let mut chars = ui::fold_ws(literal).chars().collect::<Vec<_>>().into_iter().peekable();
    while let Some(c) = chars.next() {
        let open = match (c, chars.peek()) {
            ('\\', Some('(')) => Some(('(', ')')),
            ('$', Some('{')) => Some(('{', '}')),
            // `{name}` in translations, `$name` in Kotlin and Dart.
            ('{', Some(_)) => Some(('{', '}')),
            ('$', Some(n)) if n.is_alphabetic() => {
                while chars.next_if(|n| n.is_alphanumeric() || *n == '_').is_some() {}
                out.push_str(".*");
                continue;
            }
            ('%', Some(n)) if n.is_ascii_alphanumeric() || *n == '@' => {
                while chars.next_if(|n| n.is_ascii_digit() || *n == '$' || *n == '.').is_some() {}
                chars.next();
                out.push_str(".*");
                continue;
            }
            _ => None,
        };
        if let Some((open, close)) = open {
            let mut depth = i32::from(c == open);
            for n in chars.by_ref() {
                depth += i32::from(n == open) - i32::from(n == close);
                if depth == 0 {
                    break;
                }
            }
            out.push_str(".*");
        } else {
            letters += usize::from(c.is_alphabetic());
            if !c.is_alphanumeric() && !c.is_whitespace() && c.is_ascii() {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out.push('$');
    (letters >= 2).then_some(out)
}

/// The texts taken out of and put into a piece of a change.
#[derive(Default)]
struct Swap {
    gone: Vec<String>,
    new: Vec<String>,
}

impl Swap {
    /// Where as many texts were put in as taken out, each took the place of one: the texts for `want`, in order.
    fn paired(&self, commit: &str, want: &str) -> Vec<Replaced> {
        if self.gone.len() != self.new.len() {
            return vec![];
        }
        let pairs = self.gone.iter().zip(&self.new).filter(|(g, n)| g != n && ui::fold_ws(g) == want);
        pairs.filter_map(|(_, n)| pattern(n)).map(|p| Replaced { commit: commit.to_string(), by: vec![p] }).collect()
    }

    /// What was put in, where `want` itself was taken out (not only code that mentions it).
    fn of(&self, commit: &str, want: &str) -> Option<Replaced> {
        // (What is on both sides did not change: the key of a translation, which may be the text itself.)
        let gone: Vec<&String> = self.gone.iter().filter(|g| !self.new.contains(g)).collect();
        let new: Vec<&String> = self.new.iter().filter(|n| !self.gone.contains(n)).collect();
        let has = |l: &[&String]| l.iter().any(|t| ui::fold_ws(t) == want);
        if !has(&gone) || has(&new) {
            return None;
        }
        let by: Vec<String> = new.iter().filter_map(|n| pattern(n)).collect();
        (!by.is_empty()).then(|| Replaced { commit: commit.to_string(), by })
    }
}

/// What `want` became in a line that otherwise stayed as it was, wherever the lines around it went.
fn in_line(commit: &str, want: &str, gone: &[&str], new: &[&str]) -> Option<Replaced> {
    // A line without its texts, and these.
    let parts = |line: &str| {
        let texts = literals(line);
        let code = texts.iter().fold(line.trim().to_string(), |code, t| code.replacen(t.as_str(), "", 1));
        (code, texts)
    };
    let new: Vec<_> = new.iter().map(|l| parts(l)).collect();
    gone.iter().find_map(|line| {
        let (code, texts) = parts(line);
        // (The last one: in `"Add" = "Add";` the first is the key.)
        let at = texts.iter().rposition(|t| ui::fold_ws(t) == want)?;
        let same = |to: &[String]| texts.iter().zip(to).filter(|(a, b)| a == b).count();
        let alike: Vec<&Vec<String>> = new.iter().filter(|(c, t)| *c == code && t.len() == texts.len()).map(|(_, t)| t).collect();
        let most = alike.iter().map(|t| same(t)).max()?;
        // With two lines that could be the one, neither is.
        let mut best = alike.into_iter().filter(|t| same(t) == most);
        let (Some(to), None) = (best.next(), best.next()) else { return None };
        let by = pattern(&to[at]).filter(|_| ui::fold_ws(&to[at]) != want)?;
        Some(Replaced { commit: commit.to_string(), by: vec![by] })
    })
}

/// What replaced `text` in each commit: in the same place, else in the same file (code that was also moved).
fn replacements(log: &str, text: &str) -> Vec<Replaced> {
    let want = ui::fold_ws(text);
    let mut found = vec![];
    for commit in log.split('\u{1}').skip(1) {
        let name = commit.lines().next().unwrap_or_default();
        for file in commit.split("\ndiff --git ").skip(1) {
            let mut whole = Swap::default();
            let (mut gone, mut new): (Vec<&str>, Vec<&str>) = (vec![], vec![]);
            for hunk in file.split("\n@@ ").skip(1) {
                let mut here = Swap::default();
                let (was, is) = (gone.len(), new.len());
                for line in hunk.lines().skip(1) {
                    match line.split_at_checked(1) {
                        Some(("-", l)) => {
                            here.gone.extend(literals(l));
                            gone.push(l);
                        }
                        Some(("+", l)) => {
                            here.new.extend(literals(l));
                            new.push(l);
                        }
                        _ => {}
                    }
                }
                found.extend(in_line(name, &want, &gone[was..], &new[is..]));
                found.extend(here.paired(name, &want));
                found.extend(here.of(name, &want));
                whole.gone.append(&mut here.gone);
                whole.new.append(&mut here.new);
            }
            found.extend(in_line(name, &want, &gone, &new));
            found.extend(whole.of(name, &want));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (i32, i32) = (400, 800);

    fn el(text: &str, x: i32, y: i32, w: i32) -> Element {
        Element {
            text: text.into(),
            class: "Button".into(),
            bounds: Rect { x1: x, y1: y, x2: x + w, y2: y + 40 },
            clickable: true,
            enabled: true,
            ..Default::default()
        }
    }

    fn shop(last: &str) -> Vec<Element> {
        vec![el("Back", 10, 40, 40), el("Withdraw", 20, 300, 360), el("History", 20, 360, 360), el(last, 20, 700, 360)]
    }

    #[test]
    fn a_renamed_button_is_the_new_one_in_its_place() {
        let was = shop("Add money");
        let t = Touched::new(Some(&was[3]), &was, SCREEN);
        assert_eq!(t.renamed(&shop("Put in basket"), SCREEN).unwrap().text, "Put in basket");
        // Still there: not renamed. Gone with nothing new: no guess.
        assert!(t.renamed(&was, SCREEN).is_none());
        assert!(t.renamed(&was[..3], SCREEN).is_none());
        // A screen that has little of the old one is another screen.
        assert!(t.renamed(&[el("Cancel", 20, 640, 360), el("Proceed", 20, 700, 360)], SCREEN).is_none());
        // Two new ones that could both be it: no guess.
        let mut two = shop("Put in basket");
        two.push(el("Auto put in basket", 20, 650, 360));
        assert!(t.renamed(&two, SCREEN).is_none());
        // What was there beside it is something else.
        assert!(t.was_another(&was[1]) && !t.was_another(&was[3]) && !t.was_another(&el("Put in basket", 0, 0, 9)));
    }

    #[test]
    fn knows_what_a_position_held() {
        let was = shop("Add money");
        let at = (200, 320);
        let hit = element_at(&was, at, SCREEN).unwrap();
        assert_eq!(hit.text, "Withdraw");
        let t = Touched::new(Some(&hit), &was, SCREEN);
        let moved = vec![el("Back", 10, 40, 40), el("History", 20, 300, 360), el("Withdraw", 20, 500, 360)];
        let now = element_at(&moved, at, SCREEN).unwrap();
        assert!(!t.is_target(&now, &moved, SCREEN), "{now:?}");
        assert_eq!(t.find(&moved, SCREEN).unwrap().bounds.y1, 500);
        // Another row of a list in the same place is what the position is for; a button known from beside it is not.
        assert!(t.may_be(&el("Order from Kim", 20, 300, 360)) && !t.may_be(&now) && !t.may_be(&el("", 20, 300, 24)));
        // Amounts change.
        let t = Touched::new(Some(&el("Pay 300", 0, 0, 9)), &was, SCREEN);
        assert!(t.is_target(&el("Pay 1,250.50", 0, 0, 9), &was, SCREEN));
    }

    #[test]
    fn an_unlabelled_box_is_known_by_the_text_beside_it() {
        let screen = |y: i32| vec![el("", 20, y, 24), el("Remind me every 5 days", 60, y, 300), el("Withdraw", 20, 300, 360)];
        let was = screen(480);
        let t = Touched::new(Some(&was[0]), &was, SCREEN);
        let now = screen(650);
        assert_eq!(t.find(&now, SCREEN).unwrap().bounds, now[0].bounds);
        assert!(!t.is_target(&now[2], &now, SCREEN));
    }

    #[test]
    fn what_cannot_be_undone_is_told_in_any_language() {
        for l in ["Pay $10", "Send now", "Eliminar todo", "Jetzt bezahlen", "अभी भुगतान करें", "削除する", "Buy"]
        {
            assert!(is_final(l, &["pay".into()]), "{l}");
        }
        for l in ["Save to list", "Continue", "Silver card", "Siguiente", "Weiter", "जारी रखें"] {
            assert!(!is_final(l, &["pay".into()]), "{l}");
        }
    }

    #[test]
    fn steps_said_twice_are_two_steps() {
        let mut k = Known::default();
        assert_eq!((k.key("Tap \"Next\""), k.key("Tap \"Next\"")), ("Tap \"Next\" #1".into(), "Tap \"Next\" #2".into()));
    }

    #[test]
    fn the_code_tells_what_replaced_a_text() {
        let log = "\u{1}abc123 new wording\ndiff --git a/W.swift b/W.swift\n--- a/W.swift\n+++ b/W.swift\n@@ -9 +9,2 @@\n\
                   -  Text(on ? \"Add\" : \"Close\")\n+  Text(on ? \"Put in basket \\(sum(a)) now\" : \"Close\")\n\
                   @@ -20 +20 @@\n-  Text(\"Help\")\n+  Text(\"Support\")\n";
        let r = replacements(log, "add");
        assert_eq!(r[0].commit, "abc123 new wording");
        let els = [el("Close", 0, 0, 90), el("Support", 0, 100, 90), el("Put in basket $100 now", 0, 200, 90)];
        assert_eq!(r[0].find("add", &els, SCREEN).unwrap().text, "Put in basket $100 now");
        assert!(replacements(log, "Close").is_empty(), "still there");
        // Taken out here, put in further down.
        let moved = "\u{1}e5 y\ndiff --git a/W b/W\n@@ -4 +3,0 @@\n-  \"Add\"\n@@ -90,0 +91 @@\n+  \"Put in basket now\"\n";
        assert!(replacements(moved, "Add")[0].find("Add", &[el("Put in basket now", 0, 0, 90)], SCREEN).is_some());
        // A large change: the new text that is like the old one.
        let large = "\u{1}f6 z\ndiff --git a/W b/W\n@@ -4 +4,2 @@\n-  \"Send now\"\n+  \"Change account\" : \"Send \\(sum)\"\n";
        let both = [el("Change account", 0, 0, 90), el("Send 10", 0, 100, 90)];
        assert_eq!(replacements(large, "Send now")[0].find("Send now", &both, SCREEN).unwrap().text, "Send 10");
        let shown = |log: &str, old: &str, on: &[&str]| {
            let els: Vec<Element> = on.iter().enumerate().map(|(i, t)| el(t, 0, i as i32 * 50, 90)).collect();
            replacements(log, old).iter().find_map(|r| r.find(old, &els, SCREEN)).map(|e| e.text)
        };
        let change = |minus: &[&str], plus: &[&str]| {
            let side = |c: char, l: &[&str]| l.iter().map(|l| format!("{c}{l}\n")).collect::<String>();
            format!("\u{1}a1 x\ndiff --git a/f b/f\n@@ -1 +1 @@\n{}{}", side('-', minus), side('+', plus))
        };
        // However the code of an app writes its texts.
        for (minus, plus) in [
            ("  title: 'Add',", "  title: 'Save to list',"), // JavaScript, Dart
            ("<Text onPress={() => go()}>Add</Text>", "<Text onPress={() => go()}>Save to list</Text>"), // JSX
            ("      Add", "      Save to list"),             // JSX, on a line of its own
            ("<string name=\"add\">Add</string>", "<string name=\"add\">Save to list</string>"), // Android
            ("\"Add\" = \"Add\";", "\"Add\" = \"Save to list\";"), // iOS, the text as the key
            ("  \"add\": \"Add\",", "  \"add\": \"Save to list\","), // JSON, ARB
            ("add=Add", "add=Save to list"),                 // properties
            ("add: Add", "add: Save to list"),               // YAML
            ("Text(\"Add\")", "Text(\"Save to $listName\")"), // Compose
            ("add: Add", "add: Save to {{name}}"),
        ] {
            let found = shown(&change(&[minus], &[plus]), "Add", &["Back", "Save to list"]);
            assert_eq!(found.as_deref(), Some("Save to list"), "{minus} → {plus}");
        }
        // Several texts changed at once, line by line: each took the place of one.
        let many = change(&["  a: 'Add',", "  b: 'Next',", "  c: 'Don\\'t'"], &["  a: 'Keep',", "  b: 'Go on',", "  c: 'Never'"]);
        assert_eq!(shown(&many, "Next", &["Keep", "Go on", "Never"]).as_deref(), Some("Go on"));
        assert_eq!(shown(&many, "Add", &["Keep", "Go on", "Never"]).as_deref(), Some("Keep"));
        // One line went elsewhere and the others changed: what stayed the same in a line tells which became which.
        let moved = change(
            &["row('Share', 1, 'Shared')", "row('Next', 2, 'Page 2')", "row('Add', 3, 'Stored')"],
            &["row('Go on', 2, 'Page two')", "row('Keep', 3, 'Stored')"],
        );
        assert_eq!(shown(&moved, "Add", &["Go on", "Keep"]).as_deref(), Some("Keep"));
        assert_eq!(shown(&moved, "Next", &["Go on", "Keep"]).as_deref(), Some("Go on"));
        // Two lines that could be the one: no guess.
        let either = change(&["  item('Add')"], &["  item('Keep')", "  item('Drop')"]);
        assert_eq!(shown(&either, "Add", &["Keep", "Drop"]), None);
        let xml = "\u{1}d4 x\ndiff --git a/s.xml b/s.xml\n@@ -1 +1 @@\n-<string name=\"go\">Add</string>\n+<string name=\"go\">Load %1$s</string>\n";
        assert!(replacements(xml, "Add")[0].find("Add", &[el("Load 10", 0, 0, 90)], SCREEN).is_some());
    }
}
