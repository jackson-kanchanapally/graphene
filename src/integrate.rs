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
    "Test the mobile app or make a PDF with graphene (test, pdf, explore, run, bug, findings, fix, compare, publish, devices, help)";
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

/// Merge `{ <key>: { graphene: entry } }` into a JSON config file.
fn merge_json(path: &Path, key: &str, entry: Value, log: &mut Vec<String>) -> Result<()> {
    let mut root: Value =
        if path.exists() { serde_json::from_str(&std::fs::read_to_string(path)?).unwrap_or_else(|_| json!({})) } else { json!({}) };
    if !root.is_object() {
        root = json!({});
    }
    let obj = root.as_object_mut().unwrap();
    let section = obj.entry(key).or_insert_with(|| json!({}));
    if !section.is_object() {
        *section = json!({});
    }
    section.as_object_mut().unwrap().insert("graphene".into(), entry);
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

/// What `init` finds out about the project from its sources.
#[derive(Debug, Default, PartialEq)]
struct Detected {
    android: Option<String>,
    ios: Option<String>,
    /// The folders with the apps' code, relative to the project folder.
    sources: Vec<String>,
}

/// The app's bundle id in an Xcode project: that of the target with an app icon where there is one, not of a framework
/// or a test. An id set through a variable (`$(APP_ID)`) is looked up in `values`.
fn bundle_id(project: &str, values: &HashMap<String, String>) -> Option<String> {
    let re = regex_lite::Regex::new(r#"PRODUCT_BUNDLE_IDENTIFIER\s*=\s*"?([^";\n]+)"?\s*;"#).unwrap();
    let var = regex_lite::Regex::new(r"\$[({](\w+)(?::\w+)?[)}]").unwrap();
    let mut found: Vec<(u8, String)> = vec![];
    for settings in project.split("buildSettings = {").skip(1) {
        let settings = settings.split("\n\t\t\t};").next().unwrap_or(settings);
        let Some(c) = re.captures(settings) else { continue };
        let mut id = c[1].trim().to_string();
        // (A variable may be made of others.)
        for _ in 0..4 {
            let Some(v) = var.captures(&id) else { break };
            let Some(value) = values.get(&v[1]) else { break };
            id = id.replace(&v[0], value);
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
    const SKIP: &[&str] = &["node_modules", "build", "Pods", "target", "DerivedData"];
    let re_android = regex_lite::Regex::new(r#"applicationId\s*=?\s*["']([\w.]+)["']"#).unwrap();
    let re_value = regex_lite::Regex::new(r"(?m)^\s*(\w+)\s*=\s*([^\s/;]+)").unwrap();
    let folder = |p: Option<&Path>| {
        let rel = p?.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
        Some(if rel.is_empty() { ".".to_string() } else { rel })
    };
    let mut out = Detected::default();
    let mut projects: Vec<(PathBuf, String)> = vec![];
    let mut values: HashMap<String, String> = HashMap::new();
    // Nearest folders first: the app is closer to the top than what it is built from.
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    let mut budget = 8000;
    while let Some((dir, depth)) = queue.pop_front() {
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
                if let Some(c) = re_android.captures(&text) {
                    out.android = Some(c[1].to_string());
                    out.sources.extend(folder(p.parent().map(|d| d.join("src")).filter(|d| d.is_dir()).as_deref()));
                }
            } else if name == "project.pbxproj" {
                projects.push((p.clone(), std::fs::read_to_string(&p).unwrap_or_default()));
            } else if name.ends_with(".xcconfig") {
                for c in re_value.captures_iter(&std::fs::read_to_string(&p).unwrap_or_default()) {
                    values.entry(c[1].to_string()).or_insert_with(|| c[2].to_string());
                }
            }
        }
    }
    for (p, text) in &projects {
        if let Some(id) = bundle_id(text, &values) {
            out.ios = Some(id);
            // (<folder>/App.xcodeproj/project.pbxproj)
            out.sources.extend(folder(p.parent().and_then(Path::parent)));
            break;
        }
    }
    out.sources.dedup();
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
            None if d.android.is_some() || d.ios.is_some() => {
                text = text.replace(&format!("{head}{line}"), &format!("  #{}    #{}", &head[1..], &line[3..]));
            }
            None => {}
        }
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
        if d.android.is_some() || d.ios.is_some() {
            let or = |id: Option<String>| id.unwrap_or_else(|| "-".into());
            log.push(format!("  detected  android={} ios={}", or(d.android), or(d.ios)));
        } else {
            log.push(format!("  note      no app id found in the project: put yours in {} in place of {EXAMPLE_APP}", cfg_path.display()));
        }
    } else {
        log.push(format!("  kept      {}", cfg_path.display()));
    }
    // Examples to copy from, outside the flows folder so `graphene run` never runs them by accident.
    write_new(&ws.join("examples/flows/login.yaml"), EXAMPLE_FLOW, force, &mut log)?;
    write_new(&ws.join("examples/scenarios/checkout.md"), EXAMPLE_SCENARIO, force, &mut log)?;

    let all = harnesses.is_empty() || harnesses.iter().any(|h| h == "all");
    let want = |h: &str| all && h != "antigravity" || harnesses.iter().any(|x| x == h);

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
        if !existed {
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
    if harnesses.iter().any(|h| h == "antigravity") {
        let home = crate::util::home_dir().unwrap_or_default();
        // Antigravity app/IDE.
        merge_json(&home.join(".gemini/antigravity/mcp_config.json"), "mcpServers", server.clone(), &mut log)?;
        // Antigravity CLI: its own MCP config, plus a global skill so `/graphene` works in any folder.
        merge_json(&home.join(".gemini/config/mcp_config.json"), "mcpServers", server.clone(), &mut log)?;
        write_new(&home.join(".gemini/config/skills/graphene/SKILL.md"), SKILL, force, &mut log)?;
    } else if all {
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
        assert_eq!(d, Detected { android: None, ios: Some("com.acme.shop".into()), sources: vec!["Shop".into()] });

        let text = config_text(&root, &d);
        let cfg: crate::config::Config = serde_yaml::from_str(&text).unwrap();
        assert_eq!(cfg.app_id(crate::device::Platform::Ios).as_deref(), Some("com.acme.shop"));
        assert_eq!(cfg.app_id(crate::device::Platform::Android), None, "there is no Android app");
        assert_eq!(cfg.project_name(), root.file_name().unwrap().to_string_lossy());
        assert_eq!(cfg.source_dirs, ["Shop"]);

        // Nothing to go by: both stay, to be filled in.
        let cfg: crate::config::Config = serde_yaml::from_str(&config_text(&root, &Detected::default())).unwrap();
        assert_eq!(cfg.app_id(crate::device::Platform::Android).as_deref(), Some(EXAMPLE_APP));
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
