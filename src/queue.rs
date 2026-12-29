//! The work queue of a split run (`graphene run <folder> --split`): one graphene per device takes the next flow
//! whenever it is free, so the devices finish together however long each flow turns out to be.
//!
//! The queue is a folder, so it needs no server: each flow is a file in `todo/`, and a device claims one by
//! creating the file of that name in `taken/`, which only one of them can do. (Renaming it would not do: on Windows two
//! devices that rename a file at the same moment can both succeed.) Markers in `alive/` and `active/` say which devices
//! are still taking flows and which are running one (and so may still put a failed flow back for a retry).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::session::RunData;

/// Set for a device's graphene: the queue folder.
pub const ENV: &str = "GRAPHENE_QUEUE";

/// How often a device that waits looks at the queue again.
const POLL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub file: PathBuf,
    /// The `--variants` pass it belongs to ("" without variants).
    #[serde(default)]
    pub variant: String,
    /// 1, or 2 for a retry.
    pub attempt: u32,
    /// A retry is left to another device while one is free: the device it failed on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avoid: Option<String>,
}

/// Write the queue: `items` in the order they are to be taken.
pub fn create(dir: &Path, items: &[Item]) -> std::io::Result<()> {
    for sub in ["todo", "taken", "alive", "active"] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    for (i, item) in items.iter().enumerate() {
        std::fs::write(dir.join("todo").join(format!("1{i:06}.json")), serde_json::to_vec(item).unwrap_or_default())?;
    }
    Ok(())
}

/// Markers are named after the device; ids of physical devices and simulators are safe file names, but be sure.
fn marker(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

/// One device's place in the queue.
pub struct Queue {
    dir: PathBuf,
    me: String,
    retries: u32,
}

impl Queue {
    /// Join the queue named by [`ENV`], as device `device_id`.
    pub fn from_env(device_id: &str) -> Option<Queue> {
        let dir = PathBuf::from(std::env::var_os(ENV)?);
        Queue::join(&dir, device_id).ok()
    }

    pub fn join(dir: &Path, device_id: &str) -> std::io::Result<Queue> {
        let q = Queue { dir: dir.to_path_buf(), me: marker(device_id), retries: 0 };
        std::fs::write(q.dir.join("alive").join(&q.me), b"")?;
        Ok(q)
    }

    fn names(&self, sub: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.dir.join(sub))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }

    /// The flows nobody has taken yet, in order.
    fn todo(&self) -> Vec<String> {
        let mut todo = self.names("todo");
        // (Read after `todo`, so a flow taken in between is in it.)
        let taken = self.names("taken");
        todo.retain(|n| taken.binary_search(n).is_err());
        todo
    }

    /// Take the flow `name`: true for one device only.
    fn claim(&self, name: &str) -> bool {
        if std::fs::OpenOptions::new().write(true).create_new(true).open(self.dir.join("taken").join(name)).is_err() {
            return false;
        }
        // (Only to keep the folder short: it counts as taken either way.)
        let _ = std::fs::remove_file(self.dir.join("todo").join(name));
        true
    }

    /// Another device is running a flow (and may still put one back for a retry).
    fn others_busy(&self) -> bool {
        self.names("active").iter().any(|n| *n != self.me)
    }

    /// Another device is still taking flows: it will take a retry this device should not (a device that ends,
    /// even by crashing, is taken out of the queue by the parent).
    fn others_alive(&self) -> bool {
        self.names("alive").iter().any(|n| *n != self.me)
    }

    fn set_active(&self, on: bool) {
        let p = self.dir.join("active").join(&self.me);
        let _ = if on { std::fs::write(p, b"") } else { std::fs::remove_file(p) };
    }

    /// The next flow to run, or `None` when there is nothing left and no other device can add anything. A flow
    /// this device failed is left for another device while there is one, so a retry tells a flaky flow (it passes
    /// elsewhere) from one that fails on this device; this device takes other flows meanwhile.
    pub fn next(&self) -> Option<Item> {
        loop {
            if crate::util::stopping() {
                return None;
            }
            let todo = self.todo();
            if todo.is_empty() && !self.others_busy() {
                return None;
            }
            let others = !todo.is_empty() && self.others_alive();
            for name in &todo {
                let from = self.dir.join("todo").join(name);
                let Some(item) = std::fs::read(&from).ok().and_then(|b| serde_json::from_slice::<Item>(&b).ok()) else { continue };
                if item.avoid.as_deref() == Some(self.me.as_str()) && others {
                    continue;
                }
                // Busy before taking it, so no other device decides the queue is finished in between.
                self.set_active(true);
                if self.claim(name) {
                    return Some(item);
                }
                self.set_active(false);
            }
            std::thread::sleep(POLL);
        }
    }

    /// The flow taken last is finished.
    pub fn done(&self) {
        self.set_active(false);
    }

    /// Put a flow that failed back, first in line, for one more attempt on another device.
    pub fn retry(&mut self, item: &Item) {
        self.retries += 1;
        let again = Item { attempt: item.attempt + 1, avoid: Some(self.me.clone()), ..item.clone() };
        let name = format!("0{}-{:03}.json", self.me, self.retries);
        let _ = std::fs::write(self.dir.join("todo").join(name), serde_json::to_vec(&again).unwrap_or_default());
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.dir.join("active").join(&self.me));
        let _ = std::fs::remove_file(self.dir.join("alive").join(&self.me));
    }
}

/// A device's graphene ended (even if it crashed): take its markers away so nobody waits for it.
pub fn leave(dir: &Path, device_id: &str) {
    let me = marker(device_id);
    let _ = std::fs::remove_file(dir.join("active").join(&me));
    let _ = std::fs::remove_file(dir.join("alive").join(&me));
}

/// How long each file is expected to take: its time in the newest earlier run that ran it (a passed run
/// preferred: a failed one stops early), else a guess from its number of steps.
pub fn expected_ms(output_root: &Path, files: &[PathBuf]) -> Vec<u64> {
    let mut known: HashMap<String, (bool, u64)> = HashMap::new();
    let mut dirs: Vec<PathBuf> =
        std::fs::read_dir(output_root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs.iter().rev().take(40) {
        let Ok(r) = RunData::load(d) else { continue };
        for f in r.meta.flow_runs {
            let e = known.entry(f.file).or_insert((f.passed, f.duration_ms));
            if f.passed && !e.0 {
                *e = (true, f.duration_ms);
            }
        }
    }
    files
        .iter()
        .map(|p| {
            let key = std::fs::canonicalize(p).unwrap_or(p.clone()).display().to_string();
            known.get(&key).map(|(_, ms)| *ms).unwrap_or_else(|| {
                let text = std::fs::read_to_string(p).unwrap_or_default();
                let steps = crate::flow::parse_flow(&text, Some(p)).map(|f| f.steps.len()).unwrap_or_else(|_| text.lines().count());
                3000 + 1500 * steps as u64
            })
        })
        .collect()
}

/// The queue for `files` (once per variant): longest first, so no long flow is left for the end.
pub fn plan(output_root: &Path, files: &[PathBuf], variants: &[String]) -> Vec<Item> {
    let ms = expected_ms(output_root, files);
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ms[i]), i));
    let passes: Vec<String> = if variants.is_empty() { vec![String::new()] } else { variants.to_vec() };
    passes
        .iter()
        .flat_map(|v| order.iter().map(move |&i| Item { file: files[i].clone(), variant: v.clone(), attempt: 1, avoid: None }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FlowRun, RunMeta};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("graphene-queue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn item(f: &str) -> Item {
        Item { file: f.into(), attempt: 1, ..Default::default() }
    }

    #[test]
    fn each_flow_is_taken_once_by_whichever_device_is_free() {
        let dir = tmp("once");
        let items: Vec<Item> = (0..40).map(|i| item(&format!("f{i}.yaml"))).collect();
        create(&dir, &items).unwrap();
        let taken: Vec<Vec<Item>> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..4)
                .map(|d| {
                    let dir = dir.clone();
                    sc.spawn(move || {
                        let q = Queue::join(&dir, &format!("device-{d}")).unwrap();
                        let mut got = vec![];
                        while let Some(it) = q.next() {
                            got.push(it);
                            q.done();
                        }
                        got
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let _ = std::fs::remove_dir_all(&dir);
        let mut all: Vec<PathBuf> = taken.iter().flatten().map(|i| i.file.clone()).collect();
        all.sort();
        let mut want: Vec<PathBuf> = items.iter().map(|i| i.file.clone()).collect();
        want.sort();
        assert_eq!(all, want);
    }

    #[test]
    fn a_taken_flow_is_not_taken_again_while_its_file_is_still_there() {
        let dir = tmp("left");
        create(&dir, &[item("one.yaml"), item("two.yaml")]).unwrap();
        let (a, b) = (Queue::join(&dir, "A").unwrap(), Queue::join(&dir, "B").unwrap());
        assert!(a.claim("1000000.json") && !b.claim("1000000.json"));
        // Windows can refuse to delete a file that another device has open.
        std::fs::write(dir.join("todo").join("1000000.json"), serde_json::to_vec(&item("one.yaml")).unwrap()).unwrap();
        assert_eq!(b.next().unwrap().file.to_str(), Some("two.yaml"));
        b.done();
        assert_eq!(b.next(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retry_goes_to_the_other_free_device() {
        let dir = tmp("retry");
        create(&dir, &[item("flaky.yaml")]).unwrap();
        let mut a = Queue::join(&dir, "A").unwrap();
        let b = Queue::join(&dir, "B").unwrap();
        let first = a.next().unwrap();
        a.retry(&first);
        a.done();
        // B is free, so A leaves the retry to it.
        let _ = std::fs::write(dir.join("alive").join("B"), b"");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|sc| {
            sc.spawn(|| tx.send(a.next()).unwrap());
            let got = b.next().unwrap();
            assert_eq!((got.file.to_str(), got.attempt, got.avoid.as_deref()), (Some("flaky.yaml"), 2, Some("A")));
            b.done();
            drop(b);
            assert_eq!(rx.recv().unwrap(), None);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_failing_device_takes_other_work_and_leaves_its_retry_to_a_busy_device() {
        let dir = tmp("busy");
        create(&dir, &[item("flaky.yaml"), item("next.yaml")]).unwrap();
        let mut a = Queue::join(&dir, "A").unwrap();
        let b = Queue::join(&dir, "B").unwrap();
        let first = a.next().unwrap();
        assert_eq!(b.next().unwrap().file.to_str(), Some("next.yaml")); // B is busy from here on
        a.retry(&first);
        a.done();
        // A does not take its own retry while B is in the run, even though B is busy: it waits for B.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|sc| {
            sc.spawn(|| tx.send(a.next()).unwrap());
            std::thread::sleep(Duration::from_millis(600));
            assert!(rx.try_recv().is_err(), "A took its own retry");
            b.done();
            let got = b.next().unwrap();
            assert_eq!((got.file.to_str(), got.attempt), (Some("flaky.yaml"), 2));
            b.done();
            drop(b);
            assert_eq!(rx.recv().unwrap(), None);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retry_runs_on_the_same_device_when_it_is_the_only_one() {
        let dir = tmp("alone");
        create(&dir, &[item("flaky.yaml")]).unwrap();
        let mut a = Queue::join(&dir, "A").unwrap();
        let first = a.next().unwrap();
        a.retry(&first);
        a.done();
        assert_eq!(a.next().map(|i| i.attempt), Some(2));
        a.done();
        assert_eq!(a.next(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn longest_flows_go_first_by_their_last_time() {
        let root = tmp("plan");
        let flows = root.join("flows");
        std::fs::create_dir_all(&flows).unwrap();
        let file = |n: &str, steps: usize| {
            let p = flows.join(n);
            std::fs::write(&p, format!("steps:\n{}", "  - launch\n".repeat(steps))).unwrap();
            std::fs::canonicalize(p).unwrap()
        };
        let (short, long, unknown) = (file("short.yaml", 9), file("long.yaml", 2), file("new.yaml", 4));
        // The last run: "long" took 60 s even though it has few steps; "short" took 5 s.
        let run = root.join("out/20261209-120000-suite");
        std::fs::create_dir_all(&run).unwrap();
        let fr =
            |p: &PathBuf, ms| FlowRun { file: p.display().to_string(), passed: true, duration_ms: ms, attempt: 1, ..Default::default() };
        let data = RunData {
            meta: RunMeta { flow_runs: vec![fr(&short, 5000), fr(&long, 60000)], ..Default::default() },
            steps: vec![],
            findings: vec![],
        };
        std::fs::write(run.join("run.json"), serde_json::to_vec(&data).unwrap()).unwrap();
        let order: Vec<String> = plan(&root.join("out"), &[short.clone(), long.clone(), unknown.clone()], &[])
            .iter()
            .map(|i| i.file.file_stem().unwrap().to_string_lossy().to_string())
            .collect();
        let _ = std::fs::remove_dir_all(&root);
        // long 60 s, then new (guessed 3 s + 4 × 1.5 s = 9 s), then short 5 s.
        assert_eq!(order, ["long", "new", "short"]);
    }
}
