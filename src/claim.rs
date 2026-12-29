//! Device claims shared by every graphene process on this machine, so tests started from different harnesses
//! (an MCP server per agent or window, the CLI, CI) never drive the same device at once.
//!
//! A session claims its device by creating `~/.graphene/claims/<device>.json` (atomically: the first to create it
//! has it) with its process id. The file goes when the session ends; a claim whose process is gone (a crash, a
//! killed harness) no longer counts and is taken over.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Holder {
    pub pid: u32,
    /// The device's name, for messages.
    pub device: String,
    /// What is running on it: the run's name.
    pub run: String,
    /// When it was claimed (local time, RFC 3339).
    pub since: String,
}

impl Holder {
    pub fn describe(&self) -> String {
        let at = self.since.get(11..16).unwrap_or(&self.since);
        format!("{} is in use by another graphene run (\"{}\", process {}, since {at})", self.device, self.run, self.pid)
    }
}

/// A device held by this process until dropped.
#[derive(Debug)]
pub struct Claim {
    /// None for what needs no claim: a browser of the run's own.
    file: Option<PathBuf>,
}

impl Claim {
    /// For a device that many runs can use at once.
    pub fn none() -> Claim {
        Claim { file: None }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(f) = &self.file {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Another graphene run holds the device. Any other error of [`take`] is the claim folder's.
#[derive(Debug)]
pub struct Busy(pub String);

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Busy {}

pub fn dir() -> PathBuf {
    crate::util::graphene_home().join("claims")
}

fn file_in(dir: &Path, device_id: &str) -> PathBuf {
    let safe: String = device_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    dir.join(format!("{safe}.json"))
}

/// Whether `pid` is a running graphene (a pid of a process that ended can be reused by another program).
fn graphene_alive(pid: u32) -> bool {
    // Linux says it in /proc, also in a container without `ps`.
    if cfg!(target_os = "linux") && Path::new("/proc/self").exists() {
        return std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.to_lowercase().contains("graphene"));
    }
    // Windows has no `ps`: `tasklist` names the program of a pid (and prints "INFO: No tasks…" for none).
    let out = if cfg!(windows) {
        Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]).stderr(Stdio::null()).output()
    } else {
        Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).stderr(Stdio::null()).output()
    };
    match out {
        Ok(o) => o.status.success() && String::from_utf8_lossy(&o.stdout).to_lowercase().contains("graphene"),
        // No way to tell: the claim stands. Taking it over could put two runs on one device.
        Err(_) => true,
    }
}

/// Who holds a device, if a running graphene process does. With `alive` to tell (tests use their own).
fn holder_in(dir: &Path, device_id: &str, alive: &dyn Fn(u32) -> bool) -> Option<Holder> {
    let h: Holder = serde_json::from_str(&std::fs::read_to_string(file_in(dir, device_id)).ok()?).ok()?;
    alive(h.pid).then_some(h)
}

fn take_in(dir: &Path, device_id: &str, device: &str, run: &str, alive: &dyn Fn(u32) -> bool) -> Result<Claim> {
    std::fs::create_dir_all(dir)?;
    let file = file_in(dir, device_id);
    let me = Holder { pid: std::process::id(), device: device.into(), run: run.into(), since: crate::util::now_rfc3339() };
    for _ in 0..3 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(&serde_json::to_vec_pretty(&me)?)?;
                return Ok(Claim { file: Some(file) });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A file being written has no holder yet: give its writer a moment.
                let h = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<Holder>(&t).ok());
                match h {
                    Some(h) if alive(h.pid) => return Err(Busy(h.describe()).into()),
                    Some(_) => {
                        let _ = std::fs::remove_file(&file);
                    }
                    None => {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        if std::fs::read_to_string(&file).map(|t| t.trim().is_empty()).unwrap_or(false) {
                            let _ = std::fs::remove_file(&file);
                        }
                    }
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    bail!("could not claim {device}: {} keeps changing", file.display())
}

/// Who holds a device, if another running graphene does.
pub fn holder(device_id: &str) -> Option<Holder> {
    holder_in(&dir(), device_id, &graphene_alive)
}

/// Devices as JSON, each with `in_use_by` (the run, process and time) when a graphene run is testing on it.
pub fn with_holders(devices: &[crate::device::DeviceInfo]) -> serde_json::Value {
    serde_json::Value::Array(
        devices
            .iter()
            .map(|d| {
                let mut v = serde_json::to_value(d).unwrap_or_default();
                if let Some(h) = holder(&d.id) {
                    v["in_use_by"] = serde_json::json!({"run": h.run, "pid": h.pid, "since": h.since});
                }
                v
            })
            .collect(),
    )
}

/// Claim a device for this process, or say who has it.
pub fn take(device_id: &str, device: &str, run: &str) -> Result<Claim> {
    take_in(&dir(), device_id, device, run, &graphene_alive)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("graphene-claims-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_device_has_one_holder_until_it_lets_go() {
        let d = tmp("one");
        let alive = |_: u32| true;
        let c = take_in(&d, "UDID-1", "iPhone Air", "Checkout", &alive).unwrap();
        let e = take_in(&d, "UDID-1", "iPhone Air", "Login", &alive).unwrap_err().to_string();
        assert!(e.contains("iPhone Air is in use by another graphene run (\"Checkout\""), "{e}");
        assert_eq!(holder_in(&d, "UDID-1", &alive).map(|h| h.run), Some("Checkout".into()));
        // Another device is free.
        let _other = take_in(&d, "emulator-5554", "Pixel 9", "Login", &alive).unwrap();
        drop(c);
        assert!(holder_in(&d, "UDID-1", &alive).is_none());
        let _again = take_in(&d, "UDID-1", "iPhone Air", "Login", &alive).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_claim_left_by_a_process_that_ended_is_taken_over() {
        let d = tmp("stale");
        std::fs::create_dir_all(&d).unwrap();
        let old = Holder { pid: 999_999, device: "iPhone Air".into(), run: "Crashed".into(), since: "2026-12-09T23:00:00+05:30".into() };
        std::fs::write(file_in(&d, "UDID-1"), serde_json::to_vec(&old).unwrap()).unwrap();
        let dead = |pid: u32| pid != 999_999;
        assert!(holder_in(&d, "UDID-1", &dead).is_none());
        let _c = take_in(&d, "UDID-1", "iPhone Air", "Login", &dead).unwrap();
        assert_eq!(holder_in(&d, "UDID-1", &dead).map(|h| h.pid), Some(std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_not_a_busy_device() {
        let d = tmp("unwritable");
        std::fs::create_dir_all(d.parent().unwrap()).unwrap();
        std::fs::write(&d, "a file where the folder should be").unwrap();
        let alive = |_: u32| true;
        let e = take_in(&d, "UDID-1", "iPhone Air", "Login", &alive).unwrap_err();
        assert!(e.downcast_ref::<Busy>().is_none(), "{e}");
        let _ = std::fs::remove_file(&d);
        let held = tmp("held");
        let _c = take_in(&held, "UDID-1", "iPhone Air", "Checkout", &alive).unwrap();
        let e = take_in(&held, "UDID-1", "iPhone Air", "Login", &alive).unwrap_err();
        assert!(e.downcast_ref::<Busy>().is_some(), "{e}");
        let _ = std::fs::remove_dir_all(&held);
    }

    #[test]
    fn this_process_counts_as_running() {
        // The test binary is named graphene-<hash>.
        assert!(graphene_alive(std::process::id()));
        assert!(!graphene_alive(999_999));
    }
}
