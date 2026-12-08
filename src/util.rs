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

/// Does the text reference a `${VAR}` whose name marks it as a secret (PIN, password, OTP, token, key)?
pub fn mentions_secret_var(s: &str) -> bool {
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        let Some(end) = rest[start..].find('}') else { break };
        let name = rest[start + 2..start + end].to_ascii_uppercase();
        if ["PIN", "PASS", "SECRET", "OTP", "TOKEN", "KEY", "CVV"].iter().any(|w| name.contains(w)) {
            return true;
        }
        rest = &rest[start + end + 1..];
    }
    false
}

/// Keychain service under which graphine looks up variables (macOS).
pub const KEYCHAIN_SERVICE: &str = "graphine";

/// Names of the `${NAME}` references in a text.
pub fn var_names(s: &str) -> Vec<String> {
    let mut names = vec![];
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        let Some(end) = rest[start..].find('}') else { break };
        names.push(rest[start + 2..start + end].to_string());
        rest = &rest[start + end + 1..];
    }
    names
}

/// A variable's value: from `vars`, then graphine's environment, then (macOS) the Keychain item with service
/// `graphine` and the variable's name as account. The Keychain works for harnesses that started graphine before
/// the variable was exported, and keeps secrets such as PINs out of config files.
pub fn lookup_var(name: &str, vars: &std::collections::HashMap<String, String>) -> Option<String> {
    vars.get(name).cloned().or_else(|| std::env::var(name).ok()).or_else(|| keychain(name))
}

fn keychain(name: &str) -> Option<String> {
    if !cfg!(target_os = "macos") || name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", name, "-w"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let value = String::from_utf8(out.stdout).ok()?;
    let value = value.strip_suffix('\n').unwrap_or(&value);
    (out.status.success() && !value.is_empty()).then(|| value.to_string())
}

/// The `${NAME}` references in a text that have no value anywhere graphine looks.
pub fn missing_vars(s: &str, vars: &std::collections::HashMap<String, String>) -> Vec<String> {
    var_names(s).into_iter().filter(|n| lookup_var(n, vars).is_none()).collect()
}

/// How to give graphine a variable it could not find, without the value passing through a chat or a file.
pub fn missing_var_help(name: &str) -> String {
    let store = if cfg!(target_os = "macos") {
        format!(
            "Store it once in the macOS Keychain, where graphine reads it on every use (no restart needed): \
             `security add-generic-password -U -s {KEYCHAIN_SERVICE} -a {name} -w` (it asks for the value without showing it). Or e"
        )
    } else {
        "E".to_string()
    };
    format!("{name} is not set for graphine. {store}xport {name} in the shell that starts graphine or your AI harness, then restart it.")
}

/// Substitute `${NAME}` (see [`lookup_var`]); unknown names become empty.
pub fn expand_vars(s: &str, vars: &std::collections::HashMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start..].find('}') {
            let name = &rest[start + 2..start + end];
            let val = lookup_var(name, vars).unwrap_or_default();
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
    fn secret_variable_names() {
        assert!(mentions_secret_var("${APP_PIN}") && mentions_secret_var("x ${Login_Password} y") && mentions_secret_var("${OTP}"));
        assert!(!mentions_secret_var("${EMAIL}") && !mentions_secret_var("pin 1234") && !mentions_secret_var("${BROKEN"));
    }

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
        assert_eq!(var_names("${A} and ${B_2} ${broken"), ["A", "B_2"]);
        assert_eq!(missing_vars("${EMAIL} ${GRAPHINE_TEST_SURELY_UNSET_9}", &m), ["GRAPHINE_TEST_SURELY_UNSET_9"]);
        assert!(missing_var_help("APP_PIN").contains("APP_PIN"));
        assert_eq!(template("{{feature}} report", &[("feature", "Login")]), "Login report");
    }
}
