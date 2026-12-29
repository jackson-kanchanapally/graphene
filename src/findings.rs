//! Findings: the issues a run discovered, how they are triaged
//! (client vs backend), fix prompts for client issues, and the
//! `findings.md` / `findings.json` files.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

use crate::network::redact::in_markdown;
use crate::term::{self, Paint};
use crate::ui::plain_step;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Critical => "critical",
            Severity::High => "high",
            Severity::Medium => "medium",
            Severity::Low => "low",
            Severity::Info => "info",
        }
    }
    pub fn parse(s: &str) -> Severity {
        match s.to_ascii_lowercase().as_str() {
            "critical" | "blocker" => Severity::Critical,
            "high" | "major" => Severity::High,
            "low" | "minor" => Severity::Low,
            "info" => Severity::Info,
            _ => Severity::Medium,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Crash,
    Anr,
    Functional,
    Ui,
    Accessibility,
    Api,
    Performance,
    Security,
    /// The screen differs from its design.
    Design,
}

impl Category {
    pub fn as_str(&self) -> &'static str {
        match self {
            Category::Crash => "crash",
            Category::Anr => "anr",
            Category::Functional => "functional",
            Category::Ui => "ui",
            Category::Accessibility => "accessibility",
            Category::Api => "api",
            Category::Performance => "performance",
            Category::Security => "security",
            Category::Design => "design",
        }
    }
    pub fn parse(s: &str) -> Category {
        match s.to_ascii_lowercase().as_str() {
            "crash" => Category::Crash,
            "anr" | "freeze" | "hang" => Category::Anr,
            "ui" | "visual" | "layout" => Category::Ui,
            "accessibility" | "a11y" => Category::Accessibility,
            "api" | "network" | "backend" => Category::Api,
            "performance" | "perf" | "slow" => Category::Performance,
            "security" | "privacy" | "leak" => Category::Security,
            "design" | "figma" => Category::Design,
            _ => Category::Functional,
        }
    }
}

/// Who should fix it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    /// Fixable in the app code: comes with a fix prompt.
    Client,
    /// Server-side: comes with request/response logs.
    Backend,
    Unknown,
}

impl Owner {
    /// Who can fix it, in a word for people: the app, the server, or unclear (the app or the test).
    pub fn who(&self) -> &'static str {
        match self {
            Owner::Client => "app",
            Owner::Backend => "server",
            Owner::Unknown => "unclear",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Owner::Client => "client",
            Owner::Backend => "backend",
            Owner::Unknown => "unknown",
        }
    }
    pub fn parse(s: &str) -> Owner {
        match s.to_ascii_lowercase().as_str() {
            "client" | "app" | "frontend" | "mobile" => Owner::Client,
            "backend" | "server" | "api" => Owner::Backend,
            _ => Owner::Unknown,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BackendEvidence {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub duration_ms: u64,
    /// Paths relative to the run folder.
    pub request_file: String,
    pub response_file: String,
    pub curl_file: String,
    /// Short excerpts for reports.
    pub request_excerpt: String,
    pub response_excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    pub category: Category,
    pub owner: Owner,
    pub description: String,
    #[serde(default)]
    pub feature: Option<String>,
    #[serde(default)]
    pub flow: Option<String>,
    #[serde(default)]
    pub step: Option<usize>,
    /// The steps at which other devices of the same run saw it too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_at: Vec<usize>,
    /// The devices it was seen on, when the run was on several and not all of them saw it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    #[serde(default)]
    pub screen: Option<String>,
    /// Steps leading to the issue, human readable.
    #[serde(default)]
    pub repro: Vec<String>,
    /// Screenshot / log paths relative to the run folder.
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub element: Option<String>,
    #[serde(default)]
    pub stack_trace: Option<String>,
    /// Ready-to-paste prompt for an AI coding agent (client issues only).
    #[serde(default)]
    pub fix_prompt: Option<String>,
    #[serde(default)]
    pub fix_prompt_file: Option<String>,
    /// Request/response capture (API issues).
    #[serde(default)]
    pub backend: Option<BackendEvidence>,
    /// Other findings this one is probably caused by.
    #[serde(default)]
    pub related: Vec<String>,
    /// What it is made of, one line each, for the end of a run: the places a screen differs from its design.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<String>,
    /// Not seen in the previous run of the same test: something in this build broke it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub regression: bool,
    /// After a fix: `verified` (gone when the steps were re-run) or `still_present`, with the run that checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
    /// Who reported it: graphene (heuristics) or agent (an AI reviewer).
    #[serde(default = "default_source")]
    pub source: String,
    /// Dedup key.
    #[serde(skip)]
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verification {
    /// verified | still_present
    pub status: String,
    pub run: String,
    pub at: String,
}

/// Identifies "the same issue" across runs: category, flow and title, with numbers (sizes, timings, counts)
/// and ids (`POST /orders/Qx7rT2kLm9pZa4WbN8c…`) left out.
pub fn fingerprint(f: &Finding) -> String {
    let mut title = String::new();
    let mut word = String::new();
    let put = |word: &mut String, title: &mut String| {
        // Plain numbers are masked below, as before, so the ids of published issues stay the same.
        let digits = word.chars().filter(char::is_ascii_digit).count();
        let id = digits < word.len() && (crate::compare::id_like(word) || (word.len() >= 20 && digits > 0));
        title.push_str(if id { "{id}" } else { word });
        word.clear();
    };
    for c in f.title.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            word.push(c);
        } else {
            put(&mut word, &mut title);
            title.push(c);
        }
    }
    put(&mut word, &mut title);
    let title: String = title.to_lowercase().chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
    let mut t = String::new();
    for c in title.chars() {
        if !(c == '#' && t.ends_with('#')) {
            t.push(c);
        }
    }
    format!("{}|{}|{}", f.category.as_str(), f.flow.as_deref().unwrap_or(""), t)
}

/// What makes two findings the same issue. UI and accessibility issues belong to a screen, and the flow they carry
/// is only whichever one reached that screen first, which changes with the order flows run in (and, in a split
/// run, with the device each flow lands on). So they match on category and title alone.
pub fn issue_key(f: &Finding) -> String {
    if matches!(f.category, Category::Ui | Category::Accessibility) {
        let mut g = f.clone();
        g.flow = None;
        fingerprint(&g)
    } else {
        fingerprint(f)
    }
}

/// The single issues in a finding, by key, with what to call each: a finding about several elements ("Small touch
/// targets: …") is one for each of them, so that one more of them is not all of them gone and come back.
pub fn issue_parts(f: &Finding) -> Vec<(String, String)> {
    static EACH: std::sync::LazyLock<regex_lite::Regex> =
        std::sync::LazyLock::new(|| regex_lite::Regex::new(r#""([^"]+)" \([^()]*\d+x\d+[^()]*\)"#).unwrap());
    let whole = || vec![(issue_key(f), f.title.clone())];
    if !f.title.starts_with("Small touch target") {
        return whole();
    }
    // (The title of many names only the first of them; the first line of the description has them all.)
    let first = f.description.lines().next().unwrap_or_default();
    let list = if EACH.is_match(first) { first } else { f.title.as_str() };
    let mut out: Vec<(String, String)> = vec![];
    for c in EACH.captures_iter(list) {
        let one = Finding { title: format!("Small touch target: \"{}\"", &c[1]), ..f.clone() };
        let part = (issue_key(&one), one.title);
        if !out.contains(&part) {
            out.push(part);
        }
    }
    if out.is_empty() { whole() } else { out }
}

fn default_source() -> String {
    "graphene".into()
}

impl Finding {
    pub fn new(title: impl Into<String>, severity: Severity, category: Category, owner: Owner, description: impl Into<String>) -> Self {
        Finding {
            id: String::new(),
            title: title.into(),
            severity,
            category,
            owner,
            description: description.into(),
            feature: None,
            flow: None,
            step: None,
            seen_at: vec![],
            devices: vec![],
            screen: None,
            repro: vec![],
            evidence: vec![],
            element: None,
            stack_trace: None,
            fix_prompt: None,
            fix_prompt_file: None,
            backend: None,
            related: vec![],
            points: vec![],
            regression: false,
            verification: None,
            source: default_source(),
            key: String::new(),
        }
    }

    /// Every step of the run it was seen at.
    pub fn steps(&self) -> impl Iterator<Item = usize> + '_ {
        self.step.into_iter().chain(self.seen_at.iter().copied())
    }

    /// The title, with the devices when only some of them saw it.
    pub fn title_on(&self) -> String {
        if self.devices.is_empty() { self.title.clone() } else { format!("{} [only on {}]", self.title, self.devices.join(", ")) }
    }

    /// A failed step whose element never came on the screen (or that named no field to type into), with no failed API
    /// call to blame: the test may be what is wrong.
    pub fn missing_element(&self) -> bool {
        self.category == Category::Functional
            && self.owner == Owner::Unknown
            && self.title.starts_with("Step failed")
            && crate::session::test_may_be_wrong(&self.description)
    }
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct FindingStore {
    pub items: Vec<Finding>,
    #[serde(skip)]
    keys: HashSet<String>,
}

impl FindingStore {
    /// Findings loaded back from a run (verification updates them in place).
    pub fn from_items(items: Vec<Finding>) -> Self {
        let keys = items.iter().flat_map(|f| f.key.split('\n').map(str::to_string)).filter(|k| !k.is_empty()).collect();
        FindingStore { items, keys }
    }

    /// Add unless an identical issue was already recorded. Returns the id.
    pub fn add(&mut self, mut f: Finding) -> Option<String> {
        if f.key.is_empty() {
            f.key = format!("{}|{}|{}", f.category.as_str(), f.title, f.element.clone().unwrap_or_default());
        }
        // A finding about several elements has one key per element, one per line.
        if f.key.split('\n').all(|k| self.keys.contains(k)) {
            return None;
        }
        self.keys.extend(f.key.split('\n').map(str::to_string));
        // After the highest id, so ids stay unique when findings were removed.
        let next = self.items.iter().filter_map(|x| x.id.strip_prefix("GF-")?.parse::<usize>().ok()).max().unwrap_or(0) + 1;
        f.id = format!("GF-{next:03}");
        let id = f.id.clone();
        self.items.push(f);
        Some(id)
    }

    /// Remove findings (e.g. a step failure that turned out to be an out-of-date flow), so the same issue can be
    /// recorded again if it really happens.
    pub fn remove(&mut self, drop: impl Fn(&Finding) -> bool) {
        let keys = &mut self.keys;
        self.items.retain(|f| {
            let gone = drop(f);
            if gone {
                for k in f.key.split('\n') {
                    keys.remove(k);
                }
            }
            !gone
        });
    }

    /// Was an issue with this key already recorded?
    pub fn seen(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Finding> {
        self.items.iter_mut().find(|f| f.id == id)
    }

    pub fn sorted(&self) -> Vec<&Finding> {
        let mut v: Vec<&Finding> = self.items.iter().collect();
        v.sort_by_key(|f| (f.severity, f.id.clone()));
        v
    }
}

/// Context used to write fix prompts.
pub struct PromptContext<'a> {
    pub platform: &'a str,
    pub device: &'a str,
    pub app_id: &'a str,
    pub source_hits: Vec<String>,
}

/// Build a self-contained prompt that a coding agent can act on.
pub fn fix_prompt(f: &Finding, ctx: &PromptContext) -> String {
    let mut p = String::new();
    let _ = writeln!(
        p,
        "You are fixing a bug in an app ({} app `{}`). It was found by automated testing (graphene) on {}.\n",
        ctx.platform, ctx.app_id, ctx.device
    );
    let _ = writeln!(p, "## Issue\n{} — {} / severity {}\n", plain_step(&f.title), f.category.as_str(), f.severity.as_str());
    let _ = writeln!(p, "## What happened\n{}\n", plain_step(f.description.trim()));
    if !f.repro.is_empty() {
        let _ = writeln!(p, "## Steps to reproduce");
        for (i, s) in f.repro.iter().enumerate() {
            let _ = writeln!(p, "{}. {}", i + 1, plain_step(s));
        }
        p.push('\n');
    }
    if let Some(screen) = &f.screen {
        let _ = writeln!(p, "Screen: {screen}");
    }
    if let Some(el) = &f.element {
        let _ = writeln!(p, "Element: {el}");
    }
    if !f.evidence.is_empty() {
        let _ = writeln!(p, "Evidence (screenshots/logs, relative to the run folder): {}", f.evidence.join(", "));
    }
    if let Some(st) = &f.stack_trace {
        let _ = writeln!(p, "\n## Stack trace\n```\n{}\n```", crate::util::truncate(st, 4000));
    }
    if let Some(b) = &f.backend {
        let _ = writeln!(
            p,
            "\n## Related API call\n{} {} → {} ({} ms)\nRequest:\n```\n{}\n```\nResponse:\n```\n{}\n```",
            b.method, b.url, b.status, b.duration_ms, b.request_excerpt, b.response_excerpt
        );
    }
    if !ctx.source_hits.is_empty() {
        let _ = writeln!(p, "\n## Likely relevant source locations");
        for h in &ctx.source_hits {
            let _ = writeln!(p, "- {h}");
        }
    }
    if f.missing_element() {
        let _ = writeln!(
            p,
            "\n## Task\nThe test looked for an element that was not on the screen, or typed without naming a field. Decide first whether the test or the app is wrong; \
             do not change the app's code until you know.\n\
             - If the screen shows something that does what the step means under another text (see \"Did you mean\" and the \
             visible elements above), the test is wrong: correct that step of the test and leave the app alone.\n\
             - If the app's code or its requirements say the element should be on this screen, the app is wrong: find why it \
             is missing and fix it with a minimal change.\n\
             - If you cannot tell, ask instead of guessing.\nSay which of the two it was, and why."
        );
        return p;
    }
    if f.description.contains(crate::session::NOT_THE_DESIGN) {
        p.push_str(
            "\n## Task\nThe screen was compared with designs that do not show it, so nothing is known to be wrong with the app: do not change its \
             code. Check the test: is it on the screen it means to be on at this step, and was the design of this screen sent from Figma (or \
             linked)? Correct the step, or send the right design, and run the test again.\n",
        );
        return p;
    }
    let task = match f.category {
        Category::Crash | Category::Anr => {
            "Find the root cause of the crash in the client code and fix it. Guard against the failing state rather than swallowing the exception."
        }
        Category::Api => {
            "The request the app sends is wrong (or the app mishandles the response). Fix the client so it sends a valid request and handles error responses gracefully with a user-friendly message."
        }
        Category::Accessibility => {
            "Fix the accessibility problem (labels, touch target size, contrast) following platform guidelines (Android: contentDescription / 48dp targets; iOS: accessibilityLabel / 44pt targets; web: text, aria-label or alt / 24px targets)."
        }
        Category::Design => {
            "Make the screen match its design: each difference above names the design's value and the app's. Change the app's text, layout, sizes, colours or fonts to the design's values, in the shared style or component where the value comes from rather than on this screen alone. If a difference is the design's mistake, or intended, say so instead of changing the app."
        }
        Category::Ui => {
            "Fix the layout/rendering problem so the screen renders correctly on this device size, without breaking other sizes."
        }
        _ => "Find the root cause in the client code and fix it so the described flow behaves as expected.",
    };
    let _ = writeln!(
        p,
        "\n## Task\n{task}\nKeep the change minimal, explain the root cause, and add or update a test that would have caught it if the project has a test setup."
    );
    p
}

/// What to look for in the app's code: `names` (file names of a stack trace, resource ids, ends of an address), `texts`
/// (what is on the screen), and `near`, the words of the feature and the test, which tell a common text's place.
#[derive(Default)]
pub struct Needles {
    pub names: Vec<String>,
    pub texts: Vec<String>,
    pub near: Vec<String>,
}

/// Where in the source folders those are, the likeliest first. Bounded so it stays fast on big repos. A text that is all
/// over the code ("Back") says nothing: only its places in files named like the feature are given, or none.
pub fn locate_sources(dirs: &[std::path::PathBuf], n: &Needles) -> Vec<String> {
    const MOST: usize = 6;
    // (Words that name no feature.)
    const VAGUE: &[&str] =
        &["test", "tests", "smoke", "screen", "page", "view", "opens", "open", "shows", "show", "every", "with", "without"];
    let names: Vec<&String> = n.names.iter().filter(|x| x.len() >= 3).collect();
    let texts: Vec<&String> = n.texts.iter().filter(|x| x.len() >= 3).collect();
    if names.is_empty() && texts.is_empty() {
        return vec![];
    }
    let near: Vec<String> = n
        .near
        .iter()
        .flat_map(|x| x.split(|c: char| !c.is_alphanumeric()))
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 4 && !VAGUE.contains(&w.as_str()))
        .collect();
    // Found on its own, not as a part of a longer name ("Back" in "Background"); a text only as one the app shows.
    let says = |line: &str, what: &str, text: bool| {
        line.match_indices(what).any(|(at, _)| {
            let (before, after) = (line[..at].chars().next_back(), line[at + what.len()..].chars().next());
            if text {
                before.is_some_and(|c| "\"'`>".contains(c)) && after.is_some_and(|c| "\"'`<".contains(c))
            } else {
                let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                !word(before) && !word(after)
            }
        })
    };
    let (mut sure, mut by_text) = (vec![], vec![]);
    each_source(dirs, &mut |p| {
        let file = p.file_name().unwrap_or_default().to_string_lossy();
        // File-name match (from stack frames like LoginViewModel.kt).
        if names.iter().any(|n| n.as_str() == file) {
            sure.push(p.display().to_string());
        } else if let Ok(text) = std::fs::read_to_string(p) {
            let line = |what: &[&String], as_text: bool| {
                text.lines().position(|l| what.iter().any(|n| (as_text || !n.contains('.')) && says(l, n, as_text))).map(|l| l + 1)
            };
            if let Some(l) = line(&names, false) {
                sure.push(format!("{}:{l}", p.display()));
            } else if let Some(l) = line(&texts, true) {
                let path = p.display().to_string();
                let of_feature = near.iter().any(|w| path.to_lowercase().contains(w.as_str()));
                by_text.push((!of_feature, format!("{path}:{l}")));
            }
        }
        sure.len() < 12 && by_text.len() < 200
    });
    if by_text.len() > MOST {
        by_text.retain(|(elsewhere, _)| !elsewhere);
    }
    by_text.sort();
    sure.extend(by_text.into_iter().take(MOST).map(|(_, at)| at));
    sure.truncate(12);
    sure
}

/// The app's own source files under `dirs`, until `f` says to stop. Bounded, and without what is built or fetched.
pub fn each_source(dirs: &[std::path::PathBuf], f: &mut dyn FnMut(&Path) -> bool) {
    const SKIP: &[&str] =
        &["build", "node_modules", "Pods", "DerivedData", "target", "dist", "out", "vendor", "coverage", "__pycache__", "venv"];
    const EXT: &[&str] = &[
        "kt",
        "java",
        "swift",
        "m",
        "mm",
        "xml",
        "dart",
        "ts",
        "tsx",
        "js",
        "jsx",
        "strings",
        "json",
        "vue",
        "svelte",
        "html",
        "erb",
        "php",
        "storyboard",
        "xib",
        "astro",
        "mjs",
        "heex",
        "hbs",
        "cshtml",
        "razor",
        "py",
        "rb",
    ];
    let mut budget = 25_000usize;
    let mut stack: Vec<std::path::PathBuf> = dirs.to_vec();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if budget == 0 {
                return;
            }
            budget -= 1;
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                // (A library that comes built is nobody's code to fix.)
                let built = [".framework", ".xcframework", ".bundle", ".xcassets"].iter().any(|x| name.ends_with(x));
                if !SKIP.contains(&name.as_str()) && !name.starts_with('.') && !built {
                    stack.push(p);
                }
                continue;
            }
            let ext = p.extension().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            let made = [".abi.json", ".min.js", ".pb.swift", ".generated.swift", ".g.dart", ".freezed.dart", "package-lock.json"];
            if made.iter().any(|x| name.ends_with(x)) {
                continue;
            }
            if !EXT.contains(&ext.as_str()) || e.metadata().map(|m| m.len() > 1_000_000).unwrap_or(true) {
                continue;
            }
            if !f(&p) {
                return;
            }
        }
    }
}

/// Needles for [`locate_sources`] from a stack trace: file names and line refs.
pub fn stack_needles(trace: &str, app_id: &str) -> Vec<String> {
    let mut v = vec![];
    for line in trace.lines() {
        let l = line.trim();
        // Android: at com.x.Foo.bar(Foo.kt:42)
        if l.starts_with("at ") && l.contains(app_id) {
            if let Some(file) = l.rsplit('(').next().and_then(|s| s.split(':').next()) {
                if file.contains('.') && !v.contains(&file.to_string()) {
                    v.push(file.to_string());
                }
            }
        }
    }
    v.truncate(5);
    v
}

pub fn write_files(dir: &Path, meta: &serde_json::Value, store: &FindingStore) -> anyhow::Result<()> {
    std::fs::write(dir.join("findings.json"), serde_json::to_vec_pretty(&serde_json::json!({ "run": meta, "findings": store.items }))?)?;
    std::fs::write(dir.join("findings.md"), render_markdown(meta, store))?;
    Ok(())
}

fn badge(f: &Finding) -> &'static str {
    match f.severity {
        Severity::Critical => "🟥 critical",
        Severity::High => "🟧 high",
        Severity::Medium => "🟨 medium",
        Severity::Low => "🟦 low",
        Severity::Info => "⬜ info",
    }
}

pub fn render_markdown(meta: &serde_json::Value, store: &FindingStore) -> String {
    let mut s = String::new();
    let g = |k: &str| meta.get(k).and_then(|v| v.as_str()).unwrap_or("-").to_string();
    let _ = writeln!(s, "# Test findings — {}\n", g("name"));
    let _ = writeln!(
        s,
        "| | |\n|---|---|\n| Feature | {} |\n| Status | **{}** |\n| Platform | {} |\n| Device | {} |\n| App | {} |\n| Started | {} |\n| Run folder | `{}` |\n",
        g("feature"),
        g("status").to_uppercase(),
        g("platform"),
        g("device"),
        g("app_id"),
        g("started_at"),
        g("dir")
    );

    let items = store.sorted();
    if items.is_empty() {
        let _ = writeln!(s, "✅ No issues found.");
        return s;
    }
    let client = items.iter().filter(|f| f.owner == Owner::Client).count();
    let backend = items.iter().filter(|f| f.owner == Owner::Backend).count();
    let _ = writeln!(
        s,
        "**{} issues** — {} client (fix prompts included), {} backend (request/response logs attached), {} unknown.\n",
        items.len(),
        client,
        backend,
        items.len() - client - backend
    );
    let _ = writeln!(s, "| ID | Severity | Category | Owner | Title |\n|---|---|---|---|---|");
    for f in &items {
        let owner = if f.owner == Owner::Backend { "**⚠ SERVER**" } else { f.owner.who() };
        let mut title = in_markdown(&f.title_on()).replace('|', "\\|");
        if f.regression {
            title.push_str(" 🆕 *regression*");
        }
        match f.verification.as_ref().map(|v| v.status.as_str()) {
            Some("verified") => title.push_str(" ✅ *fixed (verified)*"),
            Some("still_present") => title.push_str(" ❌ *still present after the fix*"),
            _ => {}
        }
        let _ = writeln!(s, "| {} | {} | {} | {} | {} |", f.id, badge(f), f.category.as_str(), owner, title);
    }
    s.push('\n');

    if backend > 0 {
        let _ = writeln!(s, "## ⚠ Backend issues (for the API team)\n");
        for f in items.iter().filter(|f| f.owner == Owner::Backend) {
            let _ = writeln!(s, "- **{}** {}", f.id, in_markdown(&f.title));
            if let Some(b) = &f.backend {
                let _ = writeln!(s, "  - `{} {}` → **{}** in {} ms", b.method, b.url, b.status, b.duration_ms);
                let _ = writeln!(
                    s,
                    "  - Logs: [`{}`]({}) · [`{}`]({}) · [`{}`]({})",
                    b.request_file, b.request_file, b.response_file, b.response_file, b.curl_file, b.curl_file
                );
            }
        }
        s.push('\n');
    }

    let _ = writeln!(s, "## Details\n");
    for f in &items {
        let _ = writeln!(s, "### {} · {}\n", f.id, in_markdown(&f.title));
        let _ = writeln!(
            s,
            "- **Severity:** {}  **Category:** {}  **Owner:** {}  **Source:** {}",
            f.severity.as_str(),
            f.category.as_str(),
            f.owner.who(),
            f.source
        );
        if let Some(x) = &f.feature {
            let _ = writeln!(s, "- **Feature:** {x}");
        }
        if let Some(x) = &f.flow {
            let _ = writeln!(s, "- **Flow:** {x}");
        }
        if let Some(x) = f.step {
            let _ = writeln!(s, "- **Step:** {x}");
        }
        if let Some(x) = &f.screen {
            let _ = writeln!(s, "- **Screen:** {x}");
        }
        if let Some(x) = &f.element {
            let _ = writeln!(s, "- **Element:** `{x}`");
        }
        if !f.related.is_empty() {
            let _ = writeln!(s, "- **Related:** {}", f.related.join(", "));
        }
        let _ = writeln!(s, "\n{}\n", in_markdown(f.description.trim()));
        if !f.repro.is_empty() {
            let _ = writeln!(s, "**Steps to reproduce**\n");
            for (i, r) in f.repro.iter().enumerate() {
                let _ = writeln!(s, "{}. {}", i + 1, plain_step(r));
            }
            s.push('\n');
        }
        for e in &f.evidence {
            if e.ends_with(".png") || e.ends_with(".jpg") {
                let _ = writeln!(s, "![{}]({})\n", e, e);
            } else {
                let _ = writeln!(s, "- Evidence: [`{e}`]({e})");
            }
        }
        if let Some(st) = &f.stack_trace {
            let _ = writeln!(s, "<details><summary>Stack trace</summary>\n\n```\n{}\n```\n</details>\n", crate::util::truncate(st, 3000));
        }
        if let Some(b) = &f.backend {
            let _ = writeln!(s, "**API call:** `{} {}` → {} ({} ms)\n", b.method, b.url, b.status, b.duration_ms);
            let _ = writeln!(
                s,
                "<details><summary>Request / response</summary>\n\n```http\n{}\n```\n\n```http\n{}\n```\n</details>\n",
                b.request_excerpt, b.response_excerpt
            );
        }
        if let Some(fp) = &f.fix_prompt {
            let file = f.fix_prompt_file.clone().unwrap_or_default();
            let _ = writeln!(
                s,
                "<details><summary>🤖 Fix prompt (paste into your coding agent) — <code>{file}</code></summary>\n\n```text\n{fp}\n```\n</details>\n"
            );
        }
    }
    s
}

/// The most points of one finding listed at the end of a run; `graphene results <id>` has them all.
const POINTS_SHOWN: usize = 10;

/// The findings at the end of a run, in plain words: by test, in the order the tests ran, the worst first in each,
/// with who can fix it and what it is made of (the places a screen differs from its design). `tests` are the names of
/// the tests that ran, in order. Empty when there are none.
pub fn by_test(findings: &[Finding], tests: &[String], p: Paint) -> String {
    if findings.is_empty() {
        return String::new();
    }
    // (The tests in the order they ran, then any other a finding names, then the findings of no test.)
    let mut order: Vec<Option<&str>> = vec![];
    for t in tests {
        if !order.contains(&Some(t.as_str())) {
            order.push(Some(t.as_str()));
        }
    }
    let mut by_step: Vec<&Finding> = findings.iter().collect();
    by_step.sort_by_key(|f| f.step.unwrap_or(usize::MAX));
    for f in by_step {
        if !order.contains(&f.flow.as_deref()) {
            order.push(f.flow.as_deref());
        }
    }
    if let Some(k) = order.iter().position(Option::is_none) {
        let none = order.remove(k);
        order.push(none);
    }
    let id_width = findings.iter().map(|f| f.id.chars().count()).max().unwrap_or(0);
    // (Columns: id, severity ("critical"), who can fix it ("unclear"), what it is.)
    let indent = " ".repeat(2 + id_width + 2 + 8 + 2 + 7 + 2);
    let mut out = p.strong("Findings") + "\n";
    for test in order {
        let mut fs: Vec<&Finding> = findings.iter().filter(|f| f.flow.as_deref() == test).collect();
        if fs.is_empty() {
            continue;
        }
        fs.sort_by_key(|f| (f.severity, f.id.clone()));
        let _ = writeln!(out, "\n{}", p.strong(test.unwrap_or("Not in one test")));
        for f in fs {
            let who = f.owner.who();
            let new = if f.regression { "  (new since the last run)" } else { "" };
            let severity = f.severity.as_str();
            let _ = writeln!(
                out,
                "  {}  {}  {}  {}{}",
                p.accent(&format!("{:<id_width$}", f.id)),
                p.as_a(term::severity(severity), &format!("{severity:<8}")),
                p.muted(&format!("{who:<7}")),
                f.title_on(),
                p.as_a(term::Role::Warn, new)
            );
            for point in f.points.iter().take(POINTS_SHOWN) {
                let _ = writeln!(out, "{indent}{} {point}", p.muted("-"));
            }
            if f.points.len() > POINTS_SHOWN {
                let more = format!("… and {} more: ", f.points.len() - POINTS_SHOWN);
                let _ = writeln!(out, "{indent}{}{}", p.muted(&more), p.accent(&format!("graphene results {}", f.id)));
            }
            match (&f.backend, &f.fix_prompt_file) {
                (Some(b), _) if f.owner == Owner::Backend => {
                    let _ = writeln!(out, "{indent}{}", p.muted(&format!("server logs: {}", b.request_file)));
                }
                (_, Some(file)) => {
                    let _ = writeln!(out, "{indent}{}", p.muted(&format!("fix prompt: {file}")));
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_finding_about_several_elements_keeps_each_from_being_reported_again() {
        use super::*;
        let mk = |key: &str| Finding {
            key: key.into(),
            ..Finding::new("Small touch targets", Severity::Low, Category::Accessibility, Owner::Client, "x")
        };
        let mut st = FindingStore::default();
        assert!(st.add(mk("small-target||Back\nsmall-target||Add")).is_some());
        assert!(st.seen("small-target||Add"));
        assert!(st.add(mk("small-target||Add")).is_none());
        assert!(FindingStore::from_items(st.items.clone()).seen("small-target||Back"));
        st.remove(|_| true);
        assert!(!st.seen("small-target||Back"));
    }

    #[test]
    fn a_missing_element_asks_whether_the_test_is_wrong_before_any_fix_of_the_app() {
        use super::*;
        let ctx = PromptContext { platform: "web", device: "Chrome", app_id: "http://localhost:3000", source_hits: vec![] };
        let err = "Step \"Tap \"Add to bag\"\" failed: \"Add to bag\" not found within 8000 ms. Did you mean \"Add to cart\"?";
        let missing = Finding::new("Step failed: Tap \"Add to bag\"", Severity::High, Category::Functional, Owner::Unknown, err);
        assert!(missing.missing_element());
        let p = fix_prompt(&missing, &ctx);
        assert!(p.contains("Decide first whether the test or the app is wrong"), "{p}");
        assert!(!p.contains("fix it so the described flow behaves"), "{p}");
        // A step that failed beside a failed API call keeps its owner and its usual task.
        let blamed = Finding { owner: Owner::Backend, ..missing.clone() };
        assert!(!blamed.missing_element());
        let other = Finding::new("Step failed: Tap \"Pay\"", Severity::High, Category::Functional, Owner::Client, "it crashed");
        assert!(fix_prompt(&other, &ctx).contains("Find the root cause in the client code"));
    }

    #[test]
    fn removed_findings_free_their_key_and_never_reuse_an_id() {
        let mk = |t: &str| Finding::new(t, Severity::High, Category::Functional, Owner::Client, "x");
        let mut st = FindingStore::default();
        assert_eq!(st.add(mk("Step failed: A")).as_deref(), Some("GF-001"));
        assert_eq!(st.add(mk("Step failed: B")).as_deref(), Some("GF-002"));
        st.remove(|f| f.title.ends_with(": A"));
        assert_eq!(st.add(mk("Step failed: C")).as_deref(), Some("GF-003"), "ids stay unique");
        assert!(st.add(mk("Step failed: A")).is_some(), "a removed issue can be recorded again");
    }

    use super::*;

    #[test]
    fn the_same_issue_matches_whatever_ids_and_numbers_it_carries() {
        let api = |id: &str| {
            Finding::new(
                format!("API reported a failure (200): POST /v1/pay/{id}: \"Limit\""),
                Severity::Medium,
                Category::Api,
                Owner::Backend,
                "x",
            )
        };
        assert_eq!(fingerprint(&api("Qx7rT2kLm9pZa4WbN8cVd3Ye")), fingerprint(&api("Hf2nKw8sJq5RtYzXmPbLuEcA")));
        assert_ne!(fingerprint(&api("Qx7rT2kLm9pZa4WbN8cVd3Ye")), fingerprint(&api("refund")));
        // Titles with plain numbers keep the fingerprint they had, so published issue ids do not change.
        let small = Finding::new("Small touch target: \"Help\" (30x20pt)", Severity::Low, Category::Accessibility, Owner::Client, "x");
        assert_eq!(fingerprint(&small), "accessibility||small touch target: \"help\" (#x#pt)");
    }

    #[test]
    fn dedup_and_ids() {
        let mut st = FindingStore::default();
        let f = Finding::new("Button too small", Severity::Low, Category::Accessibility, Owner::Client, "x");
        assert_eq!(st.add(f.clone()).as_deref(), Some("GF-001"));
        assert!(st.add(f).is_none());
        let g = Finding::new("500 on /login", Severity::High, Category::Api, Owner::Backend, "y");
        assert_eq!(st.add(g).as_deref(), Some("GF-002"));
        assert_eq!(st.sorted()[0].id, "GF-002");
    }

    #[test]
    fn needles_from_trace() {
        let t = "java.lang.NullPointerException\n\tat com.x.login.LoginViewModel.submit(LoginViewModel.kt:42)\n\tat android.os.Handler.dispatch(Handler.java:1)";
        assert_eq!(stack_needles(t, "com.x"), vec!["LoginViewModel.kt"]);
    }

    #[test]
    fn places_in_the_code_are_the_likely_ones_or_none() {
        let dir = std::env::temp_dir().join(format!("graphene-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let put = |p: &str, text: &str| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        for i in 0..9 {
            put(&format!("ui/Screen{i}.swift"), "// Back to the list\nbutton(\"Back\")");
        }
        put("cart/CartView.swift", "Text(\"Cart\")\nbutton(\"Back\")");
        put("Shop.xcframework/Shop.framework/arm64.abi.json", "{\"name\": \"Back\"}");
        put("ui/Background.swift", "let Backdrop = \"Backdrop\"\nlet coupon_field = 1");
        let look = |names: &[&str], texts: &[&str], near: &[&str]| {
            let l = |x: &[&str]| x.iter().map(|s| s.to_string()).collect();
            let hits = locate_sources(std::slice::from_ref(&dir), &Needles { names: l(names), texts: l(texts), near: l(near) });
            hits.iter().map(|h| h.rsplit(['/', '\\']).next().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(look(&[], &["Back"], &["Cart", "Cart opens"]), ["CartView.swift:2"], "the feature's, by the text itself");
        assert!(look(&[], &["Back"], &["Smoke test"]).is_empty(), "all over the code: it says nothing");
        assert_eq!(look(&[], &["Backdrop"], &[]), ["Background.swift:1"]);
        assert_eq!(look(&["coupon_field"], &[], &[]), ["Background.swift:2"]);
        assert_eq!(look(&["Screen3.swift"], &[], &[]), ["Screen3.swift"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_screen_that_is_not_the_designs_is_no_task_for_the_apps_code() {
        let ctx = PromptContext { platform: "ios", device: "iPhone", app_id: "com.example.shop", source_hits: vec![] };
        let err = format!("Step failed: {}: none of the frames is this screen", crate::session::NOT_THE_DESIGN);
        let p = fix_prompt(&Finding::new("Step failed: Verify", Severity::High, Category::Functional, Owner::Unknown, err), &ctx);
        assert!(p.contains("do not change its") && !p.contains("root cause in the client code"), "{p}");
    }

    #[test]
    fn the_end_of_a_run_lists_findings_by_test_in_plain_words() {
        let mk = |id: &str, flow: Option<&str>, step: usize, severity: Severity, owner: Owner, title: &str| Finding {
            id: id.into(),
            flow: flow.map(Into::into),
            step: Some(step),
            ..Finding::new(title, severity, Category::Ui, owner, "x")
        };
        let mut design =
            mk("GF-3", Some("Cart"), 9, Severity::Low, Owner::Client, "Differs in 12 places from the design \"Frame 7\" in Checkout");
        design.points = (1..=12).map(|k| format!("Text: app \"A{k}\", design \"B{k}\"")).collect();
        let mut api = mk("GF-2", Some("Cart"), 8, Severity::Medium, Owner::Backend, "API failure: POST /orders");
        api.backend = Some(BackendEvidence {
            method: "POST".into(),
            url: "/orders".into(),
            status: 500,
            duration_ms: 10,
            request_file: "api/GF-2/request.http".into(),
            response_file: String::new(),
            curl_file: String::new(),
            request_excerpt: String::new(),
            response_excerpt: String::new(),
        });
        let mut new = mk("GF-1", Some("Sign in"), 2, Severity::Critical, Owner::Unknown, "Step failed: Tap \"Go\"");
        new.regression = true;
        let slow = mk("GF-10", None, 1, Severity::Low, Owner::Client, "Slow app launch");
        // ("Cart" ran after "Sign in"; the findings come in any order.)
        let text = by_test(&[design, api, slow, new], &["Sign in".into(), "Cart".into(), "Sign in".into()], Paint::PLAIN);
        let lines: Vec<&str> = text.lines().collect();
        let point = |k: usize| format!("{}- Text: app \"A{k}\", design \"B{k}\"", " ".repeat(2 + 5 + 2 + 8 + 2 + 7 + 2));
        let mut want = vec![
            "Findings".to_string(),
            String::new(),
            "Sign in".into(),
            "  GF-1   critical  unclear  Step failed: Tap \"Go\"  (new since the last run)".into(),
            String::new(),
            "Cart".into(),
            "  GF-2   medium    server   API failure: POST /orders".into(),
            format!("{}server logs: api/GF-2/request.http", " ".repeat(28)),
            "  GF-3   low       app      Differs in 12 places from the design \"Frame 7\" in Checkout".into(),
        ];
        want.extend((1..=10).map(point));
        want.extend([
            format!("{}… and 2 more: graphene results GF-3", " ".repeat(28)),
            String::new(),
            "Not in one test".into(),
            "  GF-10  low       app      Slow app launch".into(),
        ]);
        assert_eq!(lines, want);
        assert_eq!(by_test(&[], &["Cart".into()], Paint::PLAIN), "", "nothing to list: nothing printed");
    }
}
