//! Small shared helpers (time, strings, process execution).

use anyhow::{Context, Result, bail};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn now_rfc3339() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

pub fn run_stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// Lowercase, dash separated, filesystem safe.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "run".into() } else { out.chars().take(48).collect() }
}

/// Truncate on a char boundary, appending a marker when cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push_str(" …[truncated]");
    t
}

/// Shorten for display names: "first words…".
pub fn short(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let t: String = s.chars().take(max).collect();
    format!("{}…", t.trim_end())
}

/// Is an executable available on PATH?
pub fn which(bin: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|p| p.join(bin)).find(|p| p.is_file())
}

/// Run a command and return its output, failing on non-zero exit.
pub fn run(cmd: &str, args: &[&str]) -> Result<Output> {
    let out = Command::new(cmd).args(args).output().with_context(|| format!("failed to execute `{cmd}` (is it installed and on PATH?)"))?;
    if !out.status.success() {
        bail!(
            "`{} {}` failed: {}{}",
            cmd,
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim(),
            String::from_utf8_lossy(&out.stdout).trim()
        );
    }
    Ok(out)
}

pub fn run_str(cmd: &str, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&run(cmd, args)?.stdout).to_string())
}

/// Substitute `{{key}}` placeholders.
pub fn template(s: &str, vars: &[(&str, &str)]) -> String {
    let mut out = s.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

/// Substitute `${NAME}` from the given map, then from the process environment.
pub fn expand_vars(s: &str, vars: &std::collections::HashMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start..].find('}') {
            let name = &rest[start + 2..start + end];
            let val = vars.get(name).cloned().or_else(|| std::env::var(name).ok()).unwrap_or_default();
            out.push_str(&val);
            rest = &rest[start + end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug("Login Flow / Happy path!"), "login-flow-happy-path");
        assert_eq!(slug("***"), "run");
    }

    #[test]
    fn vars() {
        let mut m = std::collections::HashMap::new();
        m.insert("EMAIL".to_string(), "a@b.c".to_string());
        assert_eq!(expand_vars("u=${EMAIL}!", &m), "u=a@b.c!");
        assert_eq!(template("{{feature}} report", &[("feature", "Login")]), "Login report");
    }
}
