//! What of a feature is tested, and what is not. "Test the cart" means every flow of the cart: the ones without a
//! test are named, never passed over in silence. Without AI, from
//!
//! - the list of the feature's flows, `.graphene/features/<feature>.yaml`, when there is one (else its saved tests),
//! - the buttons and fields that were on screen while the feature was tested and that no test ever touched,
//! - the buttons in the app's own code for the feature that no test ever got to see (a screen or a state, such as a
//!   paused subscription, that is never reached).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::config::Config;
use crate::flow::{self, Saved};
use crate::session::{FlowRun, RunData, StepRecord};
use crate::{rules, ui, util};

/// Where the lists of a feature's flows are, beside the saved tests.
const FEATURES: &str = "features";
/// How many runs back a test's last result is looked for.
const MAX_RUNS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Passed,
    Failed,
    /// There is a test, and no run of it.
    NotRun,
    NoTest,
    /// Left out on purpose, with a reason.
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowState {
    pub flow: String,
    pub state: State,
    /// The tests for it (file names).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// Controls no test touched, by the step after which they were on screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Untouched {
    pub after: String,
    pub controls: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Coverage {
    /// None for the whole app.
    pub feature: Option<String>,
    /// The file that lists the feature's flows, when there is one.
    pub checklist: Option<PathBuf>,
    pub flows: Vec<FlowState>,
    /// On screen while the feature was tested, and never used.
    pub untouched: Vec<Untouched>,
    /// Buttons in the feature's code that were never on screen, with the file they are in.
    pub never_seen: Vec<(String, String)>,
    /// The feature's rules, with the tests that check them (see rules.rs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<rules::RuleState>,
}

/// A flow in the list of a feature's flows.
#[derive(Debug, Clone, Default, PartialEq)]
struct Wanted {
    name: String,
    tests: Vec<String>,
    skip: Option<String>,
    note: String,
}

/// Letters and digits only, in lower case.
pub fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn words(s: &str) -> Vec<String> {
    const SMALL: &[&str] = &["a", "an", "the", "to", "of", "and", "or", "with", "from", "in", "on", "for", "by", "as", "is", "it", "its"];
    let all = s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase);
    all.filter(|w| !SMALL.contains(&w.as_str())).collect()
}

/// "remove" and "removes", "payment" and "payments": the same word.
fn same_word(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short == long || short.chars().count() >= 4 && long.starts_with(short) && long.chars().count() - short.chars().count() <= 3
}

/// A label as it is compared: numbers open, spaces and case aside.
fn shape(label: &str) -> String {
    let mut out = String::new();
    for c in ui::fold_ws(label).trim_end_matches(['…', '.']).chars() {
        match c {
            c if c.is_ascii_digit() || c == '#' => {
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

/// A way out, a key, an element without a name or only a number: nothing of the feature's own.
fn says_nothing(label: &str) -> bool {
    const OUT: &[&str] = &[
        "back",
        "backbutton",
        "navigateup",
        "close",
        "closebutton",
        "dismiss",
        "dismisspopup",
        "cancel",
        "done",
        "ok",
        "okay",
        "gotit",
        "button",
        "textfield",
        "securetextfield",
        "textview",
        "edittext",
        "imageview",
        "imagebutton",
        "image",
        "link",
        "switch",
        "checkbox",
        "radiobutton",
        "cell",
        "other",
        "view",
        "viewgroup",
        "framelayout",
        "linearlayout",
        "combobox",
        "option",
        "pickerfield",
        "slider",
        "popupbutton",
        "menubutton",
        "searchfield",
        "togglebutton",
        "spinner",
        "none",
        "dismisscontextmenu",
        "textarea",
        "statictext",
        "scrollview",
        "constraintlayout",
        "relativelayout",
        "composeview",
        "webview",
        "segmentedcontrol",
        "tab",
        "menu",
    ];
    let p = plain(label);
    // (With two numbers and more it is a row of data: "Order 12, 3 May".)
    p.chars().filter(|c| c.is_alphabetic()).count() < 2 || OUT.contains(&p.as_str()) || shape(label).matches('#').count() > 1
}

/// Is the label on the screen (`control`) what a step touched? A row holds its value too: "Cart, 2 items" is "Cart".
fn is_touched(control: &str, touched: &BTreeSet<String>) -> bool {
    touched.contains(control)
        || touched.iter().any(|t| {
            let (short, long) = if t.len() <= control.len() { (t.as_str(), control) } else { (control, t.as_str()) };
            // (Long labels are cut short, one sooner than the other.)
            short.chars().count() >= 3
                && long.strip_prefix(short).is_some_and(|rest| {
                    short.chars().count() >= 25 || rest.starts_with([',', '\n', ':', '•', '(', '·']) || rest.starts_with(" (")
                })
        })
}

pub fn features_dir(cfg: &Config) -> PathBuf {
    crate::map::dir(cfg).join(FEATURES)
}

/// The list of the feature's flows, wherever it is named: by the file or by its `feature:`.
fn checklist(cfg: &Config, feature: &str) -> anyhow::Result<Option<(PathBuf, String, Vec<Wanted>)>> {
    let Ok(rd) = std::fs::read_dir(features_dir(cfg)) else { return Ok(None) };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml"));
    files.sort();
    for p in files {
        let text = std::fs::read_to_string(&p)?;
        let named = p.file_stem().is_some_and(|s| plain(&s.to_string_lossy()) == plain(feature));
        match parse_checklist(&text) {
            Ok((name, list)) if named || plain(&name) == plain(feature) => {
                return Ok(Some((p, if name.is_empty() { feature.to_string() } else { name }, list)));
            }
            Err(e) if named => return Err(e.context(format!("in {}", p.display()))),
            _ => {}
        }
    }
    Ok(None)
}

/// The order to run `files` in: the tests of a feature as its list has them (when `listed`), and every test after the ones
/// it `needs`. The rest stays as it is.
pub fn in_order(cfg: &Config, files: Vec<PathBuf>, listed: bool) -> anyhow::Result<Vec<PathBuf>> {
    let mut tests: Vec<Saved> = files.into_iter().map(crate::flow::read_saved).collect();
    let mut features: Vec<String> = tests.iter().filter(|t| listed && !t.feature.is_empty()).map(|t| t.feature.clone()).collect();
    features.sort();
    features.dedup();
    for feature in features {
        let Some((_, _, list)) = checklist(cfg, &feature)? else { continue };
        // (They take each other's places: those of other features stay where they are.)
        let places: Vec<usize> = (0..tests.len()).filter(|i| tests[*i].feature == feature).collect();
        let mut own: Vec<Saved> = places.iter().map(|i| tests[*i].clone()).collect();
        own.sort_by_key(|t| list.iter().position(|w| w.tested_by(t, &feature)).unwrap_or(usize::MAX));
        places.into_iter().zip(own).for_each(|(i, t)| tests[i] = t);
    }
    if tests.iter().all(|t| t.needs.is_empty()) {
        return Ok(tests.into_iter().map(|t| t.path).collect());
    }
    let all = crate::flow::saved(&cfg.resolve(&cfg.flows.dir));
    fn put(i: usize, tests: &[Saved], all: &[Saved], open: &mut Vec<usize>, out: &mut Vec<usize>) -> anyhow::Result<()> {
        if out.contains(&i) {
            return Ok(());
        }
        let t = &tests[i];
        if open.contains(&i) {
            let round: Vec<&str> = open.iter().map(|i| tests[*i].stem.as_str()).collect();
            anyhow::bail!("these tests need each other, so none can be first: {}", round.join(", "));
        }
        open.push(i);
        for n in &t.needs {
            match tests.iter().position(|x| x.is(n)) {
                Some(first) => put(first, tests, all, open, out)?,
                None if all.iter().any(|x| x.is(n)) => {}
                None => anyhow::bail!("{} needs \"{n}\", and there is no such test", t.path.display()),
            }
        }
        open.pop();
        out.push(i);
        Ok(())
    }
    let (mut open, mut out) = (vec![], vec![]);
    for i in 0..tests.len() {
        put(i, &tests, &all, &mut open, &mut out)?;
    }
    Ok(out.into_iter().map(|i| tests[i].path.clone()).collect())
}

fn parse_checklist(text: &str) -> anyhow::Result<(String, Vec<Wanted>)> {
    use anyhow::Context;
    let v: serde_yaml::Value = serde_yaml::from_str(text)?;
    // (A file with only the rules of a feature says nothing about its flows.)
    let ruled = !rules::parse(&v)?.is_empty();
    let list = match v.get("flows").and_then(|f| f.as_sequence()) {
        None if ruled => &vec![],
        l => l.context("a list of `flows:` is needed (`- Add a product`)")?,
    };
    let mut out = vec![];
    for (i, f) in list.iter().enumerate() {
        let get = |k: &str| f.get(k).and_then(|x| x.as_str()).map(str::to_string);
        let tests = match f.get("tests").or_else(|| f.get("test")) {
            Some(serde_yaml::Value::Sequence(l)) => l.iter().filter_map(|t| t.as_str().map(str::to_string)).collect(),
            Some(serde_yaml::Value::String(t)) => vec![t.clone()],
            _ => vec![],
        };
        let name = f.as_str().map(str::to_string).or_else(|| get("name"));
        let name = name.with_context(|| format!("flow {} has no name: write `- Add a product`, or `- name: Add a product`", i + 1))?;
        out.push(Wanted { name, tests, skip: get("skip"), note: get("note").unwrap_or_default() });
    }
    Ok((v.get("feature").and_then(|x| x.as_str()).unwrap_or_default().to_string(), out))
}

impl Wanted {
    /// Is `t` a test of this flow? The ones it names; else one whose name says it all ("Remove a product" for "Cart:
    /// remove a product and undo").
    fn tested_by(&self, t: &Saved, feature: &str) -> bool {
        if !self.tests.is_empty() {
            return self.tests.iter().any(|w| {
                let w = plain(w.trim_end_matches(".yaml").trim_end_matches(".yml"));
                w == plain(&t.stem) || w == plain(&t.id) || w == plain(&t.name)
            });
        }
        let of_feature = words(feature);
        let mut mine = words(&self.name);
        if mine.iter().any(|w| !of_feature.contains(w)) {
            mine.retain(|w| !of_feature.contains(w));
        }
        let theirs: Vec<String> = words(&t.name).into_iter().chain(words(&t.stem)).collect();
        !mine.is_empty() && mine.iter().all(|w| theirs.iter().any(|x| same_word(w, x)))
    }
}

/// What the last runs of one test did: its newest result, and the steps of the newest run that passed (or of the
/// newest, when none has) on each platform.
#[derive(Default)]
struct Last {
    passed: Option<bool>,
    steps: BTreeMap<String, (bool, Vec<StepRecord>)>,
}

fn steps_of(data: &RunData, r: &FlowRun) -> Vec<StepRecord> {
    data.steps.iter().filter(|s| (r.first_step..=r.last_step).contains(&s.index)).cloned().collect()
}

/// The newest runs of each saved test, by its file.
fn last_runs(cfg: &Config) -> BTreeMap<PathBuf, Last> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(cfg.output_root())
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.join("run.json").is_file()).collect())
        .unwrap_or_default();
    dirs.retain(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')));
    dirs.sort();
    let mut out: BTreeMap<PathBuf, Last> = BTreeMap::new();
    for dir in dirs.iter().rev().take(MAX_RUNS) {
        let Ok(data) = RunData::load(dir) else { continue };
        // (A device's part of a run is in the combined one.)
        if data.meta.part {
            continue;
        }
        // (The last attempt of a flow is the one that counts.)
        for r in data.meta.flow_runs.iter().rev() {
            let last = out.entry(real(Path::new(&r.file))).or_default();
            last.passed.get_or_insert(r.passed);
            match last.steps.get(&data.meta.platform) {
                Some((true, _)) => {}
                Some((false, _)) if !r.passed => {}
                _ => {
                    last.steps.insert(data.meta.platform.clone(), (r.passed, steps_of(&data, r)));
                }
            }
        }
    }
    out
}

fn real(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// The texts a step names: `Verify "Total" is visible`, `Tap text="Pay"`.
fn quoted(action: &str) -> impl Iterator<Item = &str> {
    action.split('"').skip(1).step_by(2)
}

/// What was seen and used while some tests ran.
#[derive(Default)]
struct Seen {
    /// Each control by its shape: as it was written, and the step after which it was first there.
    controls: BTreeMap<String, (String, String)>,
    touched: BTreeSet<String>,
    /// Texts the tests checked or used, beside the controls.
    named: BTreeSet<String>,
}

impl Seen {
    fn add(&mut self, steps: &[StepRecord]) {
        // The step that opened what is on screen now.
        let mut opened = String::from("opening the app");
        for s in steps {
            if s.status != crate::session::StepStatus::Passed {
                continue;
            }
            self.named.extend(quoted(&s.action).map(shape));
            self.touched.extend(s.touched.iter().map(|t| shape(t)));
            // (Runs of an older graphene say it only in words.)
            if s.touched.is_empty() && ["Tap", "Long", "Type"].iter().any(|w| s.action.starts_with(w)) {
                let what = if s.action.starts_with("Type") { quoted(&s.action).last() } else { quoted(&s.action).next() };
                self.touched.extend(what.map(shape));
            }
            if !["Verify", "Scroll", "Wait", "Check", "Swipe"].iter().any(|w| s.action.starts_with(w)) {
                opened = s.action.clone();
            }
            for c in &s.controls {
                self.controls.entry(shape(c)).or_insert_with(|| (c.clone(), opened.clone()));
            }
        }
    }
}

/// Rows and chips that are one thing over and over ("Add Tea", "Add Coffee", "Add Milk"): one touched stands for all.
fn alike(controls: &mut Vec<String>, seen: &Seen) {
    let family = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w.len() > 1).then(|| (w[0].to_lowercase(), w[w.len() - 1].to_lowercase()))
    };
    let mut first: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut last: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for (c, _) in seen.controls.values() {
        if let Some((a, b)) = family(c) {
            first.entry(a).or_default().insert(c);
            last.entry(b).or_default().insert(c);
        }
    }
    let mut said: BTreeSet<String> = BTreeSet::new();
    controls.retain_mut(|c| {
        let Some((a, b)) = family(c) else { return true };
        let (many, what, key) = match (&first[&a], &last[&b]) {
            (l, _) if l.len() >= 4 => {
                (l, format!("{} … ({} of them)", c.split_whitespace().next().unwrap_or_default(), l.len()), format!("^{a}"))
            }
            (_, l) if l.len() >= 4 => {
                (l, format!("… {} ({} of them)", c.split_whitespace().last().unwrap_or_default(), l.len()), format!("{b}$"))
            }
            _ => return true,
        };
        if many.iter().any(|m| is_touched(&shape(m), &seen.touched)) || !said.insert(key) {
            return false;
        }
        *c = what;
        true
    });
}

/// The flows of one feature: those of its list, then the tests that are of none of them.
fn flows_of(tests: &[Saved], runs: &BTreeMap<PathBuf, Last>, name: &str, list: &[Wanted], mine: &dyn Fn(&Saved) -> bool) -> Vec<FlowState> {
    let state = |t: &Saved| match runs.get(&real(&t.path)).and_then(|l| l.passed) {
        Some(true) => State::Passed,
        Some(false) => State::Failed,
        None => State::NotRun,
    };
    let title = |t: &Saved| if t.name.is_empty() { t.stem.clone() } else { t.name.clone() };
    let mut flows = vec![];
    let mut counted: BTreeSet<&Path> = BTreeSet::new();
    for w in list {
        let of: Vec<&Saved> = tests.iter().filter(|t| !w.tests.is_empty() || mine(t)).filter(|t| w.tested_by(t, name)).collect();
        counted.extend(of.iter().map(|t| t.path.as_path()));
        let states: Vec<State> = of.iter().map(|t| state(t)).collect();
        // (One failing test of a flow is a flow that fails.)
        let order = [State::Failed, State::NotRun, State::Passed];
        let now = order.into_iter().find(|s| states.contains(s));
        flows.push(FlowState {
            flow: w.name.clone(),
            state: now.unwrap_or(if w.skip.is_some() { State::Skipped } else { State::NoTest }),
            tests: of.iter().map(|t| t.stem.clone()).collect(),
            note: w.skip.clone().unwrap_or_else(|| w.note.clone()),
        });
    }
    for t in tests.iter().filter(|t| mine(t) && !counted.contains(t.path.as_path())) {
        flows.push(FlowState { flow: title(t), state: state(t), tests: vec![t.stem.clone()], note: String::new() });
    }
    flows
}

/// The flows of every feature that has a test or a list, each with its feature's name, and the tests of no feature.
fn flows_of_all(cfg: &Config, tests: &[Saved], runs: &BTreeMap<PathBuf, Last>) -> anyhow::Result<Vec<FlowState>> {
    let mut features: BTreeMap<String, String> = BTreeMap::new();
    for t in tests.iter().filter(|t| !t.feature.is_empty()) {
        features.entry(plain(&t.feature)).or_insert_with(|| t.feature.clone());
    }
    for f in std::fs::read_dir(features_dir(cfg)).into_iter().flatten().flatten() {
        let yaml = f.path().extension().is_some_and(|x| x == "yaml" || x == "yml");
        let Some(stem) = f.path().file_stem().filter(|_| yaml).map(|s| s.to_string_lossy().into_owned()) else { continue };
        if let Some((_, name, _)) = checklist(cfg, &stem)? {
            features.entry(plain(&name)).or_insert(name);
        }
    }
    let mut out = vec![];
    for (key, name) in &features {
        let list = checklist(cfg, name)?.map(|(_, _, l)| l).unwrap_or_default();
        for mut f in flows_of(tests, runs, name, &list, &|t| plain(&t.feature) == *key) {
            if !plain(&f.flow).contains(key) {
                f.flow = format!("{name}: {}", lower_first(&f.flow));
            }
            out.push(f);
        }
    }
    out.extend(flows_of(tests, runs, "", &[], &|t| t.feature.is_empty()));
    Ok(out)
}

/// Coverage of `feature`, or of the whole app.
pub fn of(cfg: &Config, feature: Option<&str>) -> anyhow::Result<Coverage> {
    let tests = flow::saved(&cfg.resolve(&cfg.flows.dir));
    let runs = last_runs(cfg);
    let list = match feature {
        Some(f) => checklist(cfg, f)?,
        None => None,
    };
    let mine = |t: &Saved| feature.is_none_or(|f| plain(&t.feature) == plain(f) || t.tags.iter().any(|x| plain(x) == plain(f)));
    if let Some(f) = feature.filter(|_| list.is_none() && !tests.iter().any(&mine)) {
        let known: BTreeSet<&str> = tests.iter().map(|t| t.feature.as_str()).filter(|f| !f.is_empty()).collect();
        anyhow::bail!(
            "there are no tests of \"{f}\" and no list of its flows in {}.{}",
            features_dir(cfg).display(),
            if known.is_empty() {
                String::new()
            } else {
                format!(" The features with tests: {}", known.into_iter().collect::<Vec<_>>().join(", "))
            }
        );
    }
    // The feature as it is written in its tests or its list, not as it was asked for.
    let written = tests.iter().find(|t| feature.is_some_and(|f| plain(&t.feature) == plain(f))).map(|t| t.feature.clone());
    let name = list.as_ref().map(|(_, n, _)| n.clone()).or(written).or(feature.map(str::to_string));
    let flows = match &name {
        Some(n) => flows_of(&tests, &runs, n, list.as_ref().map_or(&[], |(_, _, l)| l.as_slice()), &mine),
        None => flows_of_all(cfg, &tests, &runs)?,
    };

    // What was on screen in this feature's tests, and what any test used.
    let (mut here, mut elsewhere) = (Seen::default(), Seen::default());
    for t in &tests {
        let seen = if mine(t) { &mut here } else { &mut elsewhere };
        for (_, steps) in runs.get(&real(&t.path)).iter().flat_map(|l| l.steps.values()) {
            seen.add(steps);
        }
    }
    let used: BTreeSet<String> = here.touched.union(&elsewhere.touched).cloned().collect();
    here.touched = used;
    // (The home screen and the tabs are in the tests of other features too, and belong to those.)
    let left = here
        .controls
        .iter()
        .filter(|(k, (label, _))| !says_nothing(label) && !is_touched(k, &here.touched) && !elsewhere.controls.contains_key(*k));
    let mut by_step: Vec<Untouched> = vec![];
    for (_, (label, after)) in left {
        match by_step.iter_mut().find(|u| u.after == *after) {
            Some(u) => u.controls.push(label.clone()),
            None => by_step.push(Untouched { after: after.clone(), controls: vec![label.clone()] }),
        }
    }
    for u in &mut by_step {
        alike(&mut u.controls, &here);
    }
    by_step.retain(|u| !u.controls.is_empty());

    let never_seen = match &name {
        Some(f) => unseen_in_code(cfg, f, &here, &elsewhere),
        None => vec![],
    };
    let rules = name.as_deref().map(|f| rules::overview(cfg, Some(f)).rules).unwrap_or_default();
    let checklist = list.filter(|(_, _, l)| !l.is_empty()).map(|(p, _, _)| p);
    Ok(Coverage { feature: name, checklist, flows, untouched: by_step, never_seen, rules })
}

/// Code that makes something to press, by the names everyone gives it.
static PRESSED: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(
        r#"(?i)(button|btn|on_?click|on_?press|on_?tap|\btap|tapped|action|menu_?item|clickable|touchable|(primary|secondary|positive|negative|submit|confirm|cta)_?(title|text|label)|</a>|type=.submit)"#,
    )
    .unwrap()
});

/// Does it read as what a button says? Not an identifier, a path, a sentence or a format.
fn reads_as_a_button(t: &str) -> bool {
    let n = t.split_whitespace().count();
    let first = t.chars().next().unwrap_or(' ');
    (1..=6).contains(&n)
        && (3..=40).contains(&t.chars().count())
        && (first.is_uppercase() || !first.is_ascii() && first.is_alphabetic())
        && !t.contains(|c: char| "/\\_{}<>=$%@;|[]#*\"".contains(c))
        && !t.ends_with([':', '.', '!', '?', ','])
        && !t.contains(". ")
        // `SomeName`, `PAYMENT`
        && !(n == 1 && t.chars().skip(1).any(char::is_uppercase))
        && !says_nothing(t)
}

/// The feature's own files: in a folder or file named after it; where none is, files with several of its controls.
fn unseen_in_code(cfg: &Config, feature: &str, here: &Seen, elsewhere: &Seen) -> Vec<(String, String)> {
    if cfg.source_dirs.is_empty() || here.controls.is_empty() {
        return vec![];
    }
    let want = plain(feature);
    let root = real(&cfg.root);
    let named = |p: &Path| {
        let rel = p.strip_prefix(&root).unwrap_or(p);
        want.chars().count() >= 3 && rel.components().any(|c| plain(&c.as_os_str().to_string_lossy()).contains(&want))
    };
    let own: Vec<String> = here
        .controls
        .iter()
        .filter(|(k, (l, _))| !says_nothing(l) && l.chars().count() >= 4 && !l.contains('#') && !elsewhere.controls.contains_key(*k))
        .map(|(_, (l, _))| l.trim_end_matches('…').to_string())
        .collect();
    let dirs: Vec<PathBuf> = cfg.source_dirs.iter().map(|d| real(&cfg.resolve(d))).collect();
    let mut by_name: Vec<(PathBuf, String)> = vec![];
    let mut by_text: Vec<(PathBuf, String)> = vec![];
    crate::findings::each_source(&dirs, &mut |p| {
        if p.extension().is_some_and(|x| x == "json" || x == "strings") {
            return true;
        }
        let name = named(p);
        if !name && !by_name.is_empty() {
            return true;
        }
        let Ok(text) = std::fs::read_to_string(p) else { return true };
        if name {
            by_name.push((p.to_path_buf(), text));
        } else if own.iter().filter(|l| text.contains(l.as_str())).count() >= 3 {
            by_text.push((p.to_path_buf(), text));
        }
        true
    });
    let files = if by_name.is_empty() { by_text } else { by_name };
    let seen: BTreeSet<String> =
        here.controls.keys().chain(elsewhere.controls.keys()).chain(&here.named).chain(&elsewhere.named).cloned().collect();
    let was_seen = |t: &str| {
        let t = shape(t);
        seen.contains(&t) || seen.iter().any(|s| t.chars().count() >= 4 && s.contains(&t))
    };
    let mut out: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (p, text) in &files {
        for label in buttons(text) {
            if !was_seen(&label) {
                let file = p.strip_prefix(&root).unwrap_or(p).display().to_string();
                out.entry(shape(&label)).or_insert((label, file));
            }
        }
    }
    out.into_values().collect()
}

/// What the buttons in a piece of code say.
fn buttons(code: &str) -> Vec<String> {
    let lines: Vec<&str> = code.lines().collect();
    let comment = |l: &str| ["//", "*", "/*", "#", "<!--"].iter().any(|c| l.trim_start().starts_with(c));
    // Not what is logged, thrown, looked up or drawn.
    let other = |l: &str| {
        let l = l.to_lowercase();
        ["print(", "log", "fatal", "throw", "import ", "systemname", "image(", "assert", "track", "analytics", "error(", "font", "color("]
            .iter()
            .any(|w| l.contains(w))
    };
    let makes: Vec<bool> = lines.iter().map(|l| !comment(l) && !other(l) && PRESSED.is_match(l)).collect();
    let mut out = vec![];
    for (i, line) in lines.iter().enumerate() {
        // `Button(action: { … }) {` has its text on one of the next lines; `var buttonTitle: String {` returns it.
        let t = line.trim();
        let back = if t.starts_with("return ") || t.starts_with("case ") || t.contains(" ? ") { 14 } else { 4 };
        if comment(line) || other(line) || !makes[i.saturating_sub(back)..=i].iter().any(|m| *m) {
            continue;
        }
        // (A text without quotes is one between tags, or has a line of its own there.)
        let bare = !t.contains(['"', '\'', '`']) && !t.contains("</");
        if bare && !(i > 0 && lines[i - 1].trim_end().ends_with('>') && lines.get(i + 1).is_some_and(|n| n.trim_start().starts_with("</")))
        {
            continue;
        }
        out.extend(crate::known::literals(line).into_iter().map(|t| t.trim().to_string()).filter(|t| reads_as_a_button(t)));
    }
    out
}

impl Coverage {
    fn count(&self, s: State) -> usize {
        self.flows.iter().filter(|f| f.state == s).count()
    }

    pub fn complete(&self) -> bool {
        self.flows.iter().all(|f| matches!(f.state, State::Passed | State::Skipped))
            && self.untouched.is_empty()
            && self.never_seen.is_empty()
            && self.rules.iter().all(|r| !r.tests.is_empty())
    }

    /// One line: "Cart: 5 flows, 3 passed, 1 failed, 1 without a test".
    pub fn headline(&self) -> String {
        let mut s = format!(
            "{}: {} flow{}",
            self.feature.as_deref().unwrap_or("All features"),
            self.flows.len(),
            if self.flows.len() == 1 { "" } else { "s" }
        );
        for (n, what) in [
            (self.count(State::Passed), "passed"),
            (self.count(State::Failed), "failed"),
            (self.count(State::NotRun), "not run yet"),
            (self.count(State::NoTest), "without a test"),
            (self.count(State::Skipped), "left out"),
        ] {
            if n > 0 {
                let _ = write!(s, ", {n} {what}");
            }
        }
        s
    }

    /// What is not tested, one line each: the gaps alone, for the end of a run and its report.
    pub fn gaps(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for f in &self.flows {
            match f.state {
                State::NoTest => out.push(format!("{}: no test", f.flow)),
                State::NotRun if !f.note.is_empty() => out.push(format!("{}: not run, {}", f.flow, f.note)),
                State::NotRun => out.push(format!("{}: has a test that was not run ({})", f.flow, f.tests.join(", "))),
                State::Skipped => out.push(format!("{}: left out, {}", f.flow, f.note)),
                _ => {}
            }
        }
        out.extend(self.other_gaps());
        out
    }

    /// The gaps that are no flow of the list.
    pub fn other_gaps(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for u in &self.untouched {
            out.push(format!("on screen after {}, never used: {}", util::short(&lower_first(&u.after), 60), some(&u.controls, 8)));
        }
        for r in self.rules.iter().filter(|r| r.tests.is_empty()) {
            out.push(format!("rule {}, no test checks it: {}", r.id, r.rule));
        }
        if !self.never_seen.is_empty() {
            let l: Vec<String> = self.never_seen.iter().map(|(l, _)| l.clone()).collect();
            out.push(format!("in the app's code, never on screen: {}", some(&l, 12)));
        }
        out
    }

    /// Every flow with its result, and why it has none.
    pub fn table(&self) -> Vec<[String; 3]> {
        let row = |f: &FlowState| {
            let what = match f.state {
                State::Passed => "passed",
                State::Failed => "failed",
                State::NotRun => "not run",
                State::NoTest => "no test",
                State::Skipped => "left out",
            };
            [f.flow.clone(), what.to_string(), f.note.clone()]
        };
        self.flows.iter().map(row).collect()
    }

    pub fn markdown(&self) -> String {
        let mut s = format!("{}\n\n", self.headline());
        let wide = self.flows.iter().map(|f| f.flow.chars().count()).max().unwrap_or(0).min(60);
        for f in &self.flows {
            let (mark, what) = match f.state {
                State::Passed => ("✓", "passed"),
                State::Failed => ("✗", "FAILED"),
                State::NotRun => ("○", "not run yet"),
                State::NoTest => ("–", "NO TEST"),
                State::Skipped => ("·", "left out"),
            };
            let of = if f.tests.is_empty() { String::new() } else { format!("  [{}]", f.tests.join(", ")) };
            let note = if f.note.is_empty() { String::new() } else { format!("  ({})", f.note) };
            let _ = writeln!(s, "  {mark} {:<wide$}  {what}{of}{note}", f.flow);
        }
        if !self.rules.is_empty() {
            let _ = write!(s, "\nRules:\n{}", rules::list(&self.rules, crate::term::Paint::PLAIN));
        }
        if !self.untouched.is_empty() {
            s.push_str("\nOn screen during these tests, and never used by any test:\n");
            for u in &self.untouched {
                let _ = writeln!(s, "  after {}: {}", util::short(&lower_first(&u.after), 70), some(&u.controls, 15));
            }
        }
        if !self.never_seen.is_empty() {
            s.push_str("\nButtons in the app's code for this, never on screen in any test (a screen or state no test reaches):\n");
            let mut by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
            for (l, f) in &self.never_seen {
                by.entry(f).or_default().push(l.clone());
            }
            for (f, l) in by {
                let _ = writeln!(s, "  {f}: {}", some(&l, 20));
            }
        }
        s
    }

    /// A list of the feature's flows to correct by hand: its tests, and everything found to have none.
    fn draft(&self) -> String {
        let feature = self.feature.as_deref().unwrap_or_default();
        let q = |t: &str| serde_json::to_string(t).unwrap_or_default();
        let mut s = format!(
            "# Every flow of \"{feature}\". Runs of it and `graphene coverage` name the ones without a passing test.\n\
             # Correct this list: one line per flow. A flow is tested by the tests it names, or by one whose name has its words.\n\
             #   - Remove a product\n\
             #   - name: Remove a product\n\
             #     tests: [cart-remove]\n\
             #   - name: Pay with a real card\n\
             #     skip: it moves real money\n\
             feature: {}\nflows:\n",
            q(feature)
        );
        for f in &self.flows {
            let _ = writeln!(s, "  - name: {}\n    tests: [{}]", q(&f.flow), f.tests.join(", "));
        }
        let found: Vec<&String> = self.untouched.iter().flat_map(|u| &u.controls).chain(self.never_seen.iter().map(|(l, _)| l)).collect();
        if !found.is_empty() {
            s.push_str("  # Found by graphene in the app, without a test. Delete what is not a flow.\n");
            let mut once = BTreeSet::new();
            for l in found.into_iter().filter(|l| once.insert(shape(l))) {
                let _ = writeln!(s, "  - {}", q(l));
            }
        }
        s
    }
}

/// Write the list of a feature's flows, for correcting by hand. Never over one that is there.
pub fn save_checklist(cfg: &Config, c: &Coverage) -> anyhow::Result<PathBuf> {
    let Some(feature) = &c.feature else { anyhow::bail!("name the feature: `graphene coverage \"Cart\" --save`") };
    if let Some(p) = &c.checklist {
        anyhow::bail!("there is a list already: {}", p.display());
    }
    cfg.ensure_workspace();
    let dir = features_dir(cfg);
    std::fs::create_dir_all(&dir)?;
    let p = dir.join(format!("{}.yaml", util::slug(feature)));
    let mut text = c.draft();
    if p.exists() {
        // (One with the feature's rules alone: the flows go below them.)
        let old = std::fs::read_to_string(&p)?;
        let only_rules = parse_checklist(&old).is_ok_and(|(_, l)| l.is_empty()) && !old.lines().any(|l| l.starts_with("flows:"));
        let Some(flows) = text.find("\nflows:").filter(|_| only_rules) else {
            anyhow::bail!("there is a file already: {}", p.display());
        };
        text = format!("{}\n{}", old.trim_end(), &text[flows..]);
    }
    std::fs::write(&p, text)?;
    Ok(p)
}

/// Coverage of the feature a run was about: when every test it ran is of one feature, and it ran more than one of them
/// or the only one there is. (Who asked for one flow of several did not ask about the others.)
pub fn of_run(cfg: &Config, data: &RunData) -> Option<Coverage> {
    let mut c = of_tests_run(cfg, data)?;
    // (An older pass says nothing about a test that this run could not come to.)
    let tests = flow::saved(&cfg.resolve(&cfg.flows.dir));
    let idle: Vec<&str> = idle(&tests, data).iter().map(|t| t.stem.as_str()).collect();
    for f in c.flows.iter_mut().filter(|f| f.state != State::Failed && f.tests.iter().any(|t| idle.contains(&t.as_str()))) {
        (f.state, f.note) = (State::NotRun, "what it needs did not pass".into());
    }
    Some(c)
}

/// The tests that the run could not come to.
fn idle<'a>(tests: &'a [Saved], data: &RunData) -> Vec<&'a Saved> {
    let names = data.not_run();
    tests.iter().filter(|t| names.iter().any(|n| *n == if t.name.is_empty() { &*t.stem } else { &*t.name })).collect()
}

fn of_tests_run(cfg: &Config, data: &RunData) -> Option<Coverage> {
    let files: BTreeSet<PathBuf> = data.meta.flow_runs.iter().map(|r| real(Path::new(&r.file))).collect();
    let tests = flow::saved(&cfg.resolve(&cfg.flows.dir));
    let idle = idle(&tests, data);
    let was_run = |t: &Saved| files.contains(&real(&t.path));
    let ran: Vec<&Saved> = tests.iter().filter(|t| was_run(t) || idle.iter().any(|i| i.path == t.path)).collect();
    if ran.len() == tests.len() && ran.iter().any(|t| plain(&t.feature) != plain(&ran[0].feature)) {
        // (The whole app: its flows. What else was on its screens is a long list, and `graphene coverage` has it.)
        return of(cfg, None).ok().map(|c| Coverage { untouched: vec![], ..c });
    }
    let feature = ran.first().map(|t| t.feature.clone()).filter(|f| !f.is_empty())?;
    if ran.iter().filter(|t| was_run(t)).count() != files.len() || ran.iter().any(|t| plain(&t.feature) != plain(&feature)) {
        return None;
    }
    let all = tests.iter().filter(|t| plain(&t.feature) == plain(&feature)).count();
    if ran.len() == 1 && all > 1 {
        return None;
    }
    of(cfg, Some(&feature)).ok()
}

pub const FILE: &str = "coverage.json";

/// Keep what `of_run` says with the run.
pub fn write(cfg: &Config, dir: &Path, data: &RunData) {
    if let Some(c) = of_run(cfg, data) {
        let _ = std::fs::write(dir.join(FILE), serde_json::to_vec_pretty(&c).unwrap_or_default());
    }
}

pub fn load(dir: &Path) -> Option<Coverage> {
    serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()
}

/// What the run's feature still has no test for, for the end of a run in a terminal.
pub fn after_run(dir: &Path) -> Option<String> {
    let c = load(dir)?;
    let gaps = c.gaps();
    if gaps.is_empty() {
        return None;
    }
    let l: String = gaps.iter().map(|g| format!("  - {g}\n")).collect();
    let (of, more) = match &c.feature {
        Some(f) => (f.as_str(), format!("graphene coverage \"{f}\"")),
        None => ("the app", "graphene coverage".into()),
    };
    Some(format!("{}\nNot tested in {of}:\n{l}  More: {more}", c.headline()))
}

/// The same for the analysis of a run.
pub fn section(dir: &Path) -> String {
    let Some(c) = load(dir) else { return String::new() };
    let gaps = c.gaps();
    if gaps.is_empty() {
        return String::new();
    }
    let l: String = gaps.iter().map(|g| format!("- {g}\n")).collect();
    format!(
        "\n## Not tested\n\n{}. Say this when you report, and write a test for each of these that is a flow of the feature (then \
         add it to the feature's list, see `graphene coverage`).\n\n{l}",
        c.headline()
    )
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

fn some(l: &[String], most: usize) -> String {
    let mut s = l.iter().take(most).map(|x| format!("\"{x}\"")).collect::<Vec<_>>().join(", ");
    if l.len() > most {
        let _ = write!(s, " and {} more", l.len() - most);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{RunMeta, StepStatus};

    fn step(index: usize, action: &str, controls: &[&str], touched: &[&str]) -> StepRecord {
        let l = |x: &[&str]| x.iter().map(|s| s.to_string()).collect();
        StepRecord {
            index,
            flow: None,
            feature: None,
            action: action.into(),
            status: StepStatus::Passed,
            duration_ms: 1,
            screenshot: None,
            screen: None,
            error: None,
            findings: vec![],
            started_ms: 0,
            controls: l(controls),
            touched: l(touched),
        }
    }

    fn project(name: &str) -> Config {
        let root = std::env::temp_dir().join(format!("graphene-coverage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".graphene/flows")).unwrap();
        std::fs::create_dir_all(root.join("src/cart")).unwrap();
        let mut cfg = Config { root: root.canonicalize().unwrap(), ..Default::default() };
        cfg.source_dirs = vec!["src".into()];
        for (file, head) in [
            ("cart-add", "name: Add a product\nfeature: Cart"),
            ("cart-pay", "name: Pay\nfeature: Cart"),
            ("login", "name: Sign in\nfeature: Login"),
        ] {
            std::fs::write(root.join(format!(".graphene/flows/{file}.yaml")), format!("{head}\nsteps:\n  - launch\n")).unwrap();
        }
        cfg
    }

    fn run(cfg: &Config, id: &str, test: &str, passed: bool, steps: Vec<StepRecord>) -> RunData {
        let file = cfg.root.join(format!(".graphene/flows/{test}.yaml")).display().to_string();
        let r = FlowRun { name: test.into(), file, attempt: 1, passed, first_step: 1, last_step: steps.len(), ..Default::default() };
        let data = RunData { meta: RunMeta { platform: "web".into(), flow_runs: vec![r], ..Default::default() }, steps, findings: vec![] };
        let dir = cfg.output_root().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("run.json"), serde_json::to_vec(&data).unwrap()).unwrap();
        data
    }

    #[test]
    fn a_feature_runs_in_the_order_of_its_list_and_after_what_it_needs() {
        let cfg = project("order");
        let flows = cfg.root.join(".graphene/flows");
        let test =
            |file: &str, head: &str| std::fs::write(flows.join(format!("{file}.yaml")), format!("{head}\nsteps:\n  - launch\n")).unwrap();
        test("a-delete", "name: Delete the plan\nfeature: Plan");
        test("b-top-up", "name: Top up\nfeature: Plan");
        test("c-start", "name: Start the plan\nfeature: Plan");
        let order = |listed: bool| -> anyhow::Result<Vec<String>> {
            let files = crate::flow::collect_files(std::slice::from_ref(&flows));
            Ok(in_order(&cfg, files, listed)?.iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect())
        };
        assert_eq!(order(true).unwrap(), ["a-delete", "b-top-up", "c-start", "cart-add", "cart-pay", "login"], "no list: as before");
        std::fs::create_dir_all(cfg.root.join(".graphene/features")).unwrap();
        let list = "feature: Plan\nflows:\n  - Start the plan\n  - { name: Add money, tests: [b-top-up] }\n  - Delete the plan\n";
        std::fs::write(cfg.root.join(".graphene/features/plan.yaml"), list).unwrap();
        assert_eq!(order(true).unwrap(), ["c-start", "b-top-up", "a-delete", "cart-add", "cart-pay", "login"]);
        assert_eq!(order(false).unwrap()[0], "a-delete", "named one by one: as they were named");
        // What a test needs comes first, whatever the order.
        test("a-delete", "name: Delete the plan\nfeature: Plan\nneeds: [b-top-up]");
        test("b-top-up", "name: Top up\nfeature: Plan\nneeds: Start the plan");
        assert_eq!(order(false).unwrap()[..3], ["c-start", "b-top-up", "a-delete"]);
        test("c-start", "name: Start the plan\nfeature: Plan\nneeds: a-delete");
        assert!(order(false).unwrap_err().to_string().contains("need each other"));
        test("c-start", "name: Start the plan\nfeature: Plan\nneeds: sign-up");
        assert!(order(false).unwrap_err().to_string().contains("there is no such test"));
    }

    #[test]
    fn names_what_no_test_covers() {
        let cfg = project("gaps");
        let home = ["Cart, 2", "Profile", "Back"];
        let cart = ["Back", "Remove Tea", "Checkout", "Save for later", "Order #, # May", "Coupon"];
        run(
            &cfg,
            "1",
            "cart-add",
            true,
            vec![
                step(1, "Launch app", &home, &[]),
                step(2, "Tap \"Cart\"", &cart, &["Cart, 2"]),
                step(3, "Tap \"Checkout\"", &cart, &["Checkout"]),
            ],
        );
        run(&cfg, "2", "login", true, vec![step(1, "Launch app", &home, &[])]);
        std::fs::write(
            cfg.root.join("src/cart/CartView.swift"),
            "Button(\"Checkout\") { }\nButton(action: {\n  undo()\n}) {\n  Text(\"Undo removal\")\n}\nlogger.info(\"Button Broken\")\nText(\"Your cart\")\n",
        )
        .unwrap();
        std::fs::write(cfg.root.join("src/Other.swift"), "Button(\"Sign out\") { }\n").unwrap();

        let c = of(&cfg, Some("cart")).unwrap();
        assert_eq!(c.feature.as_deref(), Some("Cart"));
        assert_eq!(c.flows.iter().map(|f| f.state).collect::<Vec<_>>(), [State::Passed, State::NotRun]);
        // Not "Profile" (the home screen is in the tests of Login too), not the row of data, not the way back.
        assert_eq!(c.untouched.len(), 1, "{:?}", c.untouched);
        assert_eq!(c.untouched[0].after, "Tap \"Cart\"");
        assert_eq!(c.untouched[0].controls, ["Coupon", "Remove Tea", "Save for later"]);
        assert_eq!(c.never_seen.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["Undo removal"]);
        assert!(!c.complete());

        // The list graphene writes has all of it, and is read back.
        let p = save_checklist(&cfg, &c).unwrap();
        let again = of(&cfg, Some("Cart")).unwrap();
        assert_eq!(again.checklist.as_deref(), Some(p.as_path()));
        let none: Vec<&str> = again.flows.iter().filter(|f| f.state == State::NoTest).map(|f| f.flow.as_str()).collect();
        assert_eq!(none, ["Coupon", "Remove Tea", "Save for later", "Undo removal"]);
        assert!(save_checklist(&cfg, &again).is_err(), "never over a list that is there");
        assert!(of(&cfg, Some("Search")).unwrap_err().to_string().contains("Cart, Login"));
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn follows_the_list_of_flows() {
        let cfg = project("list");
        std::fs::create_dir_all(features_dir(&cfg)).unwrap();
        std::fs::write(
            features_dir(&cfg).join("cart.yaml"),
            "feature: Cart\nflows:\n  - Add products to the cart\n  - name: Check out\n    tests: [cart-pay]\n    note: with the test card\n  - Remove a product\n  - name: Refund\n    skip: needs the shop's staff\n",
        )
        .unwrap();
        run(&cfg, "1", "cart-add", true, vec![step(1, "Launch app", &[], &[])]);
        let one = run(&cfg, "2", "cart-pay", false, vec![step(1, "Launch app", &[], &[])]);
        let c = of(&cfg, Some("Cart")).unwrap();
        let got: Vec<(&str, State)> = c.flows.iter().map(|f| (f.flow.as_str(), f.state)).collect();
        assert_eq!(
            got,
            [
                ("Add products to the cart", State::Passed),
                ("Check out", State::Failed),
                ("Remove a product", State::NoTest),
                ("Refund", State::Skipped)
            ]
        );
        assert_eq!(c.headline(), "Cart: 4 flows, 1 passed, 1 failed, 1 without a test, 1 left out");
        assert_eq!(c.gaps(), ["Remove a product: no test", "Refund: left out, needs the shop's staff"]);
        // One test of several was asked for: nothing is said about the others.
        assert!(of_run(&cfg, &one).is_none());
        let mut both = one.clone();
        both.meta
            .flow_runs
            .push(FlowRun { file: cfg.root.join(".graphene/flows/cart-add.yaml").display().to_string(), ..Default::default() });
        assert!(of_run(&cfg, &both).is_some());
        both.meta.flow_runs.push(FlowRun { file: cfg.root.join(".graphene/flows/login.yaml").display().to_string(), ..Default::default() });
        let all = of_run(&cfg, &both).unwrap();
        assert!(all.feature.is_none() && all.flows.iter().any(|f| f.flow == "Cart: refund"), "every test: the whole app, {:?}", all.flows);
        both.meta.flow_runs.remove(0);
        assert!(of_run(&cfg, &both).is_none(), "tests of two features");
        let _ = std::fs::remove_dir_all(&cfg.root);
    }

    #[test]
    fn finds_the_buttons_in_code() {
        let found = |c: &str| buttons(c);
        assert_eq!(found("<button onClick={save}>Save changes</button>"), ["Save changes"]);
        assert_eq!(found("<button\n  onClick={save}\n>\n  Save changes\n</button>"), ["Save changes"]);
        assert_eq!(found("Button(onClick = { go() }) {\n  Text(\"Pay now\")\n}"), ["Pay now"]);
        assert_eq!(found("ElevatedButton(\n  onPressed: pay,\n  child: const Text('Pay now'),\n)"), ["Pay now"]);
        assert_eq!(
            found("var buttonTitle: String {\n  if a {\n  }\n  x\n  y\n  return a ? \"Resume plan\" : \"Pause plan\"\n}"),
            ["Resume plan", "Pause plan"]
        );
        assert!(found("let isButton: Bool = false\n// Button(\"Old one\")\nlet buttonId = \"payButton\"").is_empty());
        assert!(found("Text(\"Welcome back\")").is_empty());
    }

    #[test]
    fn one_of_many_alike_stands_for_all() {
        let mut seen = Seen::default();
        seen.add(&[step(1, "Launch app", &["Add Tea", "Add Milk", "Add Salt", "Add Rice", "Sort"], &[])]);
        let all = || seen.controls.values().map(|(l, _)| l.clone()).collect::<Vec<_>>();
        let mut l = all();
        alike(&mut l, &seen);
        assert_eq!(l, ["Add … (4 of them)", "Sort"]);
        let mut l = all();
        seen.touched.insert("add tea".into());
        alike(&mut l, &seen);
        assert_eq!(l, ["Sort"]);
    }
}
