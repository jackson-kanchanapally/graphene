//! Where a test's expected result comes from. The app's code says what the app does, not what is right: a test written
//! from code that is wrong expects the wrong thing, and passes. So the rules of a feature are kept in plain words beside
//! its flows (`.graphene/features/<feature>.yaml`), a test names the ones it checks (`checks: [R1]`), and its result is
//! "not confirmed" until each of them comes from a requirement or was approved by a person (`graphene rules`).
//!
//! Nothing here runs while a step does: a test's rules are read once, when the test starts. No AI.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::coverage::{features_dir, plain};
use crate::flow::{self, TestCase, get_text};
use crate::session::RunData;
use crate::term::{self, Paint, Role};
use crate::{scenario, util};

/// What people approved, beside the lists. Written by `graphene rules`; the lists themselves stay as they were typed.
const APPROVED: &str = "approved.json";
/// Where a rule comes from when nobody but the code says so.
const FROM_CODE: &str = "code";

/// One rule of a feature, as it is in the feature's list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rule {
    pub id: String,
    pub text: String,
    /// "Requirements, page 4". Empty or `code`: somebody has to approve it.
    pub source: String,
    /// Tests that check it, for those that cannot name it themselves (Maestro flows).
    pub tests: Vec<String>,
}

impl Rule {
    /// Does a requirement say it, not only the app?
    fn required(&self) -> bool {
        !["", FROM_CODE, "thecode", "sourcecode", "appcode", "theapp", "app", "screen", "thescreen", "unknown", "none"]
            .contains(&plain(&self.source).as_str())
    }
}

/// What a test's expected result rests on, kept with its result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Basis {
    pub confirmed: bool,
    /// `R1: A cart holds at most 10 of one item`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
    /// Why it is not confirmed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

const NO_RULE: &str = "it names no rule";

impl Basis {
    /// Rules are a choice: a test that names none is not one with something wrong.
    pub fn ruled(&self) -> bool {
        self.why != NO_RULE
    }

    /// For the reports: "Confirmed (R1: …)", "Not confirmed: …", "No rule".
    pub fn text(&self) -> String {
        if !self.ruled() {
            return "No rule".into();
        }
        let mut s = if self.confirmed { "Confirmed".to_string() } else { format!("Not confirmed: {}", self.why) };
        for r in &self.rules {
            let _ = write!(s, "\n{r}");
        }
        s
    }
}

/// A person's yes to a rule, with what its tests checked then.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Approval {
    rule: String,
    on: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tests: BTreeMap<String, Vec<String>>,
    /// The rule was corrected, and these tests still checked the old one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    outdated: BTreeMap<String, Vec<String>>,
}

/// By the feature file's name, then by the rule's id.
type Approvals = BTreeMap<String, BTreeMap<String, Approval>>;

/// A saved test, as far as rules go.
#[derive(Debug, Clone, Default)]
struct Test {
    stem: String,
    id: String,
    name: String,
    feature: String,
    tags: Vec<String>,
    expected: String,
    /// The rules it says it checks.
    names: Vec<String>,
    /// Its checks as they are written (a `${VAR}` stays one: no value of it is kept).
    checks: Vec<String>,
}

impl Test {
    fn read(path: &Path) -> Test {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if path.extension().is_some_and(|x| x == "md" || x == "txt") {
            let (name, feature, case, body) = scenario::meta(&text);
            // Written as a flow has them, so that they are put in words alike (`"Paid" is shown`).
            let as_in_a_flow = |c: scenario::Clause| match &c.action {
                Some(flow::Action::AssertVisible { target, .. }) => {
                    format!("assert_visible: {}", serde_json::to_string(&crate::record::selector_value(target)).unwrap_or_default())
                }
                Some(flow::Action::AssertNotVisible { target, .. }) => {
                    format!("assert_not_visible: {}", serde_json::to_string(&crate::record::selector_value(target)).unwrap_or_default())
                }
                _ => c.text,
            };
            let checks = scenario::compile(&body).clauses.into_iter().filter(|c| c.action.as_ref().is_some_and(is_check)).map(as_in_a_flow);
            return Test {
                stem,
                id: case.id.unwrap_or_default(),
                name: name.unwrap_or_default(),
                feature: feature.unwrap_or_default(),
                expected: case.expected.unwrap_or_default(),
                names: case.checks,
                checks: checks.collect(),
                ..Default::default()
            };
        }
        let docs = documents(&text);
        let head = docs.first().cloned().unwrap_or(Value::Null);
        let field = |k: &[&str]| get_text(&head, k).unwrap_or_default();
        let mut checks = vec![];
        for d in &docs {
            checks_in(d, path, 0, &mut checks);
        }
        Test {
            stem,
            id: field(&["id", "test_case_id", "test_case"]),
            name: field(&["name"]),
            feature: field(&["feature", "module"]),
            tags: flow::get(&head, "tags").map(list_of).unwrap_or_default(),
            expected: field(&["expected", "expected_result", "expected_results"]),
            names: named_rules(&head),
            checks,
        }
    }

    fn is(&self, name: &str) -> bool {
        let n = plain(name.trim_end_matches(".yaml").trim_end_matches(".yml").trim_end_matches(".md").trim_end_matches(".txt"));
        !n.is_empty() && (n == plain(&self.stem) || n == plain(&self.id) || n == plain(&self.name))
    }

    fn of_feature(&self, f: &str) -> bool {
        plain(&self.feature) == plain(f) || self.tags.iter().any(|t| plain(t) == plain(f))
    }
}

fn is_check(a: &flow::Action) -> bool {
    use flow::Action::*;
    matches!(a, AssertVisible { .. } | AssertNotVisible { .. } | ExpectApi { .. } | WaitFor { .. } | SameScreenshot { .. } | MatchDesign(_))
}

fn documents(text: &str) -> Vec<Value> {
    serde_yaml::Deserializer::from_str(text).map_while(|d| <Value as Deserialize>::deserialize(d).ok()).collect()
}

/// `[R1, R2]`, `R1` or `R1, R2`.
fn list_of(v: &Value) -> Vec<String> {
    let one = |v: &Value| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()));
    let all: Vec<String> = match v {
        Value::Sequence(l) => l.iter().filter_map(one).collect(),
        v => one(v).map(|s| s.split(',').map(str::to_string).collect()).unwrap_or_default(),
    };
    all.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// The rules a flow's header names: `checks: [R1]` (or `rules:`).
pub fn named_rules(head: &Value) -> Vec<String> {
    ["checks", "rules"].iter().find_map(|k| flow::get(head, k)).map(list_of).unwrap_or_default()
}

/// The steps of a flow that check something, also in its blocks and the flows it runs. Not the optional ones, which
/// never fail, nor the general ones (`check_ui`).
fn checks_in(v: &Value, file: &Path, depth: usize, out: &mut Vec<String>) {
    let list = match v {
        Value::Sequence(l) => l,
        Value::Mapping(m) => {
            for k in ["steps", "else", "commands", "finally"] {
                if let Some(x) = m.get(Value::String(k.into())) {
                    checks_in(x, file, depth, out);
                }
            }
            return;
        }
        _ => return,
    };
    for step in list {
        let Value::Mapping(m) = step else { continue };
        let Some((k, val)) = m.iter().next() else { continue };
        let key = plain(k.as_str().unwrap_or_default());
        let optional = [step, val].iter().any(|x| flow::get_bool(x, "optional") == Some(true));
        let general = key.contains("uiissues") || key.contains("withai");
        let checks = key.starts_with("assert")
            || key.starts_with("expect")
            || ["see", "dontsee", "verify", "waitfor", "waituntilvisible", "extendedwaituntil", "comparescreenshot"]
                .contains(&key.as_str());
        if checks && !general && !optional {
            out.push(format!("{}: {}", k.as_str().unwrap_or_default(), serde_json::to_string(val).unwrap_or_default()));
        }
        if matches!(key.as_str(), "run" | "runflow") && depth < 8 {
            let other = val.as_str().map(str::to_string).or_else(|| flow::get_str(val, "file"));
            if let Some(p) = other.and_then(|f| Some(file.parent()?.join(f))) {
                for d in documents(&std::fs::read_to_string(&p).unwrap_or_default()) {
                    checks_in(&d, &p, depth + 1, out);
                }
            }
        }
        checks_in(val, file, depth, out);
    }
}

/// The `rules:` of a feature's list.
pub fn parse(v: &Value) -> Result<Vec<Rule>> {
    let Some(list) = v.get("rules").filter(|r| !r.is_null()) else { return Ok(vec![]) };
    let list = list.as_sequence().context("`rules:` is a list (`- id: R1`, `  rule: \"A cart holds at most 10 of one item\"`)")?;
    let mut out: Vec<Rule> = vec![];
    for (i, r) in list.iter().enumerate() {
        let field = |k: &[&str]| get_text(r, k).unwrap_or_default();
        let rule = Rule {
            id: field(&["id"]),
            text: field(&["rule", "text"]),
            source: field(&["source"]),
            tests: r.get("tests").or_else(|| r.get("test")).map(list_of).unwrap_or_default(),
        };
        if rule.id.is_empty() || rule.text.is_empty() {
            bail!("rule {} needs an id and its words: `- id: R{}` and below it `  rule: \"…\"`", i + 1, i + 1);
        }
        if out.iter().any(|o| plain(&o.id) == plain(&rule.id)) {
            bail!("two rules have the id {}", rule.id);
        }
        out.push(rule);
    }
    Ok(out)
}

/// The lists with their rules, and what was approved.
#[derive(Default)]
pub struct Book {
    features: Vec<Feature>,
    approved: Approvals,
    /// Lists that cannot be read, with what is wrong.
    broken: Vec<(String, String)>,
}

struct Feature {
    file: PathBuf,
    stem: String,
    name: String,
    rules: Vec<Rule>,
}

fn approved_file(cfg: &Config) -> PathBuf {
    features_dir(cfg).join(APPROVED)
}

fn read_approved(cfg: &Config) -> Result<Approvals> {
    let p = approved_file(cfg);
    match std::fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} cannot be read", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Approvals::default()),
        Err(e) => Err(e).with_context(|| p.display().to_string()),
    }
}

impl Book {
    pub fn load(cfg: &Config) -> Book {
        let mut book = Book::default();
        let mut files: Vec<PathBuf> = std::fs::read_dir(features_dir(cfg)).into_iter().flatten().flatten().map(|e| e.path()).collect();
        files.retain(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml"));
        files.sort();
        for file in files {
            let stem = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let read = || -> Result<(String, Vec<Rule>)> {
                let v: Value = serde_yaml::from_str(&std::fs::read_to_string(&file)?)?;
                Ok((flow::get_str(&v, "feature").unwrap_or_else(|| stem.clone()), parse(&v)?))
            };
            match read() {
                Ok((name, rules)) => book.features.push(Feature { stem, name, rules, file }),
                Err(e) => book.broken.push((stem, format!("{e:#}"))),
            }
        }
        match read_approved(cfg) {
            Ok(a) => book.approved = a,
            // (Then nothing counts as approved.)
            Err(e) => book.broken.push((APPROVED.into(), format!("{e:#}"))),
        }
        book
    }

    /// The rules `t` checks: the ones it names in its feature's list, and those that name it. With the names there is
    /// no rule for.
    fn rules_of<'a>(&'a self, t: &Test) -> (Vec<(&'a Feature, &'a Rule)>, Vec<String>) {
        let mut out: Vec<(&Feature, &Rule)> = vec![];
        for f in &self.features {
            let mine = t.of_feature(&f.name) || t.of_feature(&f.stem);
            for r in &f.rules {
                if mine && t.names.iter().any(|n| plain(n) == plain(&r.id)) || r.tests.iter().any(|n| t.is(n)) {
                    out.push((f, r));
                }
            }
        }
        let missing = t.names.iter().filter(|n| !out.iter().any(|(_, r)| plain(&r.id) == plain(n))).cloned().collect();
        (out, missing)
    }

    /// Why a rule does not stand on its own yet.
    fn open(&self, f: &Feature, r: &Rule) -> Option<String> {
        match self.approved.get(&f.stem).and_then(|a| a.get(&r.id)) {
            Some(a) if same(&a.rule, &r.text) => None,
            Some(_) => Some(format!("{} changed after it was approved", r.id)),
            None if r.required() => None,
            None => Some(format!("{} comes from the app's code and nobody approved it", r.id)),
        }
    }

    fn basis(&self, t: &Test) -> Basis {
        let (rules, missing) = self.rules_of(t);
        let mut why: Vec<String> = missing.iter().map(|m| format!("there is no rule {m} in the feature's list")).collect();
        if rules.is_empty() && missing.is_empty() {
            why.push(NO_RULE.into());
        }
        for (f, r) in &rules {
            why.extend(self.open(f, r));
            let Some(a) = self.approved.get(&f.stem).and_then(|a| a.get(&r.id)) else { continue };
            if a.outdated.get(&t.stem) == Some(&t.checks) {
                why.push(format!("{} was corrected, and the test still checks what it did before", r.id));
            } else if a.tests.get(&t.stem).is_some_and(|c| *c != t.checks) {
                why.push(format!("its checks changed after {} was approved", r.id));
            }
        }
        if !rules.is_empty() && t.checks.is_empty() {
            why.push("it has no step that checks anything".into());
        }
        // (A list with a mistake in it: its rules look missing.)
        if !why.is_empty() {
            why.extend(self.broken.iter().filter(|(s, _)| s == APPROVED || t.of_feature(s)).map(|(s, e)| format!("{s}: {e}")));
        }
        Basis {
            confirmed: why.is_empty(),
            rules: rules.iter().map(|(_, r)| format!("{}: {}", r.id, r.text)).collect(),
            why: why.join("; "),
        }
    }
}

/// The same words, spaces aside.
fn same(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// What the expected result of the test in `path` rests on, as it is now.
pub fn basis(cfg: &Config, path: &Path, feature: Option<&str>) -> Basis {
    let mut t = Test::read(path);
    if t.feature.is_empty() {
        t.feature = feature.unwrap_or_default().into();
    }
    Book::load(cfg).basis(&t)
}

/// A rule with its tests, for `graphene rules` and `graphene coverage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleState {
    pub feature: String,
    pub id: String,
    pub rule: String,
    pub source: String,
    pub confirmed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Unruled {
    pub test: String,
    pub feature: String,
    pub expected: String,
}

/// Every rule of `feature` (None: of all), and its tests that have none.
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub rules: Vec<RuleState>,
    pub without_rule: Vec<Unruled>,
    /// Lists that cannot be read.
    pub broken: Vec<String>,
}

fn tests(cfg: &Config) -> Vec<Test> {
    let dir = cfg.resolve(&cfg.flows.dir);
    if dir.exists() { flow::collect_files(&[dir]).iter().map(|p| Test::read(p)).collect() } else { vec![] }
}

fn overview_of(book: &Book, tests: &[Test], feature: Option<&str>) -> Overview {
    let wanted = |name: &str, stem: &str| feature.is_none_or(|f| plain(f) == plain(name) || plain(f) == plain(stem));
    let mut rules = vec![];
    for f in book.features.iter().filter(|f| wanted(&f.name, &f.stem)) {
        for r in &f.rules {
            let of: Vec<&Test> = tests.iter().filter(|t| book.rules_of(t).0.iter().any(|(_, x)| std::ptr::eq(*x, r))).collect();
            let mut why: Vec<String> = book.open(f, r).into_iter().collect();
            if let Some(a) = book.approved.get(&f.stem).and_then(|a| a.get(&r.id)).filter(|_| why.is_empty()) {
                for t in &of {
                    if a.outdated.get(&t.stem) == Some(&t.checks) {
                        why.push(format!("corrected, and {} still checks what it did before", t.stem));
                    } else if a.tests.get(&t.stem).is_some_and(|c| *c != t.checks) {
                        why.push(format!("the checks of {} changed after it was approved", t.stem));
                    }
                }
            }
            rules.push(RuleState {
                feature: f.name.clone(),
                id: r.id.clone(),
                rule: r.text.clone(),
                source: if r.source.is_empty() { FROM_CODE.into() } else { r.source.clone() },
                confirmed: why.is_empty(),
                why: why.join("; "),
                tests: of.iter().map(|t| t.stem.clone()).collect(),
            });
        }
    }
    let name = feature.map(|f| book.features.iter().find(|x| wanted(&x.name, &x.stem)).map_or(f, |x| x.name.as_str()));
    let without = tests.iter().filter(|t| name.is_none_or(|n| t.of_feature(n)) && book.rules_of(t).0.is_empty());
    Overview {
        rules,
        without_rule: without.map(|t| Unruled { test: t.stem.clone(), feature: t.feature.clone(), expected: expectation(t) }).collect(),
        broken: book.broken.iter().map(|(s, e)| format!("{s}: {e}")).collect(),
    }
}

pub fn overview(cfg: &Config, feature: Option<&str>) -> Overview {
    overview_of(&Book::load(cfg), &tests(cfg), feature)
}

/// What a test expects, in words: its `expected`, else its checks.
fn expectation(t: &Test) -> String {
    if !t.expected.is_empty() {
        return t.expected.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let mut words: Vec<String> = t.checks.iter().map(|c| in_words(c)).collect();
    let more = words.len().saturating_sub(6);
    words.truncate(6);
    if more > 0 {
        words.push(format!("and {more} more"));
    }
    words.join(", ")
}

/// A check as a person says it: `assert_visible: "Paid"` is `"Paid" is shown`. One with more to it stays as it is.
fn in_words(check: &str) -> String {
    let Some((key, val)) = check.split_once(": ") else { return check.into() };
    let v: serde_json::Value = serde_json::from_str(val).unwrap_or_default();
    let of = |k: &str| v.get(k).and_then(|x| x.as_str());
    // (What does not change the meaning: how long to wait.)
    let only = |k: &str| v.as_object().is_some_and(|m| m.keys().all(|x| x == k || x == "timeout"));
    let what = match (v.as_str(), of("text"), of("contains")) {
        (Some(t), _, _) => format!("\"{t}\""),
        (_, Some(t), _) if only("text") => format!("\"{t}\""),
        (_, _, Some(t)) if only("contains") => format!("a text with \"{t}\""),
        _ => return check.into(),
    };
    match plain(key).as_str() {
        "assertvisible" | "assert" | "see" | "expectvisible" | "verify" | "waitfor" | "waituntilvisible" => format!("{what} is shown"),
        "assertnotvisible" | "dontsee" | "expectnotvisible" => format!("{what} is not shown"),
        _ => check.into(),
    }
}

/// The rules as a list, the same in a terminal and for an agent.
pub fn list(rules: &[RuleState], p: Paint) -> String {
    let mut s = String::new();
    let mut feature = "";
    let several = rules.iter().any(|r| r.feature != rules[0].feature);
    for r in rules {
        if several && feature != r.feature {
            let _ = writeln!(s, "{}", p.strong(&r.feature));
            feature = &r.feature;
        }
        let (sign, role) = if r.confirmed { ("✓", Role::Pass) } else { ("?", Role::Warn) };
        let _ = writeln!(s, "  {} {}  {}", p.as_a(role, sign), p.accent(&r.id), r.rule);
        let state = if r.confirmed { p.muted("confirmed") } else { p.as_a(role, &format!("NOT CONFIRMED: {}", r.why)) };
        let of = if r.tests.is_empty() {
            p.as_a(Role::Warn, "NO TEST checks it")
        } else {
            p.muted(&format!("checked by {}", r.tests.join(", ")))
        };
        let _ = writeln!(s, "       {state}{}{of}", p.muted(&format!(" · source: {} · ", r.source)));
    }
    s
}

impl Overview {
    pub fn text(&self, p: Paint) -> String {
        let mut s = list(&self.rules, p);
        if self.rules.is_empty() {
            s.push_str("There are no rules yet: nothing says what is right, apart from the app itself.\n");
        }
        if !self.without_rule.is_empty() {
            let _ = writeln!(s, "\n{} without a rule (what they expect is not confirmed):", count(self.without_rule.len(), "test"));
            for u in &self.without_rule {
                let _ = writeln!(s, "  {}  {}{}", p.accent(&u.test), p.muted("expects: "), util::short(&u.expected, 110));
            }
        }
        for b in &self.broken {
            let _ = writeln!(s, "\nCannot be read: {b}");
        }
        s
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

// ---- A run's results ----

/// `--require-confirmed`: a run with a test that is not confirmed does not count as passed.
static REQUIRED: AtomicBool = AtomicBool::new(false);

pub fn require() {
    REQUIRED.store(true, Ordering::Relaxed);
}

/// Each test of the run once, with its last result.
fn last(data: &RunData) -> Vec<(&str, bool, &Basis)> {
    let runs = &data.meta.flow_runs;
    let again = |i: usize| runs[i + 1..].iter().any(|r| r.file == runs[i].file && r.variant == runs[i].variant);
    let tests = runs.iter().enumerate().filter(|(i, _)| !again(*i));
    tests.filter_map(|(_, r)| Some((r.name.as_str(), r.passed, r.case.basis.as_ref()?))).collect()
}

/// The exit code of a run, with `--require-confirmed` in mind.
pub fn exit_code(data: &RunData, code: i32) -> i32 {
    let open = REQUIRED.load(Ordering::Relaxed) && last(data).iter().any(|(_, _, b)| !b.confirmed);
    if open && code == 0 { 1 } else { code }
}

/// The run's feature, when it is about one: ` "Cart"`.
fn feature_in(data: &RunData) -> String {
    let features: std::collections::BTreeSet<&str> =
        data.steps.iter().filter_map(|s| s.feature.as_deref()).filter(|f| !f.is_empty()).collect();
    features.first().filter(|_| features.len() == 1).map(|f| format!(" \"{f}\"")).unwrap_or_default()
}

/// For the end of a run. Where no test names a rule, one line says that there could be some; else `details`.
pub fn summary(data: &RunData) -> Option<String> {
    details(data).or_else(|| {
        let passed = last(data).iter().filter(|x| x.1 && !x.2.ruled()).count();
        let one = feature_in(data);
        (passed > 0)
            .then(|| format!("{} passed without a rule that says what is right (optional: graphene rules{one})", count(passed, "test")))
    })
}

/// How many of the tests that passed expect something nobody confirmed. None when all are confirmed, or when the run
/// has no rules at all and none are asked for.
pub fn details(data: &RunData) -> Option<String> {
    let all = last(data);
    let passed = all.iter().filter(|x| x.1).count();
    let open: Vec<_> = all.iter().filter(|x| !x.2.confirmed).collect();
    if open.is_empty() || !REQUIRED.load(Ordering::Relaxed) && !all.iter().any(|x| x.2.ruled()) {
        return None;
    }
    let of_passed = open.iter().filter(|x| x.1).count();
    let mut s = match (passed, of_passed) {
        (_, 0) => format!(
            "{} that failed not confirmed: nobody has said that what they expect is right, so the test may be wrong.\n",
            count(open.len(), "test")
        ),
        (p, n) => {
            let which = if p == 1 {
                "and it is".into()
            } else if p == n {
                "none of them confirmed".into()
            } else {
                format!("{n} of them")
            };
            let not = if p > 1 && p == n { "" } else { " not confirmed" };
            let them = if p == 1 { "it expects" } else { "they expect" };
            format!(
                "{} passed, {which}{not}: nobody has said that what {them} is right, so a mistake in the app's code can pass.\n",
                count(p, "test")
            )
        }
    };
    let (none, named): (Vec<_>, Vec<_>) = open.iter().copied().partition(|x| x.2.why == NO_RULE);
    for (n, _, b) in named.iter().take(6) {
        let _ = writeln!(s, "  - {n}: {}", b.why);
    }
    if named.len() > 6 {
        let _ = writeln!(s, "  - and {} more", named.len() - 6);
    }
    if !none.is_empty() {
        let _ = writeln!(s, "  - {} no rule", if none.len() == 1 { "1 test names".into() } else { format!("{} tests name", none.len()) });
    }
    if REQUIRED.load(Ordering::Relaxed) {
        s.push_str("  This run does not count as passed (--require-confirmed).\n");
    }
    let _ = write!(s, "  See and approve the rules: graphene rules{}", feature_in(data));
    Some(s)
}

/// The same for the analysis of a run, which an AI may read.
pub fn section(data: &RunData) -> String {
    let Some(s) = details(data) else { return String::new() };
    format!(
        "\n## Not confirmed\n\n{s}\n\nSay this when you report. A rule is confirmed by a requirement or by a person in a terminal, never by you and \
         never because the code says so.\n"
    )
}

/// Put what the test rests on into its test case.
pub fn note(cfg: &Config, path: &Path, feature: Option<&str>, case: &mut TestCase) {
    case.basis = Some(basis(cfg, path, feature));
}

// ---- Writing: drafts, approvals, corrections ----

fn feature_of<'a>(book: &'a Book, asked: &str) -> Option<&'a Feature> {
    book.features.iter().find(|f| plain(&f.name) == plain(asked) || plain(&f.stem) == plain(asked))
}

fn quoted(t: &str) -> String {
    serde_json::to_string(t).unwrap_or_default()
}

/// A word or two as they are where YAML reads them the same, else in quotes.
fn bare(t: &str) -> String {
    let simple = t.chars().all(|c| c.is_alphanumeric() || " ._-/".contains(c));
    let same = simple && serde_yaml::from_str::<Value>(t).is_ok_and(|v| v.as_str() == Some(t));
    if same { t.into() } else { quoted(t) }
}

/// `text` (a feature's list) with `new` rules added. The rest of it stays as it was typed.
fn with_rules(text: &str, new: &[Rule]) -> Result<String> {
    let before = parse(&serde_yaml::from_str(text)?)?;
    let lines: Vec<&str> = text.lines().collect();
    let head = lines.iter().position(|l| l.trim_end() == "rules:" || l.starts_with("rules:") && l[6..].trim_start().starts_with('#'));
    let entry = |pad: &str| -> String {
        let one = |r: &Rule| {
            format!(
                "{pad}- id: {}\n{pad}  rule: {}\n{pad}  source: {}\n{pad}  tests: [{}]\n",
                r.id,
                quoted(&r.text),
                bare(&r.source),
                r.tests.iter().map(|t| bare(t)).collect::<Vec<_>>().join(", ")
            )
        };
        new.iter().map(one).collect()
    };
    let mut out = String::new();
    match head {
        Some(h) => {
            // The block ends before the next line that starts at the margin (a `- ` there is still an entry).
            let inside = |l: &str| l.starts_with([' ', '\t', '-']);
            let last =
                (h + 1..lines.len()).take_while(|i| inside(lines[*i]) || lines[*i].trim().is_empty()).filter(|i| inside(lines[*i])).last();
            let first = lines[h + 1..].iter().find(|l| l.trim_start().starts_with("- "));
            let pad = first.map_or("  ".to_string(), |l| l[..l.len() - l.trim_start().len()].to_string());
            let at = last.unwrap_or(h);
            for l in &lines[..=at] {
                let _ = writeln!(out, "{l}");
            }
            out.push_str(&entry(&pad));
            for l in &lines[at + 1..] {
                let _ = writeln!(out, "{l}");
            }
        }
        None => {
            out = format!("{}\n{RULES_HEAD}rules:\n{}", text.trim_end(), entry("  "));
        }
    }
    let after = serde_yaml::from_str(&out).map_err(anyhow::Error::from).and_then(|v| parse(&v));
    if after.ok() != Some(before.iter().chain(new).cloned().collect()) {
        bail!("the list is written in a way graphene cannot add to: add the rules by hand, under `rules:`");
    }
    Ok(out)
}

const RULES_HEAD: &str = "\n# What is right, in plain words. `source: code` means only the app says so: correct it, or say where it is written\n\
                          # down (`source: Requirements, page 4`), or approve it with `graphene rules`. A test names its rules: `checks: [R1]`.\n";

/// `text` with the words of rule number `n` replaced, the rest as it was typed.
fn with_words(text: &str, n: usize, words: &str) -> Result<String> {
    let mut want = parse(&serde_yaml::from_str(text)?)?;
    let old = std::mem::replace(&mut want.get_mut(n).context("the rule is gone")?.text, words.to_string());
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let t = t.strip_prefix("- ").map_or(t, str::trim_start);
        let Some(key) = ["rule:", "text:"].into_iter().find(|k| t.starts_with(k)) else { continue };
        let v: Option<Value> = serde_yaml::from_str(t[key.len()..].trim()).ok();
        if v.and_then(|v| v.as_str().map(|s| same(s, &old))) != Some(true) {
            continue;
        }
        let new = format!("{}{key} {}", &l[..l.len() - t.len()], quoted(words));
        let out: String = lines.iter().enumerate().map(|(j, l)| format!("{}\n", if i == j { &new } else { *l })).collect();
        if serde_yaml::from_str(&out).map_err(anyhow::Error::from).and_then(|v| parse(&v)).ok().as_ref() == Some(&want) {
            return Ok(out);
        }
    }
    bail!("graphene cannot change this rule in its file: correct it by hand")
}

/// Write what the feature's tests without a rule expect as rules `source: code`, for a person to correct or approve.
/// Returns the file and how many were added.
pub fn draft(cfg: &Config, feature: &str) -> Result<(PathBuf, usize)> {
    let (book, tests) = (Book::load(cfg), tests(cfg));
    if let Some((s, e)) = book.broken.iter().find(|(s, _)| plain(s) == plain(feature)) {
        bail!("{s}: {e}");
    }
    let found = feature_of(&book, feature);
    let name = found.map(|f| f.name.clone()).or_else(|| tests.iter().find(|t| t.of_feature(feature)).map(|t| t.feature.clone()));
    let name = name.filter(|n| !n.is_empty()).with_context(|| format!("there are no tests of \"{feature}\" and no list of it"))?;
    let have = found.map(|f| f.rules.clone()).unwrap_or_default();
    let mut next = highest(&have);
    let mut new: Vec<Rule> = vec![];
    for t in tests.iter().filter(|t| t.of_feature(&name) && t.names.is_empty() && book.rules_of(t).0.is_empty()) {
        let text = expectation(t);
        if text.is_empty() {
            continue;
        }
        match new.iter_mut().find(|r| same(&r.text, &text)) {
            Some(r) => r.tests.push(t.stem.clone()),
            None => {
                next += 1;
                new.push(Rule { id: format!("R{next}"), text, source: FROM_CODE.into(), tests: vec![t.stem.clone()] });
            }
        }
    }
    let file = write_rules(cfg, found, &name, &new)?;
    Ok((file, new.len()))
}

/// The highest number in the ids `R1`, `R2`…
fn highest(rules: &[Rule]) -> usize {
    let number = |r: &Rule| r.id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0);
    rules.iter().map(number).max().unwrap_or(0)
}

/// Add rules to the feature's list, or start one. Returns the file.
fn write_rules(cfg: &Config, found: Option<&Feature>, name: &str, new: &[Rule]) -> Result<PathBuf> {
    let file = found.map(|f| f.file.clone()).unwrap_or_else(|| features_dir(cfg).join(format!("{}.yaml", util::slug(name))));
    if new.is_empty() {
        return Ok(file);
    }
    let text = match found {
        Some(f) => std::fs::read_to_string(&f.file)?,
        None if file.exists() => bail!("there is a file already: {}", file.display()),
        None => format!("feature: {}\n", quoted(name)),
    };
    let text = with_rules(&text, new)?;
    cfg.ensure_workspace();
    std::fs::create_dir_all(features_dir(cfg))?;
    std::fs::write(&file, text)?;
    Ok(file)
}

/// Where a rule comes from that somebody typed in a terminal.
const TYPED: &str = "a person";

/// A new rule in somebody's own words (`graphene rules "Cart" --add "…"`). Typed in a terminal (`person`) it is that
/// person's word, so it is approved, and they are asked which test checks it. From an agent or a script it is `code`
/// unless it says where the rule is written.
pub fn add(
    cfg: &Config,
    feature: &str,
    words: &str,
    source: Option<&str>,
    person: Option<&mut dyn BufRead>,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() || plain(feature).is_empty() {
        bail!("say what is right: graphene rules \"Cart\" --add \"A cart holds at most 10 of one item\"");
    }
    let (book, tests) = (Book::load(cfg), tests(cfg));
    if let Some((s, e)) = book.broken.iter().find(|(s, _)| s == APPROVED || plain(s) == plain(feature)) {
        bail!("{s}: {e}");
    }
    let found = feature_of(&book, feature);
    if let Some(r) = found.and_then(|f| f.rules.iter().find(|r| same(&r.text.to_lowercase(), &words.to_lowercase()))) {
        bail!("that rule is there already: {}", r.id);
    }
    let mut known: Vec<&str> = book.features.iter().map(|f| f.name.as_str()).chain(tests.iter().map(|t| t.feature.as_str())).collect();
    known.retain(|f| !f.is_empty());
    known.sort_by_key(|f| plain(f));
    known.dedup_by_key(|f| plain(f));
    let written = found.map(|f| f.name.as_str()).or_else(|| known.iter().copied().find(|f| plain(f) == plain(feature)));
    let name = written.unwrap_or(feature.trim()).to_string();
    let mut tests_of_it = vec![];
    let typed = person.is_some();
    if let Some(input) = person {
        let mut ask = |out: &mut dyn std::io::Write, what: &str| -> Result<String> {
            write!(out, "{}", term::out().prompt(what))?;
            out.flush()?;
            let mut l = String::new();
            input.read_line(&mut l)?;
            Ok(l.trim().to_lowercase())
        };
        // (More often a name that is misspelt than a new feature.)
        if written.is_none() && !known.is_empty() {
            let a =
                ask(out, &format!("There is no feature \"{name}\" yet. There are: {}.\nStart a new one? [y]es, [n]o: ", known.join(", ")))?;
            if !matches!(a.as_str(), "y" | "yes") {
                bail!("nothing was added");
            }
        }
        let mine: Vec<&Test> = tests.iter().filter(|t| t.of_feature(&name)).collect();
        if !mine.is_empty() {
            writeln!(out, "The tests of {name}, and what each expects:")?;
            for (i, t) in mine.iter().enumerate() {
                writeln!(out, "  {:>2}  {}: {}", i + 1, t.stem, util::short(&expectation(t), 110))?;
            }
        }
        while !mine.is_empty() {
            let a = ask(out, "Which of them checks exactly this rule? Numbers (1,3), or Enter for none yet: ")?;
            let parts = || a.split([',', ' ']).filter(|p| !p.is_empty());
            let picked: Vec<&&Test> = parts().filter_map(|p| mine.get(p.parse::<usize>().ok()?.checked_sub(1)?)).collect();
            if picked.len() == parts().count() {
                tests_of_it = picked.iter().map(|t| t.stem.clone()).collect();
                tests_of_it.dedup();
                break;
            }
        }
    }
    let id = format!("R{}", highest(found.map_or(&[][..], |f| &f.rules)) + 1);
    let source = source.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(if typed { TYPED } else { FROM_CODE });
    let rule = Rule { id: id.clone(), text: words.clone(), source: source.into(), tests: tests_of_it.clone() };
    let file = write_rules(cfg, found, &name, std::slice::from_ref(&rule))?;
    if typed {
        approve(cfg, &name, &id)?;
    }
    writeln!(out, "Added to {name}: {id}  {words}")?;
    if !typed && !rule.required() {
        writeln!(out, "It is not confirmed: say where it is written (--source), or approve it in a terminal: graphene rules \"{name}\"")?;
    }
    if tests_of_it.is_empty() {
        writeln!(
            out,
            "No test checks it yet. Ask your AI agent: \"write a graphene test for rule {id} of {name}\", or write one and put `checks: [{id}]` in it."
        )?;
    } else {
        writeln!(out, "Checked by {}", tests_of_it.join(", "))?;
    }
    writeln!(out, "Kept in {}", file.display())?;
    Ok(())
}

fn keep(cfg: &Config, stem: &str, id: &str, a: Approval) -> Result<()> {
    let mut all = read_approved(cfg)?;
    all.entry(stem.into()).or_default().insert(id.into(), a);
    std::fs::write(approved_file(cfg), serde_json::to_vec_pretty(&all)?)?;
    Ok(())
}

/// A person says the rule is right, and with it what its tests check now.
fn approve(cfg: &Config, feature: &str, id: &str) -> Result<()> {
    let (book, tests) = (Book::load(cfg), tests(cfg));
    let f = feature_of(&book, feature).context("the feature has no list")?;
    let r = f.rules.iter().find(|r| plain(&r.id) == plain(id)).with_context(|| format!("there is no rule {id} of {}", f.name))?;
    let now = checks_of(&book, &tests, r);
    keep(cfg, &f.stem, &r.id, Approval { rule: r.text.clone(), on: today(), tests: now, ..Default::default() })
}

/// A person says what is right instead. The tests checked the old words, so they stay not confirmed until they change.
fn correct(cfg: &Config, feature: &str, id: &str, words: &str) -> Result<()> {
    let (book, tests) = (Book::load(cfg), tests(cfg));
    let f = feature_of(&book, feature).context("the feature has no list")?;
    let n = f.rules.iter().position(|r| plain(&r.id) == plain(id)).with_context(|| format!("there is no rule {id} of {}", f.name))?;
    let old = checks_of(&book, &tests, &f.rules[n]);
    let text = with_words(&std::fs::read_to_string(&f.file)?, n, words)?;
    std::fs::write(&f.file, text)?;
    keep(cfg, &f.stem, &f.rules[n].id, Approval { rule: words.into(), on: today(), outdated: old, ..Default::default() })
}

fn checks_of(book: &Book, tests: &[Test], r: &Rule) -> BTreeMap<String, Vec<String>> {
    let of = tests.iter().filter(|t| book.rules_of(t).0.iter().any(|(_, x)| std::ptr::eq(*x, r)));
    of.map(|t| (t.stem.clone(), t.checks.clone())).collect()
}

fn today() -> String {
    util::now_rfc3339().chars().take(10).collect()
}

/// Approve the named rules (or `all`) of a feature at once.
pub fn approve_named(cfg: &Config, feature: &str, ids: &[String]) -> Result<usize> {
    let all = overview(cfg, Some(feature)).rules;
    let picked: Vec<String> = if ids.iter().any(|i| i.eq_ignore_ascii_case("all")) {
        all.iter().filter(|r| !r.confirmed).map(|r| r.id.clone()).collect()
    } else {
        ids.iter().map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).collect()
    };
    // (None is approved when one of them is misspelt.)
    if let Some(i) = picked.iter().find(|i| !all.iter().any(|r| plain(&r.id) == plain(i))) {
        bail!("there is no rule {i} of {feature}");
    }
    for id in &picked {
        approve(cfg, feature, id)?;
    }
    Ok(picked.len())
}

/// Go through the rules of a feature that are not confirmed, one by one, with the person at the terminal.
pub fn review(cfg: &Config, feature: &str, input: &mut dyn BufRead, out: &mut dyn std::io::Write) -> Result<()> {
    let open: Vec<RuleState> = overview(cfg, Some(feature)).rules.into_iter().filter(|r| !r.confirmed).collect();
    let tests = tests(cfg);
    let mut line = |out: &mut dyn std::io::Write, ask: &str| -> Result<Option<String>> {
        write!(out, "{}", term::out().prompt(ask))?;
        out.flush()?;
        let mut l = String::new();
        Ok((input.read_line(&mut l)? > 0).then(|| l.trim().to_string()))
    };
    for (i, r) in open.iter().enumerate() {
        let p = term::out();
        writeln!(out, "\n{}  {}: {}", p.muted(&format!("{} of {}", i + 1, open.len())), p.accent(&r.id), p.strong(&r.rule))?;
        writeln!(out, "  {}", p.as_a(Role::Warn, &r.why))?;
        for t in tests.iter().filter(|t| r.tests.contains(&t.stem)) {
            writeln!(out, "  {} checks:", t.stem)?;
            for c in &t.checks {
                writeln!(out, "    {}", util::short(&in_words(c), 110))?;
            }
        }
        loop {
            let Some(a) = line(out, "Is the rule right? [a]pprove, [c]orrect, [s]kip, [q]uit: ")? else { return Ok(()) };
            match a.to_lowercase().as_str() {
                "a" | "approve" | "y" | "yes" => approve(cfg, feature, &r.id)?,
                "c" | "correct" => {
                    let Some(words) = line(out, "What is right: ")? else { return Ok(()) };
                    if words.is_empty() {
                        continue;
                    }
                    correct(cfg, feature, &r.id, &words)?;
                    if !r.tests.is_empty() {
                        writeln!(out, "Corrected. Change what {} checks: until then it is not confirmed.", r.tests.join(", "))?;
                    }
                }
                "s" | "skip" | "" => {}
                "q" | "quit" => return Ok(()),
                _ => continue,
            }
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, list: &str, flows: &[(&str, &str)]) -> Config {
        let root = std::env::temp_dir().join(format!("graphene-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".graphene/flows")).unwrap();
        std::fs::create_dir_all(root.join(".graphene/features")).unwrap();
        if !list.is_empty() {
            std::fs::write(root.join(".graphene/features/cart.yaml"), list).unwrap();
        }
        for (f, text) in flows {
            std::fs::write(root.join(".graphene/flows").join(f), text).unwrap();
        }
        Config { root: root.canonicalize().unwrap(), ..Default::default() }
    }

    fn flow_file(cfg: &Config, f: &str) -> PathBuf {
        cfg.root.join(".graphene/flows").join(f)
    }

    fn now(cfg: &Config, f: &str) -> Basis {
        basis(cfg, &flow_file(cfg, f), None)
    }

    const LIST: &str = "feature: Cart\n# mine\nrules:\n  - id: R1\n    rule: \"A cart holds at most 10 of one item\"\n    source: Requirements, page 4\n  - id: R2\n    rule: Delivery is free above $50   # ask Sam\n    source: code\n\nflows:\n  - Add a product\n";
    const MAX: &str = "name: Most of one item\nfeature: Cart\nchecks: [R1]\nsteps:\n  - launch\n  - assert_visible: \"10\"\n";
    const FREE: &str =
        "name: Free delivery\nfeature: Cart\nchecks: R2\nsteps:\n  - launch\n  - tap: Cart\n  - assert_visible: Free delivery\n";

    #[test]
    fn only_a_requirement_or_a_person_confirms() {
        let cfg = project(
            "basis",
            LIST,
            &[
                ("max.yaml", MAX),
                ("free.yaml", FREE),
                ("plain.yaml", "name: Open\nfeature: Cart\nsteps:\n  - launch\n  - assert_visible: Cart\n"),
                ("odd.yaml", "name: Odd\nfeature: Cart\nchecks: [R9]\nsteps:\n  - assert_visible: Cart\n"),
                (
                    "empty.yaml",
                    "name: Looks at nothing\nfeature: Cart\nchecks: [R1]\nsteps:\n  - launch\n  - assert_visible: { text: A, optional: true }\n  - check_ui\n",
                ),
                ("other.yaml", "name: Other feature\nfeature: Login\nchecks: [R1]\nsteps:\n  - assert_visible: Cart\n"),
                ("said.md", "# Said\nFeature: Cart\nChecks: R1\n1. Open the app\n2. Verify \"10\" is shown\n"),
            ],
        );
        assert_eq!(
            now(&cfg, "max.yaml"),
            Basis { confirmed: true, rules: vec!["R1: A cart holds at most 10 of one item".into()], why: "".into() }
        );
        assert!(now(&cfg, "said.md").confirmed, "{:?}", now(&cfg, "said.md"));
        assert_eq!(now(&cfg, "free.yaml").why, "R2 comes from the app's code and nobody approved it");
        assert_eq!(now(&cfg, "plain.yaml").why, NO_RULE);
        assert_eq!(now(&cfg, "odd.yaml").why, "there is no rule R9 in the feature's list");
        assert_eq!(now(&cfg, "empty.yaml").why, "it has no step that checks anything");
        assert!(!now(&cfg, "other.yaml").confirmed, "the rules of one feature are not those of another");
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn an_approval_holds_until_the_rule_or_the_checks_change() {
        let cfg = project("approve", LIST, &[("free.yaml", FREE)]);
        assert!(approve_named(&cfg, "cart", &["R2".into(), "R7".into()]).is_err());
        assert!(!now(&cfg, "free.yaml").confirmed, "none is approved when one is misspelt");
        assert_eq!(approve_named(&cfg, "cart", &["r2".into()]).unwrap(), 1);
        assert!(now(&cfg, "free.yaml").confirmed);
        // A renamed button, a step more: the same checks.
        std::fs::write(flow_file(&cfg, "free.yaml"), FREE.replace("tap: Cart", "tap: Basket\n  - back")).unwrap();
        assert!(now(&cfg, "free.yaml").confirmed);
        std::fs::write(flow_file(&cfg, "free.yaml"), FREE.replace("assert_visible: Free", "assert_visible: No free")).unwrap();
        assert_eq!(now(&cfg, "free.yaml").why, "its checks changed after R2 was approved");
        std::fs::write(flow_file(&cfg, "free.yaml"), FREE).unwrap();
        assert!(now(&cfg, "free.yaml").confirmed);
        std::fs::write(features_dir(&cfg).join("cart.yaml"), LIST.replace("$50", "$80")).unwrap();
        assert_eq!(now(&cfg, "free.yaml").why, "R2 changed after it was approved");
        // A file of approvals that cannot be read approves nothing, and is not written over.
        std::fs::write(approved_file(&cfg), "{").unwrap();
        assert!(!now(&cfg, "free.yaml").confirmed);
        assert!(approve_named(&cfg, "cart", &["R2".into()]).is_err());
        assert_eq!(std::fs::read_to_string(approved_file(&cfg)).unwrap(), "{");
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn a_person_goes_through_the_rules() {
        let cfg = project("review", LIST, &[("max.yaml", MAX), ("free.yaml", FREE)]);
        let mut out = vec![];
        review(&cfg, "Cart", &mut "what\nc\nDelivery is free from $80\n".as_bytes(), &mut out).unwrap();
        let said = String::from_utf8(out).unwrap();
        assert!(said.contains("1 of 1  R2: Delivery is free above $50") && said.contains("\"Free delivery\" is shown"), "{said}");
        let list = std::fs::read_to_string(features_dir(&cfg).join("cart.yaml")).unwrap();
        assert!(list.contains("    rule: \"Delivery is free from $80\"\n") && list.contains("# mine") && !list.contains("$50"), "{list}");
        // The test was written for the old rule.
        assert_eq!(now(&cfg, "free.yaml").why, "R2 was corrected, and the test still checks what it did before");
        std::fs::write(flow_file(&cfg, "free.yaml"), format!("{FREE}  - assert_visible: $80\n")).unwrap();
        assert!(now(&cfg, "free.yaml").confirmed, "{:?}", now(&cfg, "free.yaml"));
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn writes_what_tests_expect_as_rules_to_approve() {
        let pay = "appId: com.example.shop\n---\n- launchApp\n- assertVisible: Paid\n";
        let add = "name: Add\nfeature: Cart\nexpected: The total is $12\nsteps:\n  - assert_visible: $12\n";
        let cfg = project("draft", LIST, &[("max.yaml", MAX), ("add.yaml", add), ("pay.yaml", pay)]);
        let (file, n) = draft(&cfg, "cart").unwrap();
        assert_eq!(n, 1);
        let list = std::fs::read_to_string(&file).unwrap();
        assert!(list.contains("  - id: R3\n    rule: \"The total is $12\"\n    source: code\n    tests: [add]\n\nflows:"), "{list}");
        assert!(list.contains("# ask Sam"));
        assert_eq!(now(&cfg, "add.yaml").why, "R3 comes from the app's code and nobody approved it");
        assert_eq!(draft(&cfg, "cart").unwrap().1, 0, "each test once");
        // A Maestro flow cannot name a rule; the rule names it.
        std::fs::write(&file, list.replace("[add]", "[add, pay]")).unwrap();
        assert_eq!(approve_named(&cfg, "cart", &["all".into()]).unwrap(), 2);
        assert!(now(&cfg, "pay.yaml").confirmed, "{:?}", now(&cfg, "pay.yaml"));
        let all = overview(&cfg, Some("cart"));
        assert!(all.rules.iter().all(|r| r.confirmed) && all.without_rule.is_empty(), "{}", all.text(Paint::PLAIN));
        let _ = std::fs::remove_dir_all(&cfg.root);

        // Without a list there is one after.
        let cfg = project("new", "", &[("add.yaml", add)]);
        let (file, n) = draft(&cfg, "cart").unwrap();
        assert_eq!((file.file_name().unwrap().to_str(), n), (Some("cart.yaml"), 1));
        assert_eq!(overview(&cfg, Some("Cart")).rules[0].tests, ["add"]);
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn a_run_says_what_is_not_confirmed() {
        let run = |file: &str, passed, why: &str| crate::session::FlowRun {
            name: file.into(),
            file: file.into(),
            passed,
            case: TestCase { basis: Some(Basis { confirmed: why.is_empty(), rules: vec![], why: why.into() }), ..Default::default() },
            ..Default::default()
        };
        let data = |l| RunData { meta: crate::session::RunMeta { flow_runs: l, ..Default::default() }, steps: vec![], findings: vec![] };
        assert_eq!(summary(&data(vec![run("a", true, "")])), None);
        // (A retried test counts once, with its last result.)
        let d = data(vec![
            run("a", true, ""),
            run("b", false, NO_RULE),
            run("b", true, NO_RULE),
            run("c", true, "R2 changed"),
            run("d", false, NO_RULE),
        ]);
        let s = summary(&d).unwrap();
        assert!(s.starts_with("3 tests passed, 2 of them not confirmed: "), "{s}");
        assert!(s.contains("  - c: R2 changed\n  - 2 tests name no rule\n"), "{s}");
        assert_eq!(exit_code(&d, 0), 0, "only with --require-confirmed");
        // A project without rules is told in one line, and its reports say nothing about them.
        let none = data(vec![run("a", true, NO_RULE), run("b", true, NO_RULE), run("c", false, NO_RULE)]);
        assert_eq!(summary(&none).unwrap(), "2 tests passed without a rule that says what is right (optional: graphene rules)");
        assert!(details(&none).is_none() && section(&none).is_empty());
        assert_eq!(summary(&data(vec![run("c", false, NO_RULE)])), None);
    }

    #[test]
    fn a_person_types_a_rule() {
        let cfg = project("add", LIST, &[("max.yaml", MAX), ("free.yaml", FREE)]);
        let typed = |feature: &str, words: &str, answers: &str| {
            let mut out = vec![];
            let r = add(&cfg, feature, words, None, Some(&mut answers.as_bytes()), &mut out);
            (r.map_err(|e| e.to_string()), String::from_utf8(out).unwrap())
        };
        // The tests are listed, and an answer that is none of them is asked again.
        let (r, said) = typed("cart", "Delivery costs:  $5, \"or\" less", "7\n1\n");
        assert!(r.is_ok() && said.contains("   1  free: \"Free delivery\" is shown"), "{r:?} {said}");
        assert!(said.contains("Added to Cart: R3  Delivery costs: $5, \"or\" less\n") && said.contains("Checked by free\n"), "{said}");
        let list = std::fs::read_to_string(features_dir(&cfg).join("cart.yaml")).unwrap();
        assert!(list.contains("    source: a person\n    tests: [free]\n\nflows:") && list.contains("# ask Sam"), "{list}");
        let rule = |id: &str| overview(&cfg, None).rules.into_iter().find(|r| r.id == id).unwrap();
        assert!(rule("R3").confirmed, "{:?}", rule("R3"));
        // Not twice, not for a feature that is only misspelt, not without words.
        assert_eq!(typed("cart", "delivery costs: $5, \"or\" LESS", "").0.unwrap_err(), "that rule is there already: R3");
        assert_eq!(typed("Crat", "Something", "n\n").0.unwrap_err(), "nothing was added");
        assert!(typed("cart", "  ", "").0.is_err());
        // No test yet: the rule is kept, and said to be open.
        let (r, said) = typed("cart", "A cart is kept for 30 days", "\n");
        assert!(r.is_ok() && said.contains("No test checks it yet"), "{said}");
        assert!(rule("R4").tests.is_empty());
        assert!(typed("Gift cards", "A card is valid for a year", "y\n").0.is_ok());
        assert!(features_dir(&cfg).join("gift-cards.yaml").is_file());

        // What an agent or a script adds is not a person's word.
        let mut out = vec![];
        add(&cfg, "cart", "Coupons add up", None, None, &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("It is not confirmed"));
        assert!(!rule("R5").confirmed);
        add(&cfg, "cart", "Coupons expire", Some("Requirements, page 9"), None, &mut vec![]).unwrap();
        assert!(rule("R6").confirmed);
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn checks_read_as_sentences() {
        assert_eq!(in_words("assert_visible: \"Paid: $5\""), "\"Paid: $5\" is shown");
        assert_eq!(in_words("assertNotVisible: {\"text\":\"Error\",\"timeout\":\"5s\"}"), "\"Error\" is not shown");
        assert_eq!(in_words("see: {\"contains\":\"Thanks\"}"), "a text with \"Thanks\" is shown");
        let other = "expect_api: {\"status\":200,\"url\":\"/pay\"}";
        assert_eq!(in_words(other), other);
        assert_eq!(in_words("Verify \"10\" is shown"), "Verify \"10\" is shown");
    }

    #[test]
    fn mistakes_in_a_list_are_named() {
        let read = |t: &str| parse(&serde_yaml::from_str(t).unwrap()).map_err(|e| e.to_string());
        assert!(read("rules:\n  - A cart holds 10").unwrap_err().starts_with("rule 1 needs an id"));
        assert_eq!(read("rules:\n  - { id: R1, rule: a }\n  - { id: r1, rule: b }").unwrap_err(), "two rules have the id r1");
        assert_eq!(read("flows: []").unwrap(), []);
        let r = |s: &str| Rule { source: s.into(), ..Default::default() }.required();
        assert!(r("Requirements, page 4") && r("SHOP-12") && !r("code") && !r("the code") && !r(""));
    }

    #[test]
    fn checks_are_found_in_blocks_and_without_their_values() {
        let cfg = project(
            "checks",
            "",
            &[
                (
                    "a.yaml",
                    "steps:\n  - if:\n      visible: X\n      steps:\n        - see: Shown\n  - repeat:\n      times: 2\n      steps:\n        - assert_visible: \"${APP_NAME}\"\n  - run: b.yaml\n  - expect_api: { url: /pay, status: 200 }\n",
                ),
                ("b.yaml", "steps:\n  - assert_not_visible: Error\n"),
            ],
        );
        let t = Test::read(&flow_file(&cfg, "a.yaml"));
        assert_eq!(
            t.checks,
            [
                "see: \"Shown\"",
                "assert_visible: \"${APP_NAME}\"",
                "assert_not_visible: \"Error\"",
                "expect_api: {\"url\":\"/pay\",\"status\":200}"
            ]
        );
        let _ = std::fs::remove_dir_all(&cfg.root);
    }
}
