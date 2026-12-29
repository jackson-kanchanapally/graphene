//! `graphene init`: project config, examples and AI-harness wiring.

use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const HARNESSES: &[&str] = &["claude", "codex", "opencode", "cursor", "gemini", "agents", "antigravity"];

const SKILL: &str = include_str!("../integrations/SKILL.md");
const AGENTS_SECTION: &str = include_str!("../integrations/AGENTS.section.md");
/// Plain text only: it goes into TOML and YAML unescaped.
const COMMAND_DESCRIPTION: &str =
    "Test the app or web app or make a PDF with graphene (test, pdf, explore, run, bug, findings, fix, compare, publish, devices, help)";
const CONFIG_TEMPLATE: &str = include_str!("../graphene.example.yaml");
const EXAMPLE_FLOW: &str = include_str!("../examples/flows/login.yaml");
const EXAMPLE_SCENARIO: &str = include_str!("../examples/scenarios/checkout.md");

fn command() -> String {
    // Prefer the bare name when it's on PATH (portable configs), else absolute path.
    if crate::util::which("graphene").is_some() {
        return "graphene".into();
    }
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "graphene".into())
}

/// The skill's instructions (without frontmatter) behind the typed request, so every harness gets the same verbs.
fn command_prompt(args: &str) -> String {
    let body = SKILL.splitn(3, "---\n").nth(2).unwrap_or(SKILL).trim_start();
    format!("The user typed: /graphene {args}\n\n{body}")
}

/// Gemini CLI custom command (`.gemini/commands/graphene.toml`).
fn gemini_command() -> String {
    let prompt = command_prompt("{{args}}");
    // A TOML literal string keeps the prompt verbatim (no escapes).
    debug_assert!(!prompt.contains("'''"));
    format!("description = \"{COMMAND_DESCRIPTION}\"\nprompt = '''\n{prompt}'''\n")
}

/// OpenCode custom command (`.opencode/commands/graphene.md`).
fn opencode_command() -> String {
    format!("---\ndescription: {COMMAND_DESCRIPTION}\n---\n\n{}", command_prompt("$ARGUMENTS"))
}

/// Cursor command (`.cursor/commands/graphene.md`): plain Markdown, no frontmatter or placeholders.
fn cursor_command() -> String {
    format!("# graphene\n\n{}", command_prompt("(the text after /graphene in the message)"))
}

fn write_new(path: &Path, content: &str, force: bool, log: &mut Vec<String>) -> Result<()> {
    if path.exists() && !force {
        log.push(format!("  kept      {}", path.display()));
        return Ok(());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, content)?;
    log.push(format!("  wrote     {}", path.display()));
    Ok(())
}

/// Merge `{ <key>: { graphene: entry } }` into a JSON config file. A file graphene cannot read as plain JSON (one
/// with comments or trailing commas, as Cursor, OpenCode and VS Code allow) is left as it is, never replaced: the
/// entry to add is named instead.
fn merge_json(path: &Path, key: &str, entry: Value, log: &mut Vec<String>) -> Result<()> {
    let leave = |why: &str, log: &mut Vec<String>| {
        let add = serde_json::to_string(&json!({ key: { "graphene": entry.clone() } })).unwrap_or_default();
        log.push(format!("  left      {} as it is ({why}): add graphene to it yourself: {add}", path.display()));
        Ok(())
    };
    let mut root: Value = if path.exists() {
        match serde_json::from_str(&std::fs::read_to_string(path)?) {
            Ok(v) => v,
            Err(_) => return leave("not plain JSON: comments or trailing commas?", log),
        }
    } else {
        json!({})
    };
    let Some(obj) = root.as_object_mut() else { return leave("its top level is not an object", log) };
    let section = obj.entry(key).or_insert_with(|| json!({}));
    let Some(section) = section.as_object_mut() else { return leave(&format!("its `{key}` is not an object"), log) };
    if section.get("graphene") == Some(&entry) {
        log.push(format!("  kept      {}", path.display()));
        return Ok(());
    }
    section.insert("graphene".into(), entry);
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&root)? + "\n")?;
    log.push(format!("  updated   {}", path.display()));
    Ok(())
}

fn upsert_marked(path: &Path, section: &str, log: &mut Vec<String>) -> Result<()> {
    const START: &str = "<!-- graphene:start -->";
    const END: &str = "<!-- graphene:end -->";
    let block = format!("{START}\n{}\n{END}\n", section.trim());
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let new = match (existing.find(START), existing.find(END)) {
        (Some(a), Some(b)) if b > a => format!("{}{}{}", &existing[..a], block, existing[b + END.len()..].trim_start_matches('\n')),
        _ if existing.is_empty() => block,
        _ => format!("{}\n\n{}", existing.trim_end(), block),
    };
    std::fs::write(path, new)?;
    log.push(format!("  updated   {}", path.display()));
    Ok(())
}

/// What `init` finds out about the project from its sources. The id of an app that is there, but whose id could not be
/// told from its project, is [`EXAMPLE_APP`].
#[derive(Debug, Default, PartialEq)]
struct Detected {
    android: Option<String>,
    ios: Option<String>,
    web: Option<WebProject>,
    /// The folders with the apps' code, relative to the project folder.
    sources: Vec<String>,
}

/// A web app: where it is when it runs on this computer, and the command that starts it.
#[derive(Debug, Clone, Default, PartialEq)]
struct WebProject {
    url: String,
    start: Option<String>,
}

/// The port in a command (`--port 4000`, `-p 4000`, `PORT=4000`) or a config file (`port: 4000`).
fn port_in(text: &str) -> Option<u16> {
    let re = regex_lite::Regex::new(r"(?i)(?:--port[ =]|(?:^|\s)-p[ =]?|\bport\s*[:=]\s*)(\d{4,5})\b").unwrap();
    re.captures(text).and_then(|c| c[1].parse().ok())
}

/// What serves the pages of a web project, and the port it uses unless told otherwise.
const WEB_TOOLS: &[(&str, u16)] = &[
    ("next", 3000),
    ("nuxt", 3000),
    ("@angular/cli", 4200),
    ("@angular/core", 4200),
    ("astro", 4321),
    ("gatsby", 8000),
    ("react-scripts", 3000),
    ("@vue/cli-service", 8080),
    ("ember-cli", 4200),
    ("@remix-run/dev", 5173),
    ("@sveltejs/kit", 5173),
    ("vite", 5173),
    ("parcel", 1234),
    ("webpack-dev-server", 8080),
];
/// The same for documentation: the website of a project that is something else, as often as not.
const SITE_TOOLS: &[(&str, u16)] = &[("@docusaurus/core", 3000), ("vitepress", 5173), ("@11ty/eleventy", 8080)];

/// Tools whose command is not called as their package is.
const SCRIPT_NAMES: &[(&str, &str)] = &[
    ("ng", "@angular/cli"),
    ("vue-cli-service", "@vue/cli-service"),
    ("ember", "ember-cli"),
    ("remix", "@remix-run/dev"),
    ("docusaurus", "@docusaurus/core"),
    ("eleventy", "@11ty/eleventy"),
];

/// The web app in a folder, told from its files; with `site`, a documentation site. `rel` is the folder relative to
/// the project's.
fn web_project(dir: &Path, rel: &str, site: bool) -> Option<WebProject> {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    let has = |f: &str| dir.join(f).exists();
    let found = |port: u16, start: String| {
        let folder = if rel.contains(' ') { format!("\"{rel}\"") } else { rel.to_string() };
        let start = if rel.is_empty() { start } else { format!("cd {folder} && {start}") };
        Some(WebProject { url: format!("http://localhost:{port}"), start: Some(start) })
    };
    if let Ok(p) = serde_json::from_str::<Value>(&read("package.json")) {
        let deps = ["dependencies", "devDependencies"].into_iter().filter_map(|k| p[k].as_object()).flat_map(|o| o.keys());
        let deps: Vec<&str> = deps.map(String::as_str).collect();
        // (An app for phones may have a page in a browser too; that is for its developers to say.)
        let phone = deps.iter().any(|d| ["react-native", "expo", "@capacitor/core", "@ionic/react"].contains(d));
        let one_of = |tools: &[(&str, u16)]| tools.iter().find(|(t, _)| deps.contains(t)).map(|(_, port)| *port);
        let script = ["dev", "start", "serve", "develop"].into_iter().find(|s| p["scripts"][s].is_string());
        // A tool installed for the whole of a monorepo is named only in the script that runs it: `"dev": "vite"`.
        let runs = |tools: &[(&str, u16)]| {
            let line = p["scripts"][script?].as_str()?;
            line.split_whitespace().find_map(|w| {
                let w = w.rsplit('/').next().unwrap_or(w);
                let package = SCRIPT_NAMES.iter().find(|(name, _)| *name == w).map_or(w, |(_, package)| package);
                tools.iter().find(|(t, _)| *t == package).map(|(_, port)| *port)
            })
        };
        let docs = one_of(SITE_TOOLS).or_else(|| runs(SITE_TOOLS));
        let tool = if site { docs } else { one_of(WEB_TOOLS).or_else(|| runs(WEB_TOOLS)).filter(|_| docs.is_none()) };
        // A server of its own that has pages to show.
        let own = || {
            let pages = ["public", "views", "static", "index.html"].iter().any(|f| has(f));
            let server = deps.iter().any(|d| ["express", "koa", "fastify", "hono", "@hapi/hapi"].contains(d));
            (pages && server && !site).then_some(3000)
        };
        // The project's own server: `"dev": "node server.js"`. Its file says the port.
        let program = || {
            let line = p["scripts"][script?].as_str()?;
            let mut words = line.split_whitespace().skip_while(|w| !["node", "nodemon", "tsx", "ts-node", "bun", "deno"].contains(w));
            words.next()?;
            let file = words.find(|w| [".js", ".mjs", ".cjs", ".ts", ".mts"].iter().any(|e| w.ends_with(e)))?;
            let text = read(file);
            let serves = [".listen(", "serve(", "Deno.serve"].iter().any(|s| text.contains(s));
            let re = regex_lite::Regex::new(r"(?i)(?:\.listen\(\s*|port\b[^\n\d]{0,24}?)(\d{4,5})\b").ok()?;
            // (A server without pages is the backend of some app, not an app.)
            let pages = ["public", "views", "static", "index.html"].iter().any(|f| has(f)) || text.contains("text/html");
            (serves && pages && !site).then(|| re.captures(&text).and_then(|c| c[1].parse().ok()).unwrap_or(3000))
        };
        if let (false, Some(usual), Some(script)) = (phone, tool.or_else(program).or_else(own), script) {
            let config = ["vite.config.ts", "vite.config.js", "vite.config.mjs", "astro.config.mjs", "nuxt.config.ts"].map(read).join("\n");
            let port = port_in(p["scripts"][script].as_str().unwrap_or_default()).or_else(|| port_in(&config)).unwrap_or(usual);
            let runner = [("pnpm-lock.yaml", "pnpm"), ("yarn.lock", "yarn"), ("bun.lock", "bun run"), ("bun.lockb", "bun run")];
            let runner = runner.iter().find(|(f, _)| has(f)).map_or("npm run", |(_, r)| r);
            return found(port, format!("{runner} {script}"));
        }
    }
    if site {
        if (has("hugo.toml") || has("config.toml")) && has("content") {
            return found(1313, "hugo server".into());
        }
        if has("_config.yml") && has("Gemfile") {
            return found(4000, "bundle exec jekyll serve".into());
        }
        return None;
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    if has("manage.py") {
        return found(8000, format!("{python} manage.py runserver"));
    }
    if has("bin/rails") && has("config/routes.rb") {
        return found(3000, "bin/rails server".into());
    }
    if has("artisan") {
        return found(8000, "php artisan serve".into());
    }
    if read("mix.exs").contains(":phoenix") {
        return found(4000, "mix phx.server".into());
    }
    if ["app.py", "wsgi.py"].iter().any(|f| read(f).contains("Flask(")) {
        // (Not 5000, which macOS uses itself.)
        return found(5001, "flask run --port 5001".into());
    }
    None
}

/// The app's bundle id in an Xcode project: that of the target with an app icon where there is one, not of a framework
/// or a test. An id set through a variable (`$(APP_ID)`) is looked up in the target's settings and in `values`.
fn bundle_id(project: &str, values: &HashMap<String, String>) -> Option<String> {
    let re = regex_lite::Regex::new(r#"PRODUCT_BUNDLE_IDENTIFIER\s*=\s*"?([^";\n]+)"?\s*;"#).unwrap();
    let var = regex_lite::Regex::new(r"\$[({](\w+)(?::(\w+))?[)}]").unwrap();
    let mut found: Vec<(u8, String)> = vec![];
    for settings in project.split("buildSettings = {").skip(1) {
        let settings = settings.split("\n\t\t\t};").next().unwrap_or(settings);
        let Some(c) = re.captures(settings) else { continue };
        let mut id = c[1].trim().to_string();
        // (A variable may be made of others.)
        for _ in 0..4 {
            let Some(v) = var.captures(&id) else { break };
            let own = regex_lite::Regex::new(&format!(r#"(?m)^\s*{}\s*=\s*"?([^";\n]+)"?\s*;"#, &v[1])).unwrap();
            let Some(value) = own.captures(settings).map(|c| c[1].trim().to_string()).or_else(|| values.get(&v[1]).cloned()) else {
                break;
            };
            // (What an id may not contain becomes a hyphen in it: "My App" is "My-App".)
            let in_id = |c: char| if c.is_ascii_alphanumeric() || "$(){}:_.-".contains(c) { c } else { '-' };
            let value =
                if v.get(2).is_some_and(|m| m.as_str() == "rfc1034identifier") { value.chars().map(in_id).collect() } else { value };
            id = id.replace(&v[0], &value);
        }
        let test = id.to_lowercase().contains("test") || settings.contains("TEST_HOST") || settings.contains("TEST_TARGET_NAME");
        if id.contains('$') || id.contains(char::is_whitespace) || test || settings.contains("DYLIB_INSTALL_NAME_BASE") {
            continue;
        }
        found.push((if settings.contains("ASSETCATALOG_COMPILER_APPICON_NAME") { 0 } else { 1 }, id));
    }
    found.into_iter().min_by_key(|(rank, _)| *rank).map(|(_, id)| id)
}

/// Best-effort detection of the app ids and the code's folders from the project sources.
fn detect(root: &Path) -> Detected {
    const SKIP: &[&str] = &["node_modules", "build", "Pods", "Carthage", "target", "DerivedData"];
    let re_expo = regex_lite::Regex::new(r#"\b(bundleIdentifier|package)["']?\s*:\s*["']([\w.\-]+\.[\w.\-]+)["']"#).unwrap();
    let re_android = regex_lite::Regex::new(r#"applicationId\s*=?\s*["']([\w.]+)["']"#).unwrap();
    let re_value = regex_lite::Regex::new(r"(?m)^\s*(\w+)\s*=\s*([^\s/;]+)").unwrap();
    // The folder with the code of the app whose native project is in `dir`. The code of a React Native or Flutter app
    // is beside its native projects, and that of an Android app may be spread over the modules of its build.
    let source = |dir: &Path| -> PathBuf {
        let up = |files: &[&str]| dir.ancestors().take_while(|d| d.starts_with(root)).find(|d| files.iter().any(|f| d.join(f).is_file()));
        up(&["package.json", "pubspec.yaml"]).or_else(|| up(&["settings.gradle", "settings.gradle.kts"])).unwrap_or(dir).to_path_buf()
    };
    let mut sources: Vec<PathBuf> = vec![];
    // Ids in the config of an Expo app, which may have no native projects.
    let mut expo: HashMap<String, (String, PathBuf)> = HashMap::new();
    let mut out = Detected::default();
    let mut projects: Vec<(PathBuf, String)> = vec![];
    let mut values: HashMap<String, String> = HashMap::new();
    // Nearest folders first: the app is closer to the top than what it is built from.
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    let mut budget = 8000;
    let mut site: Option<(WebProject, PathBuf)> = None;
    while let Some((dir, depth)) = queue.pop_front() {
        if out.web.is_none() && depth <= 3 {
            let rel = dir.strip_prefix(root).unwrap_or(&dir).to_string_lossy().replace('\\', "/");
            out.web = web_project(&dir, &rel, false);
            if out.web.is_some() {
                sources.push(dir.clone());
            }
            site = site.or_else(|| Some((web_project(&dir, &rel, true)?, dir.clone())));
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            budget -= 1;
            if budget == 0 {
                queue.clear();
                break;
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            if p.is_dir() {
                let asset = [".xcassets", ".xcframework", ".framework", ".bundle", ".lproj"].iter().any(|x| name.ends_with(x));
                if depth < 5 && !name.starts_with('.') && !asset && !SKIP.contains(&name.as_str()) {
                    queue.push_back((p, depth + 1));
                }
            } else if out.android.is_none() && (name == "build.gradle" || name == "build.gradle.kts") {
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                if text.contains("applicationId") {
                    out.android = Some(re_android.captures(&text).map_or(EXAMPLE_APP.into(), |c| c[1].to_string()));
                    sources.push(source(&dir));
                }
            } else if name == "project.pbxproj" {
                projects.push((p.clone(), std::fs::read_to_string(&p).unwrap_or_default()));
            } else if ["app.json", "app.config.js", "app.config.ts"].contains(&name.as_str()) {
                for c in re_expo.captures_iter(&std::fs::read_to_string(&p).unwrap_or_default()) {
                    expo.entry(c[1].to_string()).or_insert_with(|| (c[2].to_string(), source(&dir)));
                }
            } else if name.ends_with(".xcconfig") {
                for c in re_value.captures_iter(&std::fs::read_to_string(&p).unwrap_or_default()) {
                    values.entry(c[1].to_string()).or_insert_with(|| c[2].to_string());
                }
            }
        }
    }
    // (<folder>/App.xcodeproj/project.pbxproj)
    let mut ios = projects.iter().filter_map(|(p, text)| Some((bundle_id(text, &values), p.parent()?.parent()?)));
    let first = ios.next();
    if let Some((id, dir)) = first.iter().cloned().chain(ios).find(|(id, _)| id.is_some()) {
        out.ios = id;
        sources.push(source(dir));
    }
    for (id, key) in [(&mut out.android, "package"), (&mut out.ios, "bundleIdentifier")] {
        if let Some((found, dir)) = expo.get(key).filter(|_| id.as_ref().is_none_or(|id| id == EXAMPLE_APP)) {
            *id = Some(found.clone());
            sources.push(dir.clone());
        }
    }
    if let (None, Some((_, dir))) = (&out.ios, first) {
        out.ios = Some(EXAMPLE_APP.into());
        sources.push(source(dir));
    }
    if out == Detected::default() {
        if let Some((found, dir)) = site {
            out.web = Some(found);
            sources.push(dir);
        } else if let Some(page) =
            ["index.html", "public/index.html", "src/index.html", "dist/index.html"].iter().find(|f| root.join(f).is_file())
        {
            // Pages without anything that serves them.
            out.web = Some(WebProject { url: page.to_string(), start: None });
            sources.push(root.to_path_buf());
        }
    }
    // (A folder in another one is searched with it.)
    let top = |d: &PathBuf| !sources.iter().any(|o| o != d && d.starts_with(o));
    for dir in sources.iter().filter(|d| top(d)) {
        let rel = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().replace('\\', "/");
        let rel = if rel.is_empty() { ".".to_string() } else { rel };
        if !out.sources.contains(&rel) {
            out.sources.push(rel);
        }
    }
    out
}

/// The app id of the template: one that is still to be filled in.
pub const EXAMPLE_APP: &str = "com.example.app";

/// The config for a project: the template with what was found out about it. A platform the project has no app for is
/// commented out when there is one for the other.
fn config_text(root: &Path, d: &Detected) -> String {
    let mut text = CONFIG_TEMPLATE.to_string();
    if let Some(name) = root.file_name().map(|n| n.to_string_lossy().replace(['"', '\\'], "")) {
        text = text.replace(": My App\n", &format!(": \"{name}\"\n"));
    }
    for (head, key, id) in [("  android:\n", "package", &d.android), ("  ios:\n", "bundle_id", &d.ios)] {
        let line = format!("    {key}: {EXAMPLE_APP}\n");
        match id {
            Some(id) => text = text.replace(&line, &format!("    {key}: {id}\n")),
            None if d.android.is_some() || d.ios.is_some() || d.web.is_some() => {
                text = text.replace(&format!("{head}{line}"), &format!("  #{}    #{}", &head[1..], &line[3..]));
            }
            None => {}
        }
    }
    if let Some(w) = &d.web {
        text = text.replace("  # web:\n  #   url: http://localhost:3000   ", &format!("  web:\n    url: {}   ", w.url));
        let start = "  #   start: npm run dev   ";
        text = match &w.start {
            Some(s) => text.replace(start, &format!("    start: {s}   ")),
            None => text.replace(start, "    # start: npm run dev   "),
        };
        text = text.replace("  #   viewport:", "    # viewport:");
    }
    let sources = d.sources.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(", ");
    text.replace("source_dirs: [android/app/src, ios]", &format!("source_dirs: [{sources}]"))
}

pub fn init(root: &Path, harnesses: &[String], force: bool) -> Result<Vec<String>> {
    let mut log = vec![];
    let cmd = command();
    let server = json!({"command": cmd, "args": ["mcp"]});

    // Files graphene may create in the project for the harnesses: the new ones are hidden from git (below).
    let existed: Vec<&str> = HARNESS_FILES.iter().copied().filter(|f| root.join(f).exists()).collect();

    // Config with detected app ids, in the hidden `.graphene/` folder (which ignores itself in git).
    let ws = root.join(crate::config::WORKSPACE);
    crate::config::ensure_workspace_dir(&ws);
    let existing_cfg = crate::config::CONFIG_NAMES.iter().map(|n| root.join(n)).find(|p| p.is_file());
    let cfg_path = existing_cfg.clone().unwrap_or_else(|| ws.join("graphene.yaml"));
    if existing_cfg.is_none() || force {
        let d = detect(root);
        write_new(&cfg_path, &config_text(root, &d), true, &mut log)?;
        if d.android.is_some() || d.ios.is_some() || d.web.is_some() {
            let or = |id: Option<String>| match id {
                Some(id) if id == EXAMPLE_APP => format!("? (not found in the project: put it in {})", cfg_path.display()),
                id => id.unwrap_or_else(|| "-".into()),
            };
            let web = d.web.map(|w| w.url + &w.start.map(|s| format!(" (started with `{s}`)")).unwrap_or_default());
            log.push(format!("  detected  android={} ios={} web={}", or(d.android), or(d.ios), web.unwrap_or_else(|| "-".into())));
        } else {
            log.push(format!("  note      no app found in the project: put yours in {} in place of {EXAMPLE_APP}, or the address of your web app under `web:`", cfg_path.display()));
        }
    } else {
        log.push(format!("  kept      {}", cfg_path.display()));
    }
    // Examples to copy from, outside the flows folder so `graphene run` never runs them by accident.
    write_new(&ws.join("examples/flows/login.yaml"), EXAMPLE_FLOW, force, &mut log)?;
    write_new(&ws.join("examples/scenarios/checkout.md"), EXAMPLE_SCENARIO, force, &mut log)?;

    // `none`: no file for any AI harness (graphene works without one).
    let none = harnesses.iter().any(|h| h == "none");
    let all = !none && (harnesses.is_empty() || harnesses.iter().any(|h| h == "all"));
    let want = |h: &str| !none && (all && h != "antigravity" || harnesses.iter().any(|x| x == h));

    if want("claude") {
        merge_json(&root.join(".mcp.json"), "mcpServers", json!({"type": "stdio", "command": cmd, "args": ["mcp"]}), &mut log)?;
        write_new(&root.join(".claude/skills/graphene/SKILL.md"), SKILL, force, &mut log)?;
    }
    if want("cursor") {
        merge_json(&root.join(".cursor/mcp.json"), "mcpServers", server.clone(), &mut log)?;
        write_new(&root.join(".cursor/commands/graphene.md"), &cursor_command(), force, &mut log)?;
    }
    if want("gemini") {
        merge_json(&root.join(".gemini/settings.json"), "mcpServers", server.clone(), &mut log)?;
        write_new(&root.join(".gemini/commands/graphene.toml"), &gemini_command(), force, &mut log)?;
    }
    // Shared Agent Skills folder: `$graphene` in Codex, `/graphene` in Antigravity; Gemini CLI also discovers it.
    if want("codex") || want("agents") || want("antigravity") {
        write_new(&root.join(".agents/skills/graphene/SKILL.md"), SKILL, force, &mut log)?;
    }
    if want("opencode") {
        let p = root.join("opencode.json");
        let existed = p.exists();
        merge_json(&p, "mcp", json!({"type": "local", "command": [cmd, "mcp"], "enabled": true}), &mut log)?;
        if !existed && p.exists() {
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p)?)?;
            v["$schema"] = json!("https://opencode.ai/config.json");
            std::fs::write(&p, serde_json::to_string_pretty(&v)? + "\n")?;
        }
        write_new(&root.join(".opencode/commands/graphene.md"), &opencode_command(), force, &mut log)?;
    }
    if want("codex") {
        let p = root.join(".codex/config.toml");
        let existing = std::fs::read_to_string(&p).unwrap_or_default();
        if !existing.contains("[mcp_servers.graphene]") {
            std::fs::create_dir_all(p.parent().unwrap())?;
            let block = format!(
                "[mcp_servers.graphene]\ncommand = \"{}\"\nargs = [\"mcp\"]\nstartup_timeout_sec = 20\ntool_timeout_sec = 1800\n",
                cmd.replace('\\', "\\\\")
            );
            std::fs::write(&p, format!("{}{}{}", existing, if existing.is_empty() { "" } else { "\n" }, block))?;
            log.push(format!("  updated   {}", p.display()));
        } else {
            log.push(format!("  kept      {}", p.display()));
        }
    }
    if want("agents") {
        // AGENTS.md: read by Codex, OpenCode, pi, Antigravity, Cursor, and others.
        upsert_marked(&root.join("AGENTS.md"), AGENTS_SECTION, &mut log)?;
    }
    if !none && harnesses.iter().any(|h| h == "antigravity") {
        let home = crate::util::home_dir().unwrap_or_default();
        // Antigravity app/IDE.
        merge_json(&home.join(".gemini/antigravity/mcp_config.json"), "mcpServers", server.clone(), &mut log)?;
        // Antigravity CLI: its own MCP config, plus a global skill so `/graphene` works in any folder.
        merge_json(&home.join(".gemini/config/mcp_config.json"), "mcpServers", server.clone(), &mut log)?;
        write_new(&home.join(".gemini/config/skills/graphene/SKILL.md"), SKILL, force, &mut log)?;
    } else if none {
        log.push(
            "  note      no AI harness files written (--harness none): `graphene init --harness claude` (or another) adds them later"
                .to_string(),
        );
    } else if all {
        log.push("  note      no AI harness? `graphene init --harness none` writes only graphene's own files".to_string());
        log.push("  note      Antigravity uses global config; run `graphene init --harness antigravity` to add graphene (MCP + /graphene) for the Antigravity app and CLI".to_string());
    }

    let created: Vec<&str> = HARNESS_FILES.iter().copied().filter(|f| !existed.contains(f) && root.join(f).exists()).collect();
    match crate::util::git_exclude(root, &created, "graphene init") {
        Ok(Some(exclude)) => log.push(format!("  hidden    {} new harness file(s) from git, in {}", created.len(), exclude.display())),
        Ok(None) => {}
        Err(e) => log.push(format!("  note      could not hide the new harness files from git: {e:#}")),
    }
    Ok(log)
}

/// Project files `init` may create for the harnesses, relative to the project folder.
const HARNESS_FILES: &[&str] = &[
    ".mcp.json",
    ".claude/skills/graphene/SKILL.md",
    ".cursor/mcp.json",
    ".cursor/commands/graphene.md",
    ".gemini/settings.json",
    ".gemini/commands/graphene.toml",
    ".agents/skills/graphene/SKILL.md",
    "opencode.json",
    ".opencode/commands/graphene.md",
    ".codex/config.toml",
    "AGENTS.md",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("graphene-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_config_that_is_not_plain_json_is_left_as_it_is() {
        let d = folder("jsonc");
        let f = d.join("mcp.json");
        let entry = json!({"command": "graphene", "args": ["mcp"]});
        for text in ["{\n  // mine\n  \"mcpServers\": {\"other\": {}},\n}\n", "[1]", "{\"mcpServers\": \"x\"}"] {
            std::fs::write(&f, text).unwrap();
            let mut log = vec![];
            merge_json(&f, "mcpServers", entry.clone(), &mut log).unwrap();
            assert_eq!(std::fs::read_to_string(&f).unwrap(), text);
            assert!(log[0].contains("left") && log[0].contains("\"graphene\""), "{log:?}");
        }
        // Plain JSON keeps what it has.
        std::fs::write(&f, "{\"a\": 1, \"mcpServers\": {\"other\": {}}}").unwrap();
        merge_json(&f, "mcpServers", entry.clone(), &mut vec![]).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v, json!({"a": 1, "mcpServers": {"other": {}, "graphene": entry}}));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn harness_none_writes_only_graphenes_own_folder() {
        let d = folder("none");
        init(&d, &["none".into()], false).unwrap();
        let files: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(files, [".graphene"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_web_tool_named_only_in_a_script_is_found() {
        let d = folder("hoisted");
        for (script, url) in [
            ("vite", Some("http://localhost:5173")),
            ("NODE_ENV=dev npx vite --port 4000", Some("http://localhost:4000")),
            ("ng serve", Some("http://localhost:4200")),
            ("node worker.js", None),
        ] {
            std::fs::write(d.join("package.json"), json!({"scripts": {"dev": script}}).to_string()).unwrap();
            assert_eq!(web_project(&d, "", false).map(|w| w.url).as_deref(), url, "{script}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn init_writes_slash_commands_for_every_harness() {
        let root = std::env::temp_dir().join(format!("graphene-init-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        init(&root, &[], false).unwrap();

        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap_or_else(|_| panic!("{p} was not written"));
        assert!(read(".claude/skills/graphene/SKILL.md").starts_with("---\nname: graphene"));
        assert!(read(".agents/skills/graphene/SKILL.md").starts_with("---\nname: graphene"));
        let gemini = read(".gemini/commands/graphene.toml");
        assert!(gemini.starts_with("description = ") && gemini.contains("prompt = '''") && gemini.contains("{{args}}"));
        let opencode = read(".opencode/commands/graphene.md");
        assert!(opencode.starts_with("---\ndescription: ") && opencode.contains("$ARGUMENTS"));
        let cursor = read(".cursor/commands/graphene.md");
        assert!(!cursor.starts_with("---") && !cursor.contains("{{"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_finds_the_app_among_the_targets() {
        let root = std::env::temp_dir().join(format!("graphene-init-ids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |p: &str, text: &str| {
            std::fs::create_dir_all(root.join(p).parent().unwrap()).unwrap();
            std::fs::write(root.join(p), text).unwrap();
        };
        let target = |settings: &str| format!("\t\t\tbuildSettings = {{\n{settings}\n\t\t\t}};\n");
        // A framework, the app with its id in a variable, and its tests.
        let project = target("PRODUCT_BUNDLE_IDENTIFIER = com.acme.kit;\nDYLIB_INSTALL_NAME_BASE = \"@rpath\";")
            + &target("PRODUCT_BUNDLE_IDENTIFIER = com.acme.widget;")
            + &target("ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon;\nPRODUCT_BUNDLE_IDENTIFIER = \"$(SHOP_ID)\";")
            + &target("PRODUCT_BUNDLE_IDENTIFIER = com.acme.shopTests;");
        write("Shop/Shop.xcodeproj/project.pbxproj", &project);
        write("Shop/Config/Shop.xcconfig", "// the shop\nBASE = com.acme\nSHOP_ID = $(BASE).shop\n");
        let d = detect(&root);
        assert_eq!(d, Detected { android: None, ios: Some("com.acme.shop".into()), sources: vec!["Shop".into()], ..Default::default() });

        let text = config_text(&root, &d);
        let cfg: crate::config::Config = serde_yaml::from_str(&text).unwrap();
        assert_eq!(cfg.app_id(crate::device::Platform::Ios).as_deref(), Some("com.acme.shop"));
        assert_eq!(cfg.app_id(crate::device::Platform::Android), None, "there is no Android app");
        assert_eq!(cfg.project_name(), root.file_name().unwrap().to_string_lossy());
        assert_eq!(cfg.source_dirs, ["Shop"]);

        // React Native: the id is made of the product's name, and the code is beside the native projects.
        let _ = std::fs::remove_dir_all(&root);
        write("apps/mobile/package.json", "{}");
        write("apps/mobile/app.json", r#"{"name": "Garden"}"#);
        write("apps/mobile/android/settings.gradle", "");
        write("apps/mobile/android/app/build.gradle", "applicationId \"com.garden\"");
        let named = "PRODUCT_BUNDLE_IDENTIFIER = \"org.example.$(PRODUCT_NAME:rfc1034identifier)\";\nPRODUCT_NAME = \"My Garden\";";
        write("apps/mobile/ios/Garden.xcodeproj/project.pbxproj", &target(named));
        let mobile = vec!["apps/mobile".to_string()];
        let d = detect(&root);
        assert_eq!(
            d,
            Detected {
                android: Some("com.garden".into()),
                ios: Some("org.example.My-Garden".into()),
                sources: mobile.clone(),
                ..Default::default()
            }
        );

        // Expo: no native projects.
        std::fs::remove_dir_all(root.join("apps/mobile/ios")).unwrap();
        std::fs::remove_dir_all(root.join("apps/mobile/android")).unwrap();
        let expo = r#"{"expo": {"ios": {"bundleIdentifier": "com.garden.app"}, "android": {"package": "com.garden.droid"}}}"#;
        write("apps/mobile/app.json", expo);
        let d = detect(&root);
        assert_eq!(
            d,
            Detected {
                android: Some("com.garden.droid".into()),
                ios: Some("com.garden.app".into()),
                sources: mobile,
                ..Default::default()
            }
        );

        // An Android app in modules, with an id that the build works out: the platform stays, its id to be filled in.
        let _ = std::fs::remove_dir_all(&root);
        write("settings.gradle.kts", "include(\":app\", \":cart\")");
        write("app/build.gradle.kts", "applicationId = libs.versions.appId.get()");
        let d = detect(&root);
        assert_eq!(d, Detected { android: Some(EXAMPLE_APP.into()), ios: None, sources: vec![".".into()], ..Default::default() });
        let cfg: crate::config::Config = serde_yaml::from_str(&config_text(&root, &d)).unwrap();
        assert_eq!(cfg.app_id(crate::device::Platform::Android).as_deref(), Some(EXAMPLE_APP));
        assert_eq!(cfg.app_id(crate::device::Platform::Ios), None);

        // Nothing to go by: both stay, to be filled in.
        let cfg: crate::config::Config = serde_yaml::from_str(&config_text(&root, &Detected::default())).unwrap();
        assert_eq!(cfg.app_id(crate::device::Platform::Android).as_deref(), Some(EXAMPLE_APP));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_finds_web_apps() {
        let root = std::env::temp_dir().join(format!("graphene-init-web-{}", std::process::id()));
        let check = |files: &[(&str, &str)], url: &str, start: &str| {
            let _ = std::fs::remove_dir_all(&root);
            for (p, text) in files {
                std::fs::create_dir_all(root.join(p).parent().unwrap()).unwrap();
                std::fs::write(root.join(p), text).unwrap();
            }
            let cfg: crate::config::Config = serde_yaml::from_str(&config_text(&root, &detect(&root))).unwrap();
            let web = cfg.app.web.clone().unwrap_or_default();
            assert_eq!((web.url.as_str(), web.start.as_deref().unwrap_or_default()), (url, start), "{files:?}");
            cfg
        };
        let vite = r#"{"scripts": {"dev": "vite"}, "devDependencies": {"vite": "^7"}}"#;
        let cfg = check(&[("package.json", vite)], "http://localhost:5173", "npm run dev");
        assert!(cfg.app.android.is_none() && cfg.app.ios.is_none(), "only a web app");
        check(
            &[("package.json", vite), ("vite.config.ts", "server: { port: 3100 }"), ("yarn.lock", "")],
            "http://localhost:3100",
            "yarn dev",
        );
        let next = r#"{"scripts": {"start": "next start", "dev": "next dev -p 4000"}, "dependencies": {"next": "16"}}"#;
        check(&[("apps/web/package.json", next), ("apps/web/pnpm-lock.yaml", "")], "http://localhost:4000", "cd apps/web && pnpm dev");
        check(
            &[("manage.py", "")],
            "http://localhost:8000",
            &format!("{} manage.py runserver", if cfg!(windows) { "python" } else { "python3" }),
        );
        check(&[("index.html", "<p>")], "index.html", "");
        // A server of the project's own: its script, and the port its file names.
        let own = r#"{"scripts": {"dev": "node server.js"}}"#;
        let server = "const port = process.env.PORT || 4100;\nhttp.createServer(answer).listen(port);";
        check(&[("package.json", own), ("server.js", server), ("index.html", "<p>")], "http://localhost:4100", "npm run dev");
        check(&[("package.json", own), ("server.js", server)], "", "");
        // A library has no pages, and an app's own website is not the app.
        check(&[("package.json", r#"{"scripts": {"dev": "tsc -w"}}"#)], "", "");
        let docs = r#"{"scripts": {"start": "docusaurus start"}, "dependencies": {"@docusaurus/core": "3"}}"#;
        check(&[("website/package.json", docs)], "http://localhost:3000", "cd website && npm run start");
        check(&[("website/package.json", docs), ("app/build.gradle", "applicationId 'com.acme.shop'")], "", "");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_keeps_the_project_tree_and_git_status_clean() {
        let root = std::env::temp_dir().join(format!("graphene-init-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-q"]);
        std::fs::write(root.join("AGENTS.md"), "# Team notes\n").unwrap();
        git(&["add", "AGENTS.md"]);
        init(&root, &[], false).unwrap();

        assert!(root.join(".graphene/graphene.yaml").is_file());
        assert!(!root.join("graphene.yaml").exists() && !root.join("graphene").exists() && !root.join(".gitignore").exists());
        let status = git(&["status", "--porcelain", "--untracked-files=all"]);
        // Only the project's own AGENTS.md, which already existed, shows its new graphene section.
        assert_eq!(status.trim(), "AM AGENTS.md", "{status}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
