//! Maestro flow files, run as they are: the same YAML (`appId: …`, `---`, commands) becomes a graphene [`Flow`], so a
//! team's existing tests get graphene's speed, bug checks and evidence without being rewritten. What graphene cannot
//! do (running JavaScript files, web pages, …) is an error that names the command, before anything runs.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_yaml::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::device::{Key, Setting};
use crate::expr::{self, Val, Vars};
use crate::flow::{Action, Block, Cond, Dir, Flow, Script, get, get_bool, get_str, parse_ms};
use crate::js::{Done, Job, Js};
use crate::ui::Selector;

/// How long Maestro waits for an element to act on, to check, and for one that may not be there.
pub const FIND_MS: u64 = 17_000;
const CHECK_MS: u64 = 8_000;
/// Flows running flows running flows…
const MAX_DEPTH: usize = 20;

/// Where a command is written: what it sees as variables, and the folder its files are relative to.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub vars: Vars,
    pub dir: PathBuf,
    pub app: String,
    /// Variables whose value depends on the run (`env: BUTTON: ${maestro.platform == 'ios' ? … }`): the text, and what
    /// it was written among.
    later: HashMap<String, (String, Arc<Scope>)>,
    depth: usize,
}

/// What exists only while a flow runs: values by name (`maestro.copiedText`, …) and its JavaScript with `output`.
#[derive(Default)]
pub struct Live {
    pub values: Vars,
    pub js: Js,
}

/// A command that uses a value only known once the flow runs (`${output.x}`, `${maestro.copiedText}`).
#[derive(Debug, Clone)]
pub struct Late {
    step: Value,
    scope: Arc<Scope>,
}

impl Late {
    pub fn describe(&self) -> String {
        let (name, v) = command(&self.step).unwrap_or_default();
        get_str(&v, "label").unwrap_or_else(|| match v.as_str() {
            Some(s) => format!("{name} \"{s}\""),
            None => name,
        })
    }

    /// The steps it stands for, now that the flow has run up to it.
    pub fn resolve(&self, runtime: &Live) -> Result<Vec<Action>> {
        step(&self.step, &self.scope, Some(runtime))
    }

    /// The conditions it stands for.
    pub fn conditions(&self, runtime: &Live) -> Result<Vec<Cond>> {
        conditions(&command(&self.step)?.1, &self.scope, Some(runtime))
    }
}

fn documents(text: &str) -> Result<Vec<Value>> {
    serde_yaml::Deserializer::from_str(text)
        .map(|d| Value::deserialize(d).context("flow is not valid YAML"))
        .filter(|d| !matches!(d, Ok(Value::Null)))
        .collect()
}

/// Is this a Maestro flow: a header (`appId`, `name`, …), then `---` and a list of commands?
pub fn is_flow(text: &str) -> bool {
    // (Quick: every graphene flow passes here.)
    text.lines().any(|l| l.trim_end() == "---")
        && match documents(text) {
            Ok(d) => matches!(d.as_slice(), [Value::Mapping(_), Value::Sequence(_)]),
            // One with a mistake in it: told by its header, for a message that names the mistake.
            Err(_) => text.lines().take_while(|l| l.trim_end() != "---").any(|l| l.starts_with("appId:")),
        }
}

pub fn parse(text: &str, source: Option<&Path>) -> Result<Flow> {
    let mut vars = Vars::new();
    if let Some(f) = source.and_then(Path::file_name) {
        vars.insert("MAESTRO_FILENAME".into(), f.to_string_lossy().to_string());
    }
    let dir = source.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    load(text, Scope { vars, dir, ..Default::default() }, source)
}

fn load(text: &str, mut scope: Scope, source: Option<&Path>) -> Result<Flow> {
    let docs = documents(text)?;
    let (head, body) = match docs.as_slice() {
        [h @ Value::Mapping(_), Value::Sequence(s)] => (h.clone(), s.clone()),
        [Value::Sequence(s)] => (Value::Null, s.clone()),
        _ => bail!("a Maestro flow has a header, `---` and a list of commands"),
    };
    if let Some(Value::Mapping(m)) = get(&head, "env") {
        for (k, v) in m {
            let Some(k) = k.as_str() else { continue };
            let v = plain(v).with_context(|| format!("env {k} must be a text or a number"))?;
            // `X: ${X || "default"}` sees the value passed in.
            if uses_run(&v, &scope) {
                let before = Arc::new(scope.clone());
                scope.later.insert(k.into(), (v, before));
            } else {
                let v = expand(&v, &scope, None).with_context(|| format!("env {k}"))?;
                scope.later.remove(k);
                scope.vars.insert(k.into(), v);
            }
        }
    }
    // (A web flow names its website with `url:`.)
    if let Some(app) = get_str(&head, "appId").or_else(|| get_str(&head, "url")) {
        scope.app = expand(&app, &scope, None).context("appId")?;
    }
    let hook = |name: &str| -> Result<Vec<Action>> {
        match get(&head, name) {
            None | Some(Value::Null) => Ok(vec![]),
            Some(Value::Sequence(s)) => steps(s, &scope),
            Some(one) => step(one, &scope, None),
        }
        .context(name.to_string())
    };
    let mut all = hook("onFlowStart")?;
    all.extend(steps(&body, &scope)?);
    let name = source.and_then(Path::file_stem).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "inline flow".into());
    Ok(Flow {
        name: get_str(&head, "name").unwrap_or(name),
        tags: strings(get(&head, "tags")),
        steps: all,
        finally: hook("onFlowComplete")?,
        app: Some(scope.app.clone()).filter(|a| !a.is_empty()),
        source: source.map(Path::to_path_buf),
        imported: true,
        ..Default::default()
    })
}

fn steps(list: &[Value], scope: &Scope) -> Result<Vec<Action>> {
    let mut out = vec![];
    for (i, s) in list.iter().enumerate() {
        let name = || command(s).map(|c| c.0).unwrap_or_default();
        out.extend(step(s, scope, None).with_context(|| format!("command {} ({})", i + 1, name()))?);
    }
    Ok(out)
}

/// A command's name and its argument.
fn command(step: &Value) -> Result<(String, Value)> {
    match step {
        Value::String(s) => Ok((s.trim().to_string(), Value::Null)),
        Value::Mapping(m) if m.len() == 1 => {
            let (k, v) = m.iter().next().context("empty command")?;
            Ok((k.as_str().context("a command's name must be text")?.trim().to_string(), v.clone()))
        }
        _ => bail!("not a command: {}", serde_yaml::to_string(step).unwrap_or_default().trim()),
    }
}

fn plain(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Sequence(s)) => s.iter().filter_map(plain).collect(),
        Some(v) => plain(v).into_iter().collect(),
        None => vec![],
    }
}

/// A variable's value, if it has one. Names in capitals are also looked for in the environment.
fn lookup(name: &str, scope: &Scope, rt: Option<&Live>) -> Result<Option<String>> {
    if let Some(v) = rt.and_then(|r| r.values.get(name)) {
        return Ok(Some(v.clone()));
    }
    if let Some((text, among)) = scope.later.get(name) {
        return expand(text, among, rt).map(Some);
    }
    let shouted = !name.chars().any(|c| c.is_lowercase());
    Ok(if shouted { crate::util::lookup_var(name, &scope.vars) } else { crate::util::given_var(name, &scope.vars) })
}

/// Run a piece of JavaScript. Before the flow runs (`rt` is none) it has an engine of its own.
fn javascript(code: &str, file: Option<&Path>, scope: &Scope, rt: Option<&Live>) -> Result<Done> {
    let mut vars = vec![];
    for n in expr::names(code) {
        match lookup(&n, scope, rt)? {
            Some(v) => vars.push((n, Some(v))),
            // (Maestro's variables are in capitals; another name is the script's own business.)
            None if !n.chars().any(char::is_lowercase) => vars.push((n, None)),
            None => {}
        }
    }
    let value = |k: &str| rt.and_then(|r| r.values.get(k).cloned()).unwrap_or_default();
    let (copied, platform) = (value("maestro.copiedText"), value("maestro.platform"));
    let job = Job { code: code.into(), file: file.map(Path::to_path_buf), vars, copied, platform, check: false };
    match rt {
        Some(r) => r.js.run(job),
        None => Js::default().run(job),
    }
}

fn eval(code: &str, scope: &Scope, rt: Option<&Live>) -> Result<Val> {
    if expr::is_name(code) {
        let v = lookup(code, scope, rt)?;
        return Ok(Val { truthy: v.as_ref().is_some_and(|v| !v.is_empty()), missing: v.is_none(), text: v.unwrap_or_default() });
    }
    Ok(javascript(code, None, scope, rt)?.val)
}

impl Script {
    /// Run it: its value, and what it printed and copied.
    pub fn run(&self, live: &Live) -> Result<Done> {
        javascript(&self.code, self.file.as_deref(), &self.scope, Some(live))
    }
}

fn expand(s: &str, scope: &Scope, rt: Option<&Live>) -> Result<String> {
    expr::expand(s, &|e| eval(e, scope, rt))
}

fn expand_all(v: &Value, scope: &Scope, rt: Option<&Live>) -> Result<Value> {
    Ok(match v {
        Value::String(s) if s.contains("${") => Value::String(expand(s, scope, rt)?),
        Value::Sequence(s) => Value::Sequence(s.iter().map(|x| expand_all(x, scope, rt)).collect::<Result<_>>()?),
        Value::Mapping(m) => {
            Value::Mapping(m.iter().map(|(k, x)| Ok((k.clone(), expand_all(x, scope, rt)?))).collect::<Result<serde_yaml::Mapping>>()?)
        }
        o => o.clone(),
    })
}

/// Does a text use something that only exists once the flow runs?
fn uses_run(s: &str, scope: &Scope) -> bool {
    let known = ["output", "maestro.", "MAESTRO_DEVICE_UDID"];
    expr::parts(s).iter().any(|e| known.iter().any(|n| e.contains(n)) || expr::names(e).iter().any(|n| scope.later.contains_key(n)))
}

/// Does a text in `v` have to be worked out when the flow gets there? (So does a call: it may give something else
/// each time.)
fn needs_run(v: &Value, scope: &Scope) -> bool {
    match v {
        Value::String(s) => uses_run(s, scope) || expr::parts(s).iter().any(|e| e.contains('(')),
        Value::Sequence(s) => s.iter().any(|x| needs_run(x, scope)),
        Value::Mapping(m) => m.values().any(|x| needs_run(x, scope)),
        _ => false,
    }
}

/// `v` without the parts that are worked out on their own (nested commands, conditions), with the rest expanded.
fn own_part(v: &Value) -> (Value, serde_yaml::Mapping) {
    let mut kept = serde_yaml::Mapping::new();
    let Value::Mapping(m) = v else { return (v.clone(), kept) };
    let mut own = m.clone();
    for k in ["commands", "when", "while", "condition"] {
        if let Some(x) = own.remove(k) {
            kept.insert(Value::String(k.into()), x);
        }
    }
    (Value::Mapping(own), kept)
}

fn script(code: &str, scope: &Scope) -> Result<Script> {
    let t = code.trim();
    let inner = t.strip_prefix("${").and_then(|x| x.strip_suffix('}')).unwrap_or(t).trim();
    crate::js::check(inner, None)?;
    Ok(Script { code: inner.to_string(), file: None, scope: Arc::new(scope.clone()) })
}

/// `runScript`: a JavaScript file, next to the flow.
fn script_file(val: &Value, scope: &Scope) -> Result<Script> {
    let name = val.as_str().map(str::to_string).or_else(|| get_str(val, "file")).context("`file` is needed")?;
    let path = scope.dir.join(&name);
    let code = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    crate::js::check(&code, Some(&path))?;
    let mut inner = scope.clone();
    give_env(val, &mut inner);
    Ok(Script { code, file: Some(path), scope: Arc::new(inner) })
}

/// The `env` of a command that runs something, for what it runs.
fn give_env(val: &Value, scope: &mut Scope) {
    for (k, v) in get(val, "env").and_then(Value::as_mapping).into_iter().flatten() {
        let k = plain(k).unwrap_or_default();
        scope.later.remove(&k);
        scope.vars.insert(k, plain(v).unwrap_or_default());
    }
}

/// Conditions are worked out each time they are asked: `rt` is for when that is now.
fn conditions(v: &Value, scope: &Scope, rt: Option<&Live>) -> Result<Vec<Cond>> {
    let Value::Mapping(m) = v else { bail!("a condition has `visible`, `notVisible`, `platform` or `true`") };
    let mut out = vec![];
    for (k, x) in m {
        let key = plain(k).unwrap_or_default();
        if rt.is_none() && key != "true" && needs_run(x, scope) {
            let one: serde_yaml::Mapping = [(k.clone(), x.clone())].into_iter().collect();
            let step: serde_yaml::Mapping = [(Value::String("when".into()), Value::Mapping(one))].into_iter().collect();
            out.push(Cond::Late(Box::new(Late { step: Value::Mapping(step), scope: Arc::new(scope.clone()) })));
            continue;
        }
        out.push(match key.as_str() {
            "visible" => Cond::Visible(selector(&expand_all(x, scope, rt)?)?),
            "notVisible" => Cond::NotVisible(selector(&expand_all(x, scope, rt)?)?),
            "platform" => Cond::Platform(expand(&plain(x).unwrap_or_default(), scope, rt)?.to_lowercase()),
            "true" => Cond::True(script(&plain(x).unwrap_or_default(), scope)?),
            "label" => continue,
            o => bail!("unknown condition `{o}`"),
        });
    }
    Ok(out)
}

/// Options of commands that sit next to a selector's own keys.
const NOT_SELECTOR: &[&str] = &[
    "label",
    "optional",
    "repeat",
    "delay",
    "retryTapIfNoChange",
    "waitToSettleTimeoutMs",
    "waitUntilVisible",
    "timeout",
    "centerElement",
    "speed",
    "visibilityPercentage",
];

fn selector(v: &Value) -> Result<Selector> {
    let Value::Mapping(m) = v else {
        return Ok(Selector { matches: Some(plain(v).context("a text or a selector is needed")?), ..Default::default() });
    };
    let mut s = Selector { by_distance: true, ..Default::default() };
    let mut size = (None, None, 0);
    for (k, x) in m {
        let key = k.as_str().unwrap_or_default();
        let txt = || plain(x).with_context(|| format!("`{key}` must be a text"));
        let yes = || match plain(x).as_deref() {
            Some("true") => Ok(Some(true)),
            Some("false") => Ok(Some(false)),
            _ => bail!("`{key}` must be true or false"),
        };
        let int = || txt()?.trim().parse::<f64>().map(|n| n as i32).with_context(|| format!("`{key}` must be a number"));
        let near = || selector(x).map(|s| Some(Box::new(s)));
        match key {
            "text" => s.matches = Some(txt()?),
            "id" => s.id_matches = Some(txt()?),
            "index" => s.index = Some(int()?.try_into().context("`index` must be 0 or more")?),
            "point" => s.point = Some(txt()?),
            "enabled" => s.enabled = yes()?,
            "checked" => s.checked = yes()?,
            "selected" => s.selected = yes()?,
            "focused" => s.focused = yes()?,
            "above" => s.above = near()?,
            "below" => s.below = near()?,
            "leftOf" => s.left_of = near()?,
            "rightOf" => s.right_of = near()?,
            "childOf" => s.child_of = near()?,
            "containsChild" => s.has.push(selector(x)?),
            "containsDescendants" => {
                let list = x.as_sequence().context("`containsDescendants` is a list")?;
                s.has.extend(list.iter().map(selector).collect::<Result<Vec<_>>>()?);
            }
            "traits" => s.traits = txt()?.split([' ', ',']).filter(|t| !t.is_empty()).map(str::to_string).collect(),
            "width" => size.0 = Some(int()?),
            "height" => size.1 = Some(int()?),
            "tolerance" => size.2 = int()?,
            k if NOT_SELECTOR.contains(&k) => {}
            o => bail!("the selector `{o}` is not supported"),
        }
    }
    if size.0.is_some() || size.1.is_some() {
        s.size = Some(size);
    }
    // A point next to a selector is inside the element.
    if s.point.is_some() && (s.matches.is_some() || s.id_matches.is_some()) {
        s.offset = s.point.take();
    }
    if s.describe().is_empty() {
        bail!("a selector is needed (`text`, `id`, `point`, …)");
    }
    Ok(s)
}

fn direction(v: &Value, or: Option<Dir>) -> Result<Dir> {
    match (get_str(v, "direction"), or) {
        (Some(d), _) => Dir::parse(&d),
        (None, Some(d)) => Ok(d),
        (None, None) => bail!("`direction` is needed"),
    }
}

fn point(p: &str) -> Selector {
    Selector { point: Some(p.into()), ..Default::default() }
}

/// Where a swipe in a direction starts and ends, in percent of the screen.
fn swipe_ends(d: Dir) -> (&'static str, &'static str) {
    match d {
        Dir::Left => ("90%,50%", "10%,50%"),
        Dir::Right => ("10%,50%", "90%,50%"),
        Dir::Down => ("50%,20%", "50%,90%"),
        Dir::Up => ("50%,50%", "50%,10%"),
    }
}

fn permissions(v: Option<&Value>) -> Result<Action> {
    let mut list = vec![];
    match v {
        None => list.push(("all".to_string(), "allow".to_string())),
        Some(Value::Mapping(m)) => {
            for (k, x) in m {
                list.push((plain(k).unwrap_or_default(), plain(x).unwrap_or_default().to_lowercase()));
            }
        }
        Some(_) => bail!("`permissions` is a map, e.g. `{{ all: deny }}`"),
    }
    Ok(Action::Permissions(list))
}

/// The commands a `runFlow`, `repeat` or `retry` runs: its list, or the flow in its file.
fn nested(val: &Value, scope: &Scope) -> Result<Vec<Action>> {
    let mut inner = Scope { depth: scope.depth + 1, ..scope.clone() };
    if inner.depth > MAX_DEPTH {
        bail!("flows run each other without end");
    }
    give_env(val, &mut inner);
    if let Some(list) = get(val, "commands").and_then(Value::as_sequence) {
        return steps(list, &inner);
    }
    let file = val.as_str().map(str::to_string).or_else(|| get_str(val, "file")).context("`file` or `commands` is needed")?;
    let path = scope.dir.join(&file);
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    inner.dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut f = load(&text, inner, Some(&path)).with_context(|| file.clone())?;
    f.steps.append(&mut f.finally);
    Ok(f.steps)
}

/// One command as graphene steps. `rt`: the values set while the flow runs, when it does.
fn step(raw: &Value, scope: &Scope, rt: Option<&Live>) -> Result<Vec<Action>> {
    let (name, raw_val) = command(raw)?;
    let (own, kept) = own_part(&raw_val);
    let js = matches!(name.as_str(), "evalScript" | "assertTrue");
    if rt.is_none() && !js && (needs_run(&own, scope) || name == "pasteText") {
        return Ok(vec![Action::Late(Box::new(Late { step: raw.clone(), scope: Arc::new(scope.clone()) }))]);
    }
    let mut val = if js { own } else { expand_all(&own, scope, rt)? };
    if let Value::Mapping(m) = &mut val {
        m.extend(kept);
    }
    let timeout = get(&val, "timeout").and_then(parse_ms);
    let number = |k: &str| get(&val, k).and_then(plain).and_then(|s| s.trim().parse::<f64>().ok()).map(|n| n.max(0.0) as u64);
    let text = || val.as_str().map(str::to_string).or_else(|| plain(&val));
    // Commands about an app may name another than the flow's own.
    let named = text().or_else(|| get_str(&val, "appId")).filter(|a| *a != scope.app);
    let other = |a: Action| match &named {
        Some(app) => Action::InApp(app.clone(), Box::new(a)),
        None => a,
    };
    let a = match name.as_str() {
        "launchApp" => {
            let mut out = vec![];
            if get_bool(&val, "stopApp") != Some(false) {
                out.push(other(Action::Stop));
            }
            if get_bool(&val, "clearKeychain") == Some(true) {
                out.push(Action::ClearKeychain);
            }
            if get_bool(&val, "clearState") == Some(true) {
                out.push(other(Action::ClearState));
            }
            // (Maestro allows everything unless told otherwise.)
            out.push(other(permissions(get(&val, "permissions"))?));
            if let Some(args) = get(&val, "arguments") {
                out.push(Action::Arguments(crate::flow::arguments(args)?));
            }
            out.push(other(Action::Launch { clear_state: false }));
            return Ok(wrap(out, &val, false));
        }
        "stopApp" | "killApp" => other(Action::Stop),
        "clearState" => other(Action::ClearState),
        "clearKeychain" => Action::ClearKeychain,
        "setPermissions" => other(permissions(get(&val, "permissions"))?),
        "tapOn" | "doubleTapOn" | "longPressOn" => {
            let target = selector(&val)?;
            let delay = number("delay").unwrap_or(100);
            match (name.as_str(), number("repeat").unwrap_or(1)) {
                ("longPressOn", _) => Action::LongPress(target),
                ("doubleTapOn", _) => Action::MultiTap { target, times: 2, delay },
                (_, n) if n > 1 => Action::MultiTap { target, times: n as u32, delay },
                _ => Action::Tap(target),
            }
        }
        "inputText" => typed(text().or_else(|| get_str(&val, "text")).context("`text` is needed")?, &raw_val),
        n if n.starts_with("inputRandom") => {
            let len = get(&val, "length").and_then(parse_ms).unwrap_or(8) as usize;
            typed(random(n, len).with_context(|| format!("`{n}` is not supported"))?, &raw_val)
        }
        "pasteText" => typed(lookup("maestro.copiedText", scope, rt)?.context("nothing was copied (copyTextFrom)")?, &raw_val),
        "setClipboard" => {
            let t = text().or_else(|| get_str(&val, "text")).context("a text is needed")?;
            let quoted = serde_json::to_string(&t)?;
            Action::Script(script(&format!("maestro.copiedText = {quoted}"), scope)?)
        }
        "copyTextFrom" => Action::CopyText(selector(&val)?),
        "eraseText" => {
            let n = text().and_then(|t| t.trim().parse().ok()).or_else(|| number("charactersToErase").map(|n| n as usize));
            Action::EraseText(n.unwrap_or(50))
        }
        "hideKeyboard" => Action::HideKeyboard,
        "pressKey" => {
            let key = text().or_else(|| get_str(&val, "key")).unwrap_or_default();
            Action::Press(Key::parse(&key)?)
        }
        "back" => Action::Press(Key::Back),
        "scroll" => Action::SwipePoints { from: point("50%,50%"), to: point("50%,10%"), ms: 400 },
        "swipe" => {
            let ms = number("duration").unwrap_or(400);
            if let (Some(a), Some(b)) = (get_str(&val, "start"), get_str(&val, "end")) {
                Action::SwipePoints { from: point(&a), to: point(&b), ms }
            } else {
                let (from, to) = swipe_ends(direction(&val, None)?);
                match get(&val, "from") {
                    Some(el) => Action::SwipeFrom { from: selector(el)?, dir: direction(&val, None)?, ms },
                    None => Action::SwipePoints { from: point(from), to: point(to), ms },
                }
            }
        }
        "scrollUntilVisible" => Action::ScrollTo {
            target: selector(get(&val, "element").context("`element` is needed")?)?,
            // Named after what comes into view; graphene keeps the finger's direction.
            dir: match direction(&val, Some(Dir::Down))? {
                Dir::Down => Dir::Up,
                Dir::Up => Dir::Down,
                Dir::Left => Dir::Right,
                Dir::Right => Dir::Left,
            },
            max: crate::flow::SCROLLS,
        },
        "assertVisible" => Action::AssertVisible { target: selector(&val)?, timeout: timeout.or(Some(CHECK_MS)) },
        "assertNotVisible" => Action::AssertNotVisible { target: selector(&val)?, timeout: timeout.or(Some(CHECK_MS)) },
        "extendedWaitUntil" => match (get(&val, "visible"), get(&val, "notVisible")) {
            (Some(s), _) => Action::WaitFor { target: selector(s)?, timeout: timeout.or(Some(CHECK_MS)) },
            (_, Some(s)) => Action::AssertNotVisible { target: selector(s)?, timeout: timeout.or(Some(CHECK_MS)) },
            _ => bail!("`visible` or `notVisible` is needed"),
        },
        "waitForAnimationToEnd" => Action::WaitStill(timeout.unwrap_or(15_000)),
        "assertTrue" => {
            let code = text().or_else(|| get(&val, "condition").and_then(plain)).context("a condition is needed")?;
            Action::Check(script(&code, scope)?)
        }
        "runScript" => {
            let when = get(&val, "when").map(|w| conditions(w, scope, None)).transpose()?.unwrap_or_default();
            let run = Action::Script(script_file(&val, scope)?);
            if when.is_empty() { run } else { Action::Block(Box::new(Block { steps: vec![run], when, ..Default::default() })) }
        }
        "evalScript" => Action::Script(script(&text().or_else(|| get_str(&val, "script")).context("a script is needed")?, scope)?),
        "takeScreenshot" => {
            let n = text().or_else(|| get_str(&val, "path"));
            match get(&val, "cropOn") {
                Some(c) => Action::ScreenshotOf(n.context("`path` is needed")?, selector(c)?),
                None => Action::Screenshot(n),
            }
        }
        "assertScreenshot" => {
            let path = text().or_else(|| get_str(&val, "path")).context("`path` is needed")?;
            let least =
                match get(&val, "thresholdPercentage") {
                    None => 95.0,
                    Some(t) => {
                        let t = plain(t).unwrap_or_default();
                        t.trim().parse::<f64>().ok().filter(|n| (0.0..=100.0).contains(n)).with_context(|| {
                            format!("invalid thresholdPercentage for assertScreenshot: `{t}` is not a number from 0 to 100")
                        })?
                    }
                };
            let crop = get(&val, "cropOn").map(selector).transpose()?;
            Action::SameScreenshot { path: std::path::absolute(scope.dir.join(path))?, crop, least }
        }
        "startRecording" => Action::Record(Some(text().or_else(|| get_str(&val, "path")).context("`path` is needed")?)),
        "stopRecording" => Action::Record(None),
        "toggleAirplaneMode" => Action::ToggleNetwork,
        "travel" => {
            let mut points = vec![];
            for p in strings(get(&val, "points")) {
                let at = p.split_once(',').and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)));
                points.push(at.with_context(|| format!("`{p}` is not a latitude and a longitude"))?);
            }
            if points.len() < 2 {
                bail!("`points` needs two or more places");
            }
            let speed = number("speed").filter(|s| *s > 0).context("`speed` (metres a second) is needed")?;
            Action::Travel { points, speed: speed as f64 }
        }
        "openLink" => Action::OpenLink(text().or_else(|| get_str(&val, "link")).context("a link is needed")?),
        "setOrientation" => {
            let o = text().or_else(|| get_str(&val, "orientation")).unwrap_or_default().to_uppercase();
            let to = match o.as_str() {
                "PORTRAIT" => "portrait",
                "LANDSCAPE_LEFT" | "LANDSCAPE_RIGHT" => "landscape",
                o => bail!("the orientation `{o}` is not supported"),
            };
            Action::Device(vec![(Setting::Orientation, to.into())])
        }
        "setLocation" => {
            let at = |k: &str| get_str(&val, k).with_context(|| format!("`{k}` is needed"));
            Action::Location(at("latitude")?, at("longitude")?)
        }
        "setAirplaneMode" => {
            let on = text().or_else(|| get_str(&val, "value")).unwrap_or_default().to_lowercase();
            Action::Network(match on.as_str() {
                "enabled" | "true" => crate::network::Condition::Offline,
                "disabled" | "false" => crate::network::Condition::Normal,
                _ => bail!("setAirplaneMode is `enabled` or `disabled`"),
            })
        }
        "addMedia" => {
            let files = match &val {
                Value::Mapping(_) => strings(get(&val, "files")),
                v => strings(Some(v)),
            };
            let files: Vec<PathBuf> = files.iter().map(|f| scope.dir.join(f)).collect();
            if let Some(gone) = files.iter().find(|f| !f.is_file()) {
                bail!("{} does not exist", gone.display());
            }
            Action::AddMedia(files)
        }
        // graphene's own checks look for the same: cut-off and overlapping text, placeholders, blank screens…
        "assertNoDefectsWithAI" => Action::CheckUi,
        "runFlow" => {
            let when = get(&val, "when").map(|w| conditions(w, scope, None)).transpose()?.unwrap_or_default();
            let label = get_str(&val, "label").or_else(text).or_else(|| get_str(&val, "file"));
            let b = Block { steps: nested(&val, scope)?, when, label, ..Default::default() };
            return Ok(wrap(vec![Action::Block(Box::new(b))], &val, true));
        }
        "repeat" => {
            let b = Block {
                steps: nested(&val, scope)?,
                times: number("times").map(|n| n as u32),
                whilst: get(&val, "while").map(|w| conditions(w, scope, None)).transpose()?.unwrap_or_default(),
                label: get_str(&val, "label"),
                ..Default::default()
            };
            if b.times.is_none() && b.whilst.is_empty() {
                bail!("`times` or `while` is needed");
            }
            return Ok(wrap(vec![Action::Block(Box::new(b))], &val, true));
        }
        "retry" => {
            let retries = number("maxRetries").unwrap_or(1).min(3) as u32;
            let b = Block { steps: nested(&val, scope)?, retries, label: get_str(&val, "label"), ..Default::default() };
            return Ok(wrap(vec![Action::Block(Box::new(b))], &val, true));
        }
        o => bail!("the command `{o}` is not supported"),
    };
    let optional_by_default = name == "assertNoDefectsWithAI";
    if get(&val, "optional").is_none() && optional_by_default {
        return Ok(vec![a]);
    }
    Ok(wrap(vec![a], &val, false))
}

/// `label` and `optional`, which any command can have. A block already shows its label.
fn wrap(steps: Vec<Action>, val: &Value, block: bool) -> Vec<Action> {
    let optional = get_bool(val, "optional").unwrap_or(false);
    let label = if block { None } else { get_str(val, "label") };
    if !optional && label.is_none() {
        return steps;
    }
    vec![Action::Block(Box::new(Block { steps, optional, label, ..Default::default() }))]
}

/// Text to type, masked when it comes from a variable named like a secret.
fn typed(text: String, raw: &Value) -> Action {
    let secret = serde_yaml::to_string(raw).is_ok_and(|r| crate::util::mentions_secret_var(&r));
    let given = raw.as_str().map(str::to_string).or_else(|| get_str(raw, "text")).filter(|t| t.contains("${"));
    Action::Input { target: None, text, clear: false, enter: false, secret, given }
}

/// `inputRandomEmail` and the like.
fn random(kind: &str, len: usize) -> Option<String> {
    use std::hash::{BuildHasher, Hasher};
    let next = |n: usize| (std::collections::hash_map::RandomState::new().build_hasher().finish() % n as u64) as usize;
    let chars = |set: &str, n: usize| -> String { (0..n.clamp(1, 200)).filter_map(|_| set.chars().nth(next(set.len()))).collect() };
    let letters = "abcdefghijklmnopqrstuvwxyz";
    let pick = |list: &[&str]| list[next(list.len())].to_string();
    Some(match kind {
        "inputRandomText" => chars(letters, len),
        "inputRandomNumber" => format!("{}{}", chars("123456789", 1), if len > 1 { chars("0123456789", len - 1) } else { String::new() }),
        "inputRandomEmail" => format!("{}@example.com", chars(letters, 10)),
        "inputRandomPersonName" => {
            format!(
                "{} {}",
                pick(&["Asha", "Ben", "Chen", "Dana", "Elif", "Femi"]),
                pick(&["Rao", "Smith", "Li", "Costa", "Kaya", "Okafor"])
            )
        }
        "inputRandomCityName" => pick(&["Pune", "Lagos", "Lima", "Oslo", "Perth", "Osaka"]),
        "inputRandomCountryName" => pick(&["India", "Nigeria", "Peru", "Norway", "Australia", "Japan"]),
        "inputRandomColorName" => pick(&["red", "green", "blue", "yellow", "purple", "orange"]),
        _ => return None,
    })
}

/// The flows of a folder of Maestro tests, as `maestro test <folder>` picks them: the files in the folder itself
/// (those in its subfolders are run by other flows), or what its `config.yaml` says. `None` for other folders.
pub fn workspace(dir: &Path) -> Option<Vec<PathBuf>> {
    let yaml = |p: &Path| matches!(p.extension().and_then(|e| e.to_str()), Some("yaml" | "yml"));
    let config = ["config.yaml", "config.yml"].iter().map(|n| dir.join(n)).find(|p| p.is_file());
    let cfg = config
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_yaml::from_str::<Value>(&t).ok())
        .filter(|v| ["flows", "includeTags", "excludeTags", "executionOrder"].iter().any(|k| get(v, k).is_some()));
    let top: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| yaml(p) && p.is_file()).collect();
    let is_compatible = |p: &Path| std::fs::read_to_string(p).is_ok_and(|t| is_flow(&t));
    if cfg.is_none() && !top.iter().any(|p| is_compatible(p)) {
        return None;
    }
    let cfg = cfg.unwrap_or(Value::Null);
    let mut patterns = strings(get(&cfg, "flows"));
    if patterns.iter().all(|p| p.starts_with('!')) {
        patterns.insert(0, "*".into());
    }
    let mut all = vec![];
    walk(dir, &mut all, 0);
    let (include, exclude) = (strings(get(&cfg, "includeTags")), strings(get(&cfg, "excludeTags")));
    let order = get(&cfg, "executionOrder").map(|o| strings(get(o, "flowsOrder"))).unwrap_or_default();
    let mut out: Vec<(usize, PathBuf)> = vec![];
    for p in all.into_iter().filter(|p| yaml(p) && Some(p) != config.as_ref()) {
        let rel = p.strip_prefix(dir).unwrap_or(&p).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        let hit = |pat: &str| {
            let pat = pat.trim_start_matches("./").trim_end_matches('/');
            // (A folder stands for the flows in it.)
            glob(pat, &rel) || !pat.contains('*') && glob(&format!("{pat}/*"), &rel)
        };
        let (no, yes): (Vec<&String>, Vec<&String>) = patterns.iter().partition(|x| x.starts_with('!'));
        if !yes.iter().any(|x| hit(x)) || no.iter().any(|x| hit(&x[1..])) {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        // (A file that is broken is kept: the run says what is wrong with it.)
        let head = documents(&text).ok().and_then(|d| d.first().cloned()).unwrap_or(Value::Null);
        let tags = strings(get(&head, "tags"));
        if !include.is_empty() && !tags.iter().any(|t| include.contains(t)) || tags.iter().any(|t| exclude.contains(t)) {
            continue;
        }
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let name = get_str(&head, "name").unwrap_or_default();
        let place = order.iter().position(|o| *o == stem || *o == name).unwrap_or(usize::MAX);
        out.push((place, p));
    }
    out.sort();
    Some(out.into_iter().map(|(_, p)| p).collect())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    for p in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        if !p.is_dir() {
            out.push(p);
        } else if depth < 8 && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.') || n == "node_modules") {
            walk(&p, out, depth + 1);
        }
    }
}

/// `*` within a folder's name, `**` across folders.
fn glob(pat: &str, path: &str) -> bool {
    fn part(p: &[char], s: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') => (0..=s.len()).any(|i| part(&p[1..], &s[i..])),
            Some('?') => !s.is_empty() && part(&p[1..], &s[1..]),
            Some(c) => s.first() == Some(c) && part(&p[1..], &s[1..]),
        }
    }
    fn parts(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|i| parts(&p[1..], &s[i..])) || p.len() == 1,
            Some(x) => {
                let name = |t: &str| t.chars().collect::<Vec<_>>();
                !s.is_empty() && part(&name(x), &name(s[0])) && parts(&p[1..], &s[1..])
            }
        }
    }
    parts(&pat.split('/').collect::<Vec<_>>(), &path.split('/').collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("graphene-compat-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (f, text) in files {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        dir
    }

    fn one(cmd: &str) -> Result<Vec<Action>> {
        Ok(parse(&format!("appId: com.example\n---\n{cmd}\n"), None)?.steps)
    }

    fn said(cmd: &str) -> String {
        one(cmd).unwrap_or_else(|e| panic!("{cmd}: {e:#}")).iter().map(Action::describe).collect::<Vec<_>>().join("; ")
    }

    #[test]
    fn tells_maestro_flows_from_its_own() {
        assert!(is_flow("appId: com.example\n---\n- launchApp\n"));
        assert!(is_flow("appId: com.example\ntags:\n  - smoke\n--- \n- tapOn: \"Sign in\"\n"));
        let broken = "appId: com.example\n---\n- tapOn: ${'a: ' + b}\n";
        assert!(is_flow(broken));
        assert!(format!("{:#}", parse(broken, None).unwrap_err()).contains("line 3"));
        assert!(!is_flow("name: Sign in\nsteps:\n  - launch\n"));
        assert!(!is_flow("---\nname: Sign in\nsteps:\n  - launch\n"));
        assert!(!is_flow("- launch\n- tap: Sign in\n"));
    }

    #[test]
    fn reads_commands() {
        for (cmd, want) in [
            ("- launchApp", "Stop app; Permissions: all allow; Launch app"),
            (
                "- launchApp:\n    clearState: true\n    permissions: { camera: deny }",
                "Stop app; Clear the app's data; Permissions: camera deny; Launch app",
            ),
            ("- launchApp:\n    stopApp: false", "Permissions: all allow; Launch app"),
            ("- tapOn: Sign in", "Tap \"Sign in\""),
            ("- tapOn:\n    id: \"row_.*\"\n    index: 2\n    enabled: true", "Tap id=row_.* enabled [2]"),
            ("- tapOn:\n    text: Delete\n    below: Order 7", "Tap \"Delete\" below (\"Order 7\")"),
            ("- tapOn:\n    point: 50%, 20%", "Tap point(50%, 20%)"),
            ("- tapOn:\n    text: Add\n    repeat: 3", "Tap \"Add\" 3 times"),
            ("- launchApp: com.other", "Stop app (com.other); Permissions: all allow (com.other); Launch app (com.other)"),
            (
                "- launchApp:\n    arguments: { mock: true, count: 3 }",
                "Stop app; Permissions: all allow; Launch with mock: true, count: 3; Launch app",
            ),
            ("- stopApp: com.other", "Stop app (com.other)"),
            ("- stopApp: com.example", "Stop app"),
            ("- pressKey: volume up", "Press Volume up"),
            ("- assertScreenshot: home.png", "Verify the screen looks like home.png"),
            ("- startRecording: login", "Start recording \"login\""),
            ("- tapOn:\n    traits: square\n    rightOf: Home", "Tap right of (\"Home\") any square"),
            ("- doubleTapOn: Photo", "Double-tap \"Photo\""),
            ("- inputText: 250", "Type \"250\""),
            ("- eraseText", "Erase up to 50 characters"),
            ("- eraseText: 5", "Erase up to 5 characters"),
            ("- pressKey: Enter", "Press Enter"),
            ("- back", "Press Back"),
            ("- scroll", "Swipe point(50%,50%) → point(50%,10%)"),
            ("- swipe:\n    direction: LEFT", "Swipe point(90%,50%) → point(10%,50%)"),
            ("- swipe:\n    from: { id: card }\n    direction: LEFT", "Swipe left from id=card"),
            ("- scrollUntilVisible:\n    element: Terms", "Scroll to \"Terms\""),
            ("- extendedWaitUntil:\n    notVisible: Loading\n    timeout: 20000", "Verify \"Loading\" is not visible"),
            ("- assertVisible:\n    text: Pay\n    label: The total can be paid", "The total can be paid"),
            ("- tapOn:\n    text: Not now\n    optional: true", "Tap \"Not now\""),
            ("- repeat:\n    times: 2\n    commands:\n      - back", "2 times: Press Back"),
            ("- runFlow:\n    when: { visible: Skip }\n    commands:\n      - tapOn: Skip", "If \"Skip\" is visible: Tap \"Skip\""),
        ] {
            assert_eq!(said(cmd), want, "{cmd}");
        }
    }

    #[test]
    #[cfg(feature = "js")]
    fn says_what_it_cannot_do() {
        for (cmd, name) in [
            ("- runScript: login.js", "runScript"),
            ("- travel: {}", "travel"),
            ("- tapOn: { css: \".x\" }", "css"),
            ("- pressKey: hyperspace", "hyperspace"),
            ("- evalScript: ${output.x = }", "evalScript"),
            ("- assertScreenshot: { path: a.png, thresholdPercentage: most }", "thresholdPercentage"),
            ("- travel: { points: [\"1,2\", \"here\"], speed: 5 }", "here"),
            ("- tapOn: {}", "selector"),
            ("- repeat: { commands: [back] }", "times"),
            ("- inputText: ${NO_SUCH_VARIABLE_HERE}", "NO_SUCH_VARIABLE_HERE"),
        ] {
            let e = format!("{:#}", one(cmd).expect_err(cmd));
            assert!(e.contains(name) && e.contains("command 1"), "{e}");
        }
        assert_eq!(parse("url: https://example.com\n---\n- launchApp\n", None).unwrap().app.as_deref(), Some("https://example.com"));
    }

    #[test]
    #[cfg(feature = "js")]
    fn runs_other_flows_with_their_variables_and_hooks() {
        let login = "appId: com.example\nenv:\n  ROLE: ${ROLE || 'guest'}\n---\n- tapOn: ${ROLE}\n- runFlow: deep/more.yaml\n";
        let dir = folder(
            "nested",
            &[
                (
                    "a.yaml",
                    "appId: ${APP || 'com.example'}\nname: Buy\ntags: [smoke]\nonFlowStart:\n  - runFlow: sub/login.yaml\nonFlowComplete:\n  - stopApp\n---\n- runFlow:\n    file: sub/login.yaml\n    env: { ROLE: admin }\n- tapOn: Buy\n",
                ),
                ("sub/login.yaml", login),
                ("sub/deep/more.yaml", "appId: com.example\n---\n- back\n"),
                ("loop.yaml", "appId: com.example\n---\n- runFlow: loop.yaml\n"),
            ],
        );
        let load = |n: &str| parse(&std::fs::read_to_string(dir.join(n)).unwrap(), Some(&dir.join(n)));
        let f = load("a.yaml").unwrap();
        assert_eq!((f.name.as_str(), f.app.as_deref(), f.tags.len(), f.imported), ("Buy", Some("com.example"), 1, true));
        assert!(matches!(f.finally.as_slice(), [Action::Stop]));
        let first: Vec<String> =
            f.steps.iter().filter_map(|a| if let Action::Block(b) = a { Some(b.steps[0].describe()) } else { None }).collect();
        assert_eq!(first, ["Tap \"guest\"", "Tap \"admin\""]);
        assert!(format!("{:#}", load("loop.yaml").unwrap_err()).contains("without end"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(feature = "js")]
    fn values_of_the_run_wait_for_it() {
        let steps = one("- copyTextFrom: { id: total }\n- inputText: ${'Paid ' + maestro.copiedText}\n- pasteText\n- assertTrue: ${maestro.copiedText == '250'}").unwrap();
        let rt = Live { values: Vars::from([("maestro.copiedText".to_string(), "250".to_string())]), js: Js::default() };
        let typed = |a: &Action| {
            let Action::Late(l) = a else { panic!("{a:?}") };
            l.resolve(&rt).unwrap()[0].describe()
        };
        assert_eq!((typed(&steps[1]), typed(&steps[2])), ("Type \"Paid 250\"".into(), "Type \"250\"".into()));
        assert!(matches!(&steps[3], Action::Check(s) if s.code == "maestro.copiedText == '250'"));
    }

    #[test]
    #[cfg(feature = "js")]
    fn runs_scripts_and_shares_what_they_set() {
        let dir = folder(
            "scripts",
            &[
                (
                    "a.yaml",
                    "appId: com.example\nenv:\n  NAME: john\n  BUTTON: \"${maestro.platform == 'ios' ? 'Done' : 'OK'}\"\n---\n\
                     - runScript: { file: js/user.js, env: { AGE: 41 } }\n- inputText: ${output.user.name + (output.user.age + 1)}\n\
                     - tapOn: ${BUTTON}\n- runFlow:\n    when: { visible: \"${output.user.name}\" }\n    commands:\n      \
                     - evalScript: ${output.user.name = 'X'}\n      - tapOn: ${output.user.name}\n",
                ),
                ("js/user.js", "const age = Number(AGE)\noutput.user = { name: NAME.toUpperCase(), age }\n"),
                ("gone.yaml", "appId: com.example\n---\n- runScript: js/none.js\n"),
                ("wrong.yaml", "appId: com.example\n---\n- runScript: js/wrong.js\n"),
                ("js/wrong.js", "output.x = {\n"),
            ],
        );
        let load = |n: &str| parse(&std::fs::read_to_string(dir.join(n)).unwrap(), Some(&dir.join(n)));
        let f = load("a.yaml").unwrap();
        let values = Vars::from([("maestro.platform".to_string(), "ios".to_string())]);
        let live = Live { values, js: Js::default() };
        let Action::Script(x) = &f.steps[0] else { panic!("{:?}", f.steps[0]) };
        assert_eq!(f.steps[0].describe(), "Run user.js");
        x.run(&live).unwrap();
        let late = |a: &Action| {
            let Action::Late(l) = a else { panic!("{a:?}") };
            l.resolve(&live).unwrap()[0].describe()
        };
        assert_eq!((late(&f.steps[1]), late(&f.steps[2])), ("Type \"JOHN42\"".into(), "Tap \"Done\"".into()));
        // Conditions and the steps under them are worked out when the flow gets to them.
        let Action::Block(b) = &f.steps[3] else { panic!("{:?}", f.steps[3]) };
        let Cond::Late(c) = &b.when[0] else { panic!("{:?}", b.when) };
        assert_eq!(c.conditions(&live).unwrap()[0].describe(), "\"JOHN\" is visible");
        let Action::Script(x) = &b.steps[0] else { panic!("{:?}", b.steps) };
        x.run(&live).unwrap();
        assert_eq!(late(&b.steps[1]), "Tap \"X\"");
        assert!(format!("{:#}", load("gone.yaml").unwrap_err()).contains("none.js"));
        assert!(format!("{:#}", load("wrong.yaml").unwrap_err()).contains("wrong.js"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn picks_the_flows_of_a_folder_as_maestro_does() {
        let flow = |tags: &str| format!("appId: com.example\ntags: [{tags}]\n---\n- launchApp\n");
        let (a, b, c) = (flow("smoke"), flow("smoke, slow"), flow(""));
        let dir = folder("plain", &[("b.yaml", &a), ("a.yaml", &a), ("sub/login.yaml", &c)]);
        let names = |d: &Path| -> Vec<String> {
            let of = |p: &PathBuf| p.strip_prefix(d).unwrap().to_string_lossy().replace('\\', "/");
            workspace(d).unwrap().iter().map(of).collect()
        };
        assert_eq!(names(&dir), ["a.yaml", "b.yaml"]);
        std::fs::remove_dir_all(dir).unwrap();
        let cfg = "flows:\n  - \"**\"\n  - \"!sub/**\"\nincludeTags: [smoke]\nexcludeTags: [slow]\nexecutionOrder:\n  flowsOrder: [z]\n";
        let dir = folder(
            "config",
            &[("config.yaml", cfg), ("a.yaml", &a), ("b.yaml", &b), ("x/z.yaml", &a), ("x/c.yaml", &c), ("sub/d.yaml", &a)],
        );
        assert_eq!(names(&dir), ["x/z.yaml", "a.yaml"]);
        std::fs::remove_dir_all(dir).unwrap();
        let own = folder("own", &[("a.yaml", "name: x\nsteps:\n  - launch\n")]);
        assert!(workspace(&own).is_none());
        std::fs::remove_dir_all(own).unwrap();
    }
}
