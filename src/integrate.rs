//! `graphene init`: project config, examples and AI-harness wiring.

use anyhow::Result;
use serde_json::{Value, json};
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

/// Best-effort detection of the app ids from the project sources.
fn detect_ids(root: &Path) -> (Option<String>, Option<String>) {
    let mut android = None;
    let mut ios = None;
    let re_android = regex_lite::Regex::new(r#"applicationId\s*=?\s*["']([\w.]+)["']"#).unwrap();
    let re_ios = regex_lite::Regex::new(r#"PRODUCT_BUNDLE_IDENTIFIER\s*=\s*"?([\w.\-]+)"?;"#).unwrap();
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut budget = 4000;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            budget -= 1;
            if budget == 0 {
                return (android, ios);
            }
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if depth < 5
                    && !name.starts_with('.')
                    && !["node_modules", "build", "Pods", "target", "DerivedData"].contains(&name.as_str())
                {
                    stack.push((p, depth + 1));
                }
            } else if android.is_none() && (name == "build.gradle" || name == "build.gradle.kts") {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    android = re_android.captures(&t).map(|c| c[1].to_string());
                }
            } else if ios.is_none() && name == "project.pbxproj" {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    ios = re_ios.captures_iter(&t).map(|c| c[1].to_string()).find(|id| !id.to_lowercase().contains("test"));
                }
            }
        }
    }
    (android, ios)
}

pub fn init(root: &Path, harnesses: &[String], force: bool) -> Result<Vec<String>> {
    let mut log = vec![];
    let cmd = command();
    let server = json!({"command": cmd, "args": ["mcp"]});

    // Config with detected app ids.
    let cfg_path = root.join("graphene.yaml");
    if !cfg_path.exists() || force {
        let (a, i) = detect_ids(root);
        let mut text = CONFIG_TEMPLATE.to_string();
        if let Some(a) = &a {
            text = text.replace("package: com.example.app", &format!("package: {a}"));
        }
        if let Some(i) = &i {
            text = text.replace("bundle_id: com.example.app", &format!("bundle_id: {i}"));
        }
        write_new(&cfg_path, &text, true, &mut log)?;
        if a.is_some() || i.is_some() {
            log.push(format!("  detected  android={} ios={}", a.unwrap_or_else(|| "-".into()), i.unwrap_or_else(|| "-".into())));
        }
    } else {
        log.push(format!("  kept      {}", cfg_path.display()));
    }
    write_new(&root.join("graphene/flows/example-login.yaml"), EXAMPLE_FLOW, force, &mut log)?;
    write_new(&root.join("graphene/scenarios/example-checkout.md"), EXAMPLE_SCENARIO, force, &mut log)?;

    // Keep run output out of git.
    let gi = root.join(".gitignore");
    let existing = std::fs::read_to_string(&gi).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == "test-findings/") {
        std::fs::write(
            &gi,
            format!("{}{}test-findings/\n", existing, if existing.is_empty() || existing.ends_with('\n') { "" } else { "\n" }),
        )?;
        log.push(format!("  updated   {}", gi.display()));
    }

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
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        // Antigravity app/IDE.
        merge_json(&home.join(".gemini/antigravity/mcp_config.json"), "mcpServers", server.clone(), &mut log)?;
        // Antigravity CLI: its own MCP config, plus a global skill so `/graphene` works in any folder.
        merge_json(&home.join(".gemini/config/mcp_config.json"), "mcpServers", server.clone(), &mut log)?;
        write_new(&home.join(".gemini/config/skills/graphene/SKILL.md"), SKILL, force, &mut log)?;
    } else if all {
        log.push("  note      Antigravity uses global config; run `graphene init --harness antigravity` to add graphene (MCP + /graphene) for the Antigravity app and CLI".to_string());
    }
    Ok(log)
}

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
}
