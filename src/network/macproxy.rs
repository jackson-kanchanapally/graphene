//! iOS simulators use the Mac's network, so graphene captures their API calls by pointing the macOS system
//! proxy at its own proxy for the length of a run. The settings from before are saved first and put back
//! exactly afterwards: on a normal finish, on the next start after a crash, and by a small watchdog process
//! that restores them if graphene is killed (Ctrl-C, `kill -9`, a closed terminal).
//!
//! While the system proxy points at graphene, only simulator connections are decrypted, recorded or slowed
//! down; the Mac's own apps are tunnelled untouched (see `proxy::Ctx::client`).
//!
//! Several runs can capture at once, each its own simulator. Every capturing run registers its simulator and
//! proxy port (`~/.graphene/capture/<udid>.json`). The run that has the system proxy hands each connection from
//! another registered simulator to that run's proxy, which records it and applies its own network faults. The
//! other runs wait on standby and one of them takes the system proxy over when its owner finishes.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use crate::util;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProxyState {
    pub enabled: bool,
    pub server: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub service: String,
    pub web: ProxyState,
    pub secure: ProxyState,
    pub bypass: Vec<String>,
    /// The graphene process that changed the settings.
    pub pid: u32,
}

const KEEP_LOCAL: &[&str] = &["*.local", "169.254/16", "localhost", "127.0.0.1", "::1"];

/// graphene's own folder (`~/.graphene`, or GRAPHENE_HOME).
pub fn home() -> PathBuf {
    if let Ok(h) = std::env::var("GRAPHENE_HOME") {
        return PathBuf::from(h);
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".graphene")
}

fn restore_file() -> PathBuf {
    home().join("proxy-restore.json")
}

/// The network service to use when the one carrying the default route cannot be found.
pub fn fallback_service() -> String {
    std::env::var("GRAPHENE_MACOS_NETWORK_SERVICE").unwrap_or_else(|_| "Wi-Fi".into())
}

#[derive(Debug, Serialize, Deserialize)]
struct Capturing {
    pid: u32,
    port: u16,
}

fn capture_file(udid: &str) -> PathBuf {
    home().join("capture").join(format!("{udid}.json"))
}

/// A run capturing a simulator's API calls on a proxy port; unregisters when dropped.
pub struct Registration {
    file: PathBuf,
}

/// Register this run as the one capturing `udid` on `port`, so whichever run has the system proxy hands it that
/// simulator's connections.
pub fn register(udid: &str, port: u16) -> Result<Registration> {
    let file = capture_file(udid);
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&file, serde_json::to_vec(&Capturing { pid: std::process::id(), port })?)?;
    Ok(Registration { file })
}

impl Drop for Registration {
    fn drop(&mut self) {
        // Only our own entry: a later run on the same simulator may have registered since.
        let ours = std::fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| serde_json::from_str::<Capturing>(&t).ok())
            .is_some_and(|c| c.pid == std::process::id());
        if ours {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

/// The proxy port of the live run capturing `udid`, if any.
pub fn capture_port(udid: &str) -> Option<u16> {
    let c: Capturing = serde_json::from_str(&std::fs::read_to_string(capture_file(udid)).ok()?).ok()?;
    alive(c.pid).then_some(c.port)
}

/// Marks a simulator whose keychain trusts graphene's CA (`graphene setup-capture` / `graphene ca --install`):
/// API capture is then on by default for it.
pub fn ca_marker(udid: &str) -> PathBuf {
    home().join("ca").join("simulators").join(udid)
}

fn networksetup(args: &[&str]) -> Result<String> {
    util::run_str("networksetup", args).context("changing the Mac's proxy settings (networksetup)")
}

/// The network service carrying the Mac's default route (Wi-Fi, Ethernet, a USB adapter…).
pub fn active_service(fallback: &str) -> String {
    let iface = util::run_str("route", &["-n", "get", "default"])
        .ok()
        .and_then(|o| o.lines().find_map(|l| l.trim().strip_prefix("interface:").map(|i| i.trim().to_string())));
    let order = util::run_str("networksetup", &["-listnetworkserviceorder"]).unwrap_or_default();
    iface.and_then(|i| service_for(&order, &i)).unwrap_or_else(|| fallback.to_string())
}

/// `(2) Wi-Fi` followed by `(Hardware Port: Wi-Fi, Device: en0)` → "Wi-Fi" for en0.
fn service_for(order: &str, iface: &str) -> Option<String> {
    let lines: Vec<&str> = order.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        if l.contains(&format!("Device: {iface})")) && i > 0 {
            let name = lines[i - 1].trim();
            let name = name.split_once(") ").map(|(_, n)| n).unwrap_or(name).trim_start_matches('*').trim();
            return Some(name.to_string());
        }
    }
    None
}

fn parse_state(out: &str) -> ProxyState {
    let get = |k: &str| out.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string())).unwrap_or_default();
    ProxyState { enabled: get("Enabled:") == "Yes", server: get("Server:"), port: get("Port:").parse().unwrap_or(0) }
}

fn parse_bypass(out: &str) -> Vec<String> {
    if out.contains("aren't any") || out.contains("There are no") {
        return vec![];
    }
    out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

pub fn read(service: &str) -> Result<Snapshot> {
    Ok(Snapshot {
        service: service.to_string(),
        web: parse_state(&networksetup(&["-getwebproxy", service])?),
        secure: parse_state(&networksetup(&["-getsecurewebproxy", service])?),
        bypass: parse_bypass(&networksetup(&["-getproxybypassdomains", service])?),
        pid: std::process::id(),
    })
}

/// The commands that put a snapshot back (also run by the watchdog shell).
fn restore_commands(s: &Snapshot) -> Vec<Vec<String>> {
    let svc = s.service.clone();
    let mut cmds = vec![];
    for (set, state_cmd, st) in
        [("-setwebproxy", "-setwebproxystate", &s.web), ("-setsecurewebproxy", "-setsecurewebproxystate", &s.secure)]
    {
        // Setting the server also turns the proxy on, so the state comes after it. A blank server puts back
        // "no proxy configured" rather than leaving graphene's address in the (disabled) settings.
        cmds.push(vec![set.to_string(), svc.clone(), st.server.clone(), st.port.to_string()]);
        cmds.push(vec![state_cmd.to_string(), svc.clone(), if st.enabled { "on" } else { "off" }.into()]);
    }
    let mut bypass = vec!["-setproxybypassdomains".to_string(), svc];
    if s.bypass.is_empty() {
        bypass.push("Empty".into());
    } else {
        bypass.extend(s.bypass.iter().cloned());
    }
    cmds.push(bypass);
    cmds
}

fn apply(s: &Snapshot) -> Result<()> {
    for c in restore_commands(s) {
        let args: Vec<&str> = c.iter().map(String::as_str).collect();
        networksetup(&args)?;
    }
    Ok(())
}

fn alive(pid: u32) -> bool {
    Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// The running graphene process (this one included, for another of its sessions) that has the Mac's proxy
/// pointed at itself, if any.
pub fn owner() -> Option<u32> {
    let snap: Snapshot = serde_json::from_str(&std::fs::read_to_string(restore_file()).ok()?).ok()?;
    alive(snap.pid).then_some(snap.pid)
}

/// Settings left behind by a graphene run that did not finish (and whose watchdog did not run): put them back.
pub fn recover() -> Option<String> {
    let file = restore_file();
    let snap: Snapshot = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
    if snap.pid != std::process::id() && alive(snap.pid) {
        return None; // another graphene run is using the proxy right now
    }
    match apply(&snap) {
        Ok(()) => {
            let _ = std::fs::remove_file(&file);
            Some(format!("Restored the Mac's proxy settings on {} left by an interrupted graphene run.", snap.service))
        }
        Err(e) => Some(format!("Could not restore the Mac's proxy settings from {}: {e:#}", file.display())),
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The system proxy pointed at graphene; restores the saved settings when dropped.
pub struct SystemProxy {
    snapshot: Snapshot,
    watchdog: Option<Child>,
    restored: bool,
}

impl SystemProxy {
    pub fn enable(port: u16, fallback_service: &str) -> Result<SystemProxy> {
        if let Some(n) = recover() {
            eprintln!("note: {n}");
        }
        let file = restore_file();
        if let Some(pid) = owner() {
            bail!("another graphene run (process {pid}) has the Mac's proxy");
        }
        let service = active_service(fallback_service);
        let snapshot = read(&service)?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Created, never overwritten: of two runs starting at once, one gets the proxy and the other waits.
        {
            use std::io::Write;
            let mut f = match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => bail!("another graphene run has the Mac's proxy"),
                Err(e) => return Err(e.into()),
            };
            f.write_all(&serde_json::to_vec_pretty(&snapshot)?)?;
        }

        // The watchdog: once graphene's process is gone, put the settings back if graphene did not.
        let script = format!(
            // Only while the file is still this run's: a run on standby may already have taken the proxy over.
            "trap '' INT HUP TERM; while kill -0 {pid} 2>/dev/null; do sleep 1; done; if grep -Eq '\"pid\": {pid}([^0-9]|$)' {f} 2>/dev/null; then {cmds} && rm -f {f}; fi",
            pid = std::process::id(),
            f = sh_quote(&file.display().to_string()),
            cmds = restore_commands(&snapshot)
                .iter()
                .map(|c| format!("networksetup {}", c.iter().map(|a| sh_quote(a)).collect::<Vec<_>>().join(" ")))
                .collect::<Vec<_>>()
                .join(" && ")
        );
        let watchdog =
            Command::new("/bin/sh").args(["-c", &script]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();

        let mut me = SystemProxy { snapshot, watchdog, restored: false };
        let ps = port.to_string();
        let mut bypass: Vec<String> = me.snapshot.bypass.clone();
        for k in KEEP_LOCAL {
            if !bypass.iter().any(|b| b == k) {
                bypass.push(k.to_string());
            }
        }
        let set = || -> Result<()> {
            networksetup(&["-setwebproxy", &service, "127.0.0.1", &ps])?;
            networksetup(&["-setsecurewebproxy", &service, "127.0.0.1", &ps])?;
            let mut args = vec!["-setproxybypassdomains", service.as_str()];
            args.extend(bypass.iter().map(String::as_str));
            networksetup(&args)?;
            Ok(())
        };
        if let Err(e) = set() {
            me.restore();
            return Err(e);
        }
        Ok(me)
    }

    pub fn restore(&mut self) {
        if std::mem::replace(&mut self.restored, true) {
            return;
        }
        if apply(&self.snapshot).is_ok() {
            let _ = std::fs::remove_file(restore_file());
        }
        if let Some(mut w) = self.watchdog.take() {
            let _ = w.kill();
            let _ = w.wait();
        }
    }
}

impl Drop for SystemProxy {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_networksetup_output() {
        let order = "An asterisk (*) denotes that a network service is disabled.\n(1) Thunderbolt Bridge\n(Hardware Port: Thunderbolt Bridge, Device: bridge0)\n\n(2) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n\n(3) USB 10/100 LAN\n(Hardware Port: USB 10/100 LAN, Device: en7)\n";
        assert_eq!(service_for(order, "en0").as_deref(), Some("Wi-Fi"));
        assert_eq!(service_for(order, "en7").as_deref(), Some("USB 10/100 LAN"));
        assert_eq!(service_for(order, "en9"), None);
        let st = parse_state("Enabled: Yes\nServer: proxy.corp\nPort: 3128\nAuthenticated Proxy Enabled: 0\n");
        assert_eq!(st, ProxyState { enabled: true, server: "proxy.corp".into(), port: 3128 });
        assert_eq!(parse_bypass("There aren't any bypass domains set on Wi-Fi."), Vec::<String>::new());
        assert_eq!(parse_bypass("*.local\n169.254/16\n"), ["*.local", "169.254/16"]);
    }

    #[test]
    fn restores_exactly_what_was_there() {
        let s = Snapshot {
            service: "Wi-Fi".into(),
            web: ProxyState { enabled: true, server: "proxy.corp".into(), port: 3128 },
            secure: ProxyState::default(),
            bypass: vec![],
            pid: 1,
        };
        let c = restore_commands(&s);
        assert_eq!(c[0], ["-setwebproxy", "Wi-Fi", "proxy.corp", "3128"]);
        assert_eq!(c[1], ["-setwebproxystate", "Wi-Fi", "on"]);
        assert_eq!(c[2], ["-setsecurewebproxy", "Wi-Fi", "", "0"]);
        assert_eq!(c[3], ["-setsecurewebproxystate", "Wi-Fi", "off"]);
        assert_eq!(c[4], ["-setproxybypassdomains", "Wi-Fi", "Empty"]);
    }
}
