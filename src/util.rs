//! Small shared helpers (time, strings, process execution).

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// List `files` (new, relative to `root`) in the repository's `.git/info/exclude`: git ignores them in this
/// clone only, and nothing in the project's own `.gitignore` changes. Lines already there are not added again.
/// `by` names who added them, in a comment. Returns the exclude file, or None outside a git repository.
pub fn git_exclude(root: &Path, files: &[&str], by: &str) -> Result<Option<PathBuf>> {
    if files.is_empty() {
        return Ok(None);
    }
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else { return Ok(None) };
    let Some(exclude) = git(&["rev-parse", "--git-path", "info/exclude"]) else { return Ok(None) };
    let exclude = if Path::new(&exclude).is_absolute() { PathBuf::from(exclude) } else { root.join(exclude) };
    let top = PathBuf::from(top);
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let rel = root.strip_prefix(top.canonicalize().unwrap_or(top.clone())).map(Path::to_path_buf).unwrap_or_default();
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    let mut add = String::new();
    for f in files {
        let line = format!("/{}", rel.join(f).to_string_lossy().replace('\\', "/"));
        if !existing.lines().any(|l| l.trim() == line) {
            add.push_str(&line);
            add.push('\n');
        }
    }
    if !add.is_empty() {
        if let Some(p) = exclude.parent() {
            std::fs::create_dir_all(p)?;
        }
        let sep = if existing.is_empty() || existing.ends_with('\n') { "" } else { "\n" };
        std::fs::write(&exclude, format!("{existing}{sep}# Added by `{by}` (local to this clone)\n{add}"))?;
    }
    Ok(Some(exclude))
}

/// Milliseconds since the Unix epoch.
/// A new, empty folder in the temporary folder that only this user can open (0700 on Unix), named so that no one
/// can make it first: an existing one is never reused. On Linux the temporary folder is shared by every user.
pub fn private_dir(prefix: &str) -> Result<PathBuf> {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let mut last = None;
    for _ in 0..8 {
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{n}-{nanos:08x}", std::process::id()));
        #[cfg(unix)]
        let made = std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&dir);
        #[cfg(not(unix))]
        let made = std::fs::create_dir(&dir);
        match made {
            Ok(()) => return Ok(dir),
            Err(e) => last = Some(e),
        }
    }
    Err(last.map(anyhow::Error::from).unwrap_or_else(|| anyhow::anyhow!("no folder"))).context("making a temporary folder")
}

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

/// Is an executable available on PATH? On Windows also with the extensions in PATHEXT (`adb` finds `adb.exe`).
pub fn which(bin: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names = exe_names(bin);
    std::env::split_paths(&path).flat_map(|dir| names.iter().map(move |n| dir.join(n)).collect::<Vec<_>>()).find(|p| p.is_file())
}

/// The file names an executable can have here: `adb`, and on Windows `adb.exe`, `adb.cmd`…
pub fn exe_names(bin: &str) -> Vec<String> {
    let mut names = vec![bin.to_string()];
    if cfg!(windows) && std::path::Path::new(bin).extension().is_none() {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        names.extend(exts.split(';').filter(|e| !e.is_empty()).map(|e| format!("{bin}{}", e.to_lowercase())));
    }
    names
}

/// The user's home folder: HOME, or USERPROFILE on Windows (where HOME is usually not set).
pub fn home_dir() -> Option<std::path::PathBuf> {
    ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).find(|h| !h.is_empty()).map(std::path::PathBuf::from)
}

/// graphene's folder for state shared by its runs on this computer (device claims, API capture, the CA):
/// GRAPHENE_HOME, else `~/.graphene`.
pub fn graphene_home() -> std::path::PathBuf {
    if let Some(h) = std::env::var_os("GRAPHENE_HOME").filter(|h| !h.is_empty()) {
        return std::path::PathBuf::from(h);
    }
    home_dir().unwrap_or_else(std::env::temp_dir).join(".graphene")
}

/// Keep graphene's own output from the programs it starts, on Windows: there they get a copy of it even when their output
/// goes elsewhere, and one that stays (adb's server) would keep whoever reads graphene's output waiting forever.
/// (A program that is meant to write to it still can: the standard library makes it a copy of its own.)
pub fn keep_output() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
            fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
        }
        const INHERIT: u32 = 1;
        // Input, output and errors: -10, -11 and -12.
        for which in [-10i32, -11, -12] {
            // SAFETY: it only clears a flag; without such a handle both calls do nothing but say so.
            unsafe { SetHandleInformation(GetStdHandle(which as u32), INHERIT, 0) };
        }
    }
}

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Why a step was not done, or a run has no end: Ctrl-C, or the terminal was closed.
pub const STOPPED: &str = "stopped before its end";

/// Whether graphene was asked to stop: no new step is begun, and what was done is saved.
pub fn stopping() -> bool {
    STOP.load(std::sync::atomic::Ordering::SeqCst)
}

/// From here on, Ctrl-C (or the end of the terminal, or a plain `kill`) ends the run in order: the device is put back and
/// the results so far are saved, as those of a run that was stopped. A second Ctrl-C ends graphene at once.
pub fn stop_on_signal() {
    use std::sync::atomic::Ordering::SeqCst;
    #[cfg(unix)]
    {
        const HUP: i32 = 1;
        const INT: i32 = 2;
        const TERM: i32 = 15;
        const IGNORED: usize = 1;
        unsafe extern "C" {
            fn signal(which: i32, handler: usize) -> usize;
            fn _exit(code: i32) -> !;
        }
        extern "C" fn asked(which: i32) {
            if STOP.swap(true, SeqCst) && which == INT {
                // SAFETY: made to be called from a signal handler.
                unsafe { _exit(130) }
            }
        }
        for which in [HUP, INT, TERM] {
            // SAFETY: the handler only sets a flag, or ends the process. One that whoever started graphene had ignored
            // (`nohup`, a job in the background) stays so.
            unsafe {
                if signal(which, asked as *const () as usize) == IGNORED {
                    signal(which, IGNORED);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
        }
        extern "system" fn asked(_: u32) -> i32 {
            if STOP.swap(true, SeqCst) {
                std::process::exit(130);
            }
            1
        }
        // SAFETY: the handler only sets a flag, or ends the process.
        unsafe { SetConsoleCtrlHandler(asked, 1) };
    }
    std::thread::spawn(|| {
        while !STOP.load(SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        eprintln!("\nStopping… (Ctrl-C once more: at once)");
        // (Something that does not answer must not keep it.)
        std::thread::sleep(std::time::Duration::from_secs(60));
        std::process::exit(130);
    });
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

/// How long a program may take that says which devices there are.
const LOOKUP: Duration = Duration::from_secs(30);

/// What a program says that lists devices. One that does not answer is ended and named: it must not hold up graphene.
pub fn lookup(cmd: &mut Command) -> Result<String> {
    let out = output_within(cmd, LOOKUP);
    if let Err(e) = &out {
        eprintln!("note: {e:#}. Its devices are not listed.");
    }
    let out = out?;
    if !out.status.success() {
        bail!("{} failed: {}", cmd.get_program().to_string_lossy(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// The output of a program that has `limit` to end. What it leaves running (as adb does its server) is not waited for.
pub fn output_within(cmd: &mut Command, limit: Duration) -> Result<Output> {
    use std::io::Read;
    use std::process::Stdio;
    let name = cmd.get_program().to_string_lossy().to_string();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to execute `{name}` (is it installed and on PATH?)"))?;
    fn read(from: Option<impl Read + Send + 'static>) -> impl Fn(Duration) -> Vec<u8> {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let (Some(mut from), mut buf) = (from, [0; 8192]) else { return };
            while let Ok(n @ 1..) = from.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        move |quiet| std::iter::from_fn(|| rx.recv_timeout(quiet).ok()).flatten().collect()
    }
    let (stdout, stderr) = (read(child.stdout.take()), read(child.stderr.take()));
    let until = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            let quiet = Duration::from_secs(1);
            return Ok(Output { status, stdout: stdout(quiet), stderr: stderr(quiet) });
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("`{name}` did not answer within {} s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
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

/// Is this the name of a field for a password? What is typed there is kept nowhere, also when the app does not say that the
/// field is one. (Whole words, in the languages it is most often labelled in; not "Password hint", nor "PIN code", which is
/// a postal code in some countries.)
pub fn is_password_name(name: &str) -> bool {
    let mut words = String::new();
    let mut lower = false;
    for c in name.chars() {
        if c.is_uppercase() && lower {
            words.push(' ');
        }
        lower = c.is_lowercase();
        words.extend(if c.is_alphanumeric() { c.to_lowercase().collect::<Vec<_>>() } else { vec![' '] });
    }
    let has = |list: &[&str]| words.split_whitespace().any(|w| list.contains(&w));
    let secret = [
        "password",
        "passwords",
        "passcode",
        "passwd",
        "pwd",
        "passphrase",
        "cvv",
        "cvc",
        "mpin",
        "passwort",
        "kennwort",
        "contraseña",
        "senha",
        "wachtwoord",
        "пароль",
    ];
    (has(&secret) || ["密码", "密碼", "パスワード", "비밀번호", "mot de passe"].iter().any(|w| words.contains(w)))
        && !has(&["hint", "email", "mail", "username", "user"])
}

/// Keychain service under which graphene looks up variables (macOS).
pub const KEYCHAIN_SERVICE: &str = "graphene";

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

static GIVEN: std::sync::OnceLock<std::collections::HashMap<String, String>> = std::sync::OnceLock::new();

/// Values from the command line (`-e NAME=VALUE`), for every flow of this run.
pub fn give_vars(list: &[String]) -> anyhow::Result<()> {
    let mut vars = std::collections::HashMap::new();
    for v in list {
        let Some((k, v)) = v.split_once('=') else { anyhow::bail!("-e needs NAME=VALUE") };
        vars.insert(k.trim().to_string(), v.to_string());
    }
    let _ = GIVEN.set(vars);
    Ok(())
}

/// A variable given to this run: from `vars` or the command line.
pub fn given_var(name: &str, vars: &std::collections::HashMap<String, String>) -> Option<String> {
    vars.get(name).cloned().or_else(|| GIVEN.get()?.get(name).cloned())
}

/// A variable's value: from `vars`, the command line, then graphene's environment, then (macOS) the Keychain item with service
/// `graphene` and the variable's name as account. The Keychain works for harnesses that started graphene before
/// the variable was exported, and keeps secrets such as PINs out of config files.
pub fn lookup_var(name: &str, vars: &std::collections::HashMap<String, String>) -> Option<String> {
    given_var(name, vars).or_else(|| std::env::var(name).ok()).or_else(|| keychain(name))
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

/// The `${NAME}` references in a text that have no value anywhere graphene looks.
pub fn missing_vars(s: &str, vars: &std::collections::HashMap<String, String>) -> Vec<String> {
    var_names(s).into_iter().filter(|n| lookup_var(n, vars).is_none()).collect()
}

/// How to give graphene a variable it could not find, without the value passing through a chat or a file.
pub fn missing_var_help(name: &str) -> String {
    let store = if cfg!(target_os = "macos") {
        format!(
            "Store it once in the macOS Keychain, where graphene reads it on every use (no restart needed): \
             `security add-generic-password -U -s {KEYCHAIN_SERVICE} -a {name} -w` (it asks for the value without showing it). Or e"
        )
    } else {
        "E".to_string()
    };
    format!("{name} is not set for graphene. {store}xport {name} in the shell that starts graphene or your AI harness, then restart it.")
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

    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_answer_is_not_waited_for() {
        let sh = |script: &str, limit| output_within(Command::new("sh").args(["-c", script]), Duration::from_secs(limit));
        let start = Instant::now();
        assert!(sh("exec sleep 60", 1).unwrap_err().to_string().contains("did not answer within 1 s"));
        // Nor is what it leaves running, which still holds its output.
        let out = sh("echo one; sleep 60 & echo two; exit 3", 30).unwrap();
        assert_eq!((String::from_utf8_lossy(&out.stdout).as_ref(), out.status.code()), ("one\ntwo\n", Some(3)));
        assert!(start.elapsed().as_secs() < 25);
        // More than a pipe holds.
        assert_eq!(sh("head -c 500000 /dev/zero", 30).unwrap().stdout.len(), 500_000);
    }

    #[test]
    fn a_private_folder_is_new_and_only_ours() {
        let (a, b) = (private_dir("graphene-t").unwrap(), private_dir("graphene-t").unwrap());
        assert_ne!(a, b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let _ = (std::fs::remove_dir(&a), std::fs::remove_dir(&b));
    }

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
        assert_eq!(missing_vars("${EMAIL} ${GRAPHENE_TEST_SURELY_UNSET_9}", &m), ["GRAPHENE_TEST_SURELY_UNSET_9"]);
        assert!(missing_var_help("APP_PIN").contains("APP_PIN"));
        assert_eq!(template("{{feature}} report", &[("feature", "Login")]), "Login report");
    }
}
