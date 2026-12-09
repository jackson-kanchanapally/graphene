//! The same test on several devices at once (`-d "iPhone SE,Pixel 9a"` or `-d all`): one graphene process per
//! device, run in parallel, then one combined run folder (`run.json`, `findings.md`, `devices.md`) that
//! `graphene report` turns into a single PDF.

use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::config::Config;
use crate::device::{self, DeviceInfo, Platform};
use crate::findings::{FindingStore, fingerprint};
use crate::session::{RunData, RunMeta, StepStatus};
use crate::util;

/// Is this `--device` value a list of devices (or `all`)?
pub fn is_multi(spec: Option<&str>) -> bool {
    spec.is_some_and(|s| s.contains(',') || s.trim().eq_ignore_ascii_case("all"))
}

/// The devices a `--device` list names: ids, names, or `all` booted devices (of `platform` when given).
pub fn resolve(cfg: &Config, spec: &str, platform: Option<Platform>) -> Result<Vec<DeviceInfo>> {
    let all: Vec<DeviceInfo> = device::list_devices().into_iter().filter(|d| platform.is_none_or(|p| d.platform == p)).collect();
    if spec.trim().eq_ignore_ascii_case("all") {
        // Only platforms the app is configured for.
        let v: Vec<DeviceInfo> = all.into_iter().filter(|d| platform.is_some() || cfg.app_id(d.platform).is_some()).collect();
        if v.is_empty() {
            bail!("no booted devices or simulators for this app (see `graphene devices`)");
        }
        return Ok(v);
    }
    let mut out: Vec<DeviceInfo> = vec![];
    for want in spec.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        let hit = all
            .iter()
            .find(|d| d.id == want || d.name.eq_ignore_ascii_case(want))
            .or_else(|| all.iter().find(|d| d.name.to_lowercase().contains(&want.to_lowercase())));
        match hit {
            Some(d) if !out.iter().any(|o| o.id == d.id) => out.push(d.clone()),
            Some(_) => {}
            None => bail!(
                "no booted device matches `{want}`. Booted: {}",
                all.iter().map(|d| format!("{} ({})", d.name, d.platform)).collect::<Vec<_>>().join(", ")
            ),
        }
    }
    Ok(out)
}

/// The command line with the device and platform options taken out (each device gets its own).
fn args_without_device() -> Vec<String> {
    let mut out = vec![];
    let mut skip = false;
    for a in std::env::args().skip(1) {
        if std::mem::take(&mut skip) {
            continue;
        }
        if matches!(a.as_str(), "-d" | "--device" | "-p" | "--platform") {
            skip = true;
            continue;
        }
        // The combined report is built once, at the end.
        if a == "--pdf" {
            continue;
        }
        if a.starts_with("--device=")
            || a.starts_with("--platform=")
            || (a.len() > 2 && (a.starts_with("-d") || a.starts_with("-p")) && !a.starts_with("--"))
        {
            continue;
        }
        out.push(a);
    }
    out
}

struct Child {
    info: DeviceInfo,
    status: Option<i32>,
    summary: Option<Value>,
}

/// `GRAPHENE_SHARD=i/n`: this process runs part `i` of `n`.
pub fn parse_shard(v: &str) -> Option<(usize, usize)> {
    let (i, n) = v.split_once('/')?;
    let (i, n) = (i.trim().parse().ok()?, n.trim().parse().ok()?);
    (n > 0 && i < n).then_some((i, n))
}

/// Part `i` of `n` of the files, the parts about equally long: the longest files are dealt first, each to the part
/// with the fewest steps so far. Files keep their order within a part.
pub fn shard(files: &[PathBuf], i: usize, n: usize) -> Vec<PathBuf> {
    let weight = |p: &PathBuf| -> usize {
        let text = std::fs::read_to_string(p).unwrap_or_default();
        let steps = crate::flow::parse_flow(&text, Some(p)).map(|f| f.steps.len()).unwrap_or_else(|_| text.lines().count());
        steps.max(1)
    };
    let mut order: Vec<(usize, usize)> = files.iter().enumerate().map(|(k, p)| (k, weight(p))).collect();
    order.sort_by_key(|&(k, w)| (std::cmp::Reverse(w), k));
    let mut load = vec![0usize; n];
    let mut mine = vec![];
    for (k, w) in order {
        let part = (0..n).min_by_key(|&j| (load[j], j)).unwrap_or(0);
        load[part] += w;
        if part == i {
            mine.push(k);
        }
    }
    mine.sort();
    mine.into_iter().map(|k| files[k].clone()).collect()
}

/// Run the command once per device in parallel and combine the results. Returns the exit code. With `split`,
/// each device runs its own share of the files (`run --split`) instead of all of them.
pub fn run(cfg: &Config, devices: Vec<DeviceInfo>, json_out: bool, pdf: bool, split: bool) -> Result<i32> {
    let exe = std::env::current_exe()?;
    let base_args = args_without_device();
    let has_json = base_args.iter().any(|a| a == "--json");
    // Simulators capture API calls through the Mac's one system proxy: only one of them can at a time.
    let captures = |d: &DeviceInfo| {
        d.platform == Platform::Ios
            && d.kind == "simulator"
            && cfg.network.capture != crate::config::CaptureMode::Off
            && (cfg.network.ios_system_proxy || crate::network::macproxy::ca_marker(&d.id).is_file())
    };
    let capturing: Vec<&DeviceInfo> = devices.iter().filter(|d| captures(d)).collect();
    let ios_proxy = capturing.len() > 1;
    if !json_out {
        eprintln!(
            "graphene · {} devices{}: {}",
            devices.len(),
            if split { ", flows split between them" } else { "" },
            devices.iter().map(|d| format!("{} ({})", d.name, d.platform)).collect::<Vec<_>>().join(", ")
        );
        if ios_proxy {
            eprintln!(
                "note: the iOS simulators share the Mac's network, so only {} captures API calls.",
                capturing.first().map(|d| d.name.as_str()).unwrap_or("one")
            );
        }
    }
    let mut handles = vec![];
    for (i, d) in devices.iter().enumerate() {
        let mut args = base_args.clone();
        args.extend(["-d".into(), d.id.clone(), "-p".into(), d.platform.to_string()]);
        if !has_json {
            args.push("--json".into());
        }
        let mut cmd = Command::new(&exe);
        if split {
            cmd.env("GRAPHENE_SHARD", format!("{i}/{}", devices.len()));
        }
        cmd.args(&args)
            .env("GRAPHENE_DEVICE_LABEL", &d.name)
            .env("GRAPHENE_PROXY_PORT", (cfg.network.proxy_port + i as u16).to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if ios_proxy && captures(d) && capturing.first().is_some_and(|f| f.id != d.id) {
            cmd.env("GRAPHENE_NO_NETWORK", "1");
        }
        let mut child = cmd.spawn()?;
        let label = d.name.clone();
        let quiet = json_out;
        let err = child.stderr.take();
        let errs = std::thread::spawn(move || {
            if let Some(e) = err {
                for line in std::io::BufReader::new(e).lines().map_while(Result::ok) {
                    if !quiet {
                        eprintln!("[{label}] {line}");
                    }
                }
            }
        });
        handles.push((d.clone(), child, errs));
    }
    let mut children = vec![];
    for (info, mut child, errs) in handles {
        let mut out = String::new();
        if let Some(mut o) = child.stdout.take() {
            use std::io::Read;
            let _ = o.read_to_string(&mut out);
        }
        let status = child.wait().ok().and_then(|s| s.code());
        let _ = errs.join();
        let summary = serde_json::from_str::<Value>(&out).ok();
        children.push(Child { info, status, summary });
    }

    let (dir, data) = combine(cfg, &children, split)?;
    let pdf_path = if pdf {
        Some(crate::report::build(cfg, crate::report::ReportInput { data: &data, run_dir: &dir, feature: None }, None)?)
    } else {
        None
    };
    let code = children.iter().map(|c| c.status.unwrap_or(2)).max().unwrap_or(2);
    let rows: Vec<Value> = children
        .iter()
        .map(|c| {
            let s = c.summary.as_ref();
            serde_json::json!({
                "device": c.info.name, "platform": c.info.platform, "id": c.info.id,
                "status": s.and_then(|s| s.get("status")).cloned().unwrap_or(Value::String("error".into())),
                "run_dir": s.and_then(|s| s.get("run_dir")).cloned(),
                "findings": s.and_then(|s| s.get("findings")).and_then(Value::as_array).map(|a| a.len()).unwrap_or(0),
                "changes_since_last_run": s.and_then(|s| s.get("changes_since_last_run")).and_then(|c| c.get("summary")).cloned(),
            })
        })
        .collect();
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "status": data.meta.status, "run_dir": dir, "summary_file": dir.join("devices.md"),
                "analysis_file": dir.join(crate::analysis::FILE), "stuck": data.meta.stuck, "pdf": pdf_path, "devices": rows,
            }))?
        );
    } else {
        eprintln!();
        for r in &rows {
            let status = r["status"].as_str().unwrap_or("error");
            let icon = match status {
                "passed" => "✅",
                "passed_with_issues" => "🟡",
                "failed" => "❌",
                _ => "⚠️",
            };
            eprintln!("{icon} {:<28} {:<20} {} findings", r["device"].as_str().unwrap_or(""), status, r["findings"]);
        }
        if !data.meta.stuck.is_empty() {
            eprintln!("\n{} flow step(s) could not find their element: see analysis.md", data.meta.stuck.len());
        }
        eprintln!("\ncombined: {}", dir.join("devices.md").display());
        eprintln!("analysis: {}", dir.join(crate::analysis::FILE).display());
        if let Some(p) = &pdf_path {
            eprintln!("pdf:      {}", p.display());
        }
    }
    Ok(code)
}

/// One run folder for all devices: steps and findings labelled with their device.
fn combine(cfg: &Config, children: &[Child], split: bool) -> Result<(PathBuf, RunData)> {
    let runs: Vec<(&DeviceInfo, Option<(PathBuf, RunData)>)> = children
        .iter()
        .map(|c| {
            let dir = c.summary.as_ref().and_then(|s| s.get("run_dir")).and_then(Value::as_str).map(PathBuf::from);
            (&c.info, dir.and_then(|d| RunData::load(&d).ok().map(|r| (d, r))))
        })
        .collect();
    let base_name = runs
        .iter()
        .find_map(|(d, r)| r.as_ref().map(|(_, r)| r.meta.name.trim_end_matches(&format!(" ({})", d.name)).to_string()))
        .unwrap_or_else(|| "devices".into());
    let run_id = format!("{}-{}-{}", util::run_stamp(), util::slug(&base_name), if split { "split" } else { "devices" });
    let dir = cfg.output_root().join(&run_id);
    std::fs::create_dir_all(&dir)?;

    let mut steps = vec![];
    let mut store = FindingStore::default();
    let mut by_issue: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut statuses = vec![];
    let mut stuck = vec![];
    let mut sources = BTreeMap::new();
    let mut flows: Vec<String> = vec![];
    let mut md = format!(
        "# {base_name} {} {} devices\n\n| Device | Platform | Status | Steps failed | Findings | Run folder |\n|---|---|---|---|---|---|\n",
        if split { "split across" } else { "on" },
        runs.len()
    );
    for (d, r) in &runs {
        let Some((rdir, r)) = r else {
            statuses.push("error".to_string());
            md.push_str(&format!("| {} | {} | error (did not finish) | - | - | - |\n", d.name, d.platform));
            continue;
        };
        statuses.push(r.meta.status.clone());
        let failed = r.steps.iter().filter(|s| s.status == StepStatus::Failed).count();
        md.push_str(&format!(
            "| {} | {} {} | {} | {failed} | {} | {} |\n",
            d.name,
            d.platform,
            r.meta.os_version,
            r.meta.status,
            r.findings.len(),
            rdir.display()
        ));
        let abs = |p: &str| rdir.join(p).display().to_string();
        let offset = steps.len();
        for s in &r.steps {
            let mut s = s.clone();
            s.index += offset;
            s.flow = Some(format!("{} · {}", d.name, s.flow.clone().unwrap_or_else(|| r.meta.name.clone())));
            s.screenshot = s.screenshot.as_deref().map(abs);
            s.findings.clear();
            steps.push(s);
        }
        for f in &r.findings {
            let devs = &mut by_issue.entry(fingerprint_without_flow(f)).or_insert_with(|| (f.title.clone(), vec![])).1;
            if !devs.contains(&d.name) {
                devs.push(d.name.clone());
            }
            let mut f = f.clone();
            // Split runs: devices ran different flows, so the same issue twice (in a shared setup flow, say) is one.
            let same_issue = fingerprint(&f);
            f.title = format!("{} [{}]", f.title, d.name);
            f.step = f.step.map(|i| i + offset);
            f.evidence = f.evidence.iter().map(|p| abs(p)).collect();
            f.fix_prompt_file = f.fix_prompt_file.as_deref().map(abs);
            f.key = if split { same_issue } else { format!("{}|{}", d.id, fingerprint(&f)) };
            store.add(f);
        }
        for st in &r.meta.stuck {
            let mut st = st.clone();
            st.flow = format!("{} · {}", d.name, st.flow);
            st.run_step += offset;
            st.screenshot = st.screenshot.as_deref().map(abs);
            stuck.push(st);
        }
        sources.extend(r.meta.sources.clone());
        for fl in &r.meta.flows {
            if !flows.contains(fl) {
                flows.push(fl.clone());
            }
        }
    }
    if !by_issue.is_empty() && !split {
        let n = runs.len();
        let (everywhere, some): (Vec<_>, Vec<_>) = by_issue.values().partition(|(_, devs)| devs.len() == n);
        if !everywhere.is_empty() {
            md.push_str("\n## On every device\n\n");
            for (t, _) in &everywhere {
                md.push_str(&format!("- {t}\n"));
            }
        }
        if !some.is_empty() {
            md.push_str("\n## Only on some devices\n\n");
            for (t, devs) in &some {
                md.push_str(&format!("- {t}: {}\n", devs.join(", ")));
            }
        }
    }
    std::fs::write(dir.join("devices.md"), &md)?;

    let worst = ["error", "failed", "passed_with_issues", "passed"].iter().find(|s| statuses.iter().any(|x| x == *s)).unwrap_or(&"error");
    let first = runs.iter().find_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.clone())).unwrap_or_default();
    let meta = RunMeta {
        run_id: run_id.clone(),
        name: base_name.clone(),
        feature: first.feature.clone(),
        project: first.project.clone(),
        platform: unique(runs.iter().map(|(d, _)| d.platform.to_string())),
        device: runs.iter().map(|(d, _)| d.name.clone()).collect::<Vec<_>>().join(", "),
        device_id: format!("{} devices", runs.len()),
        os_version: unique(runs.iter().filter_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.os_version.clone()))),
        app_id: unique(runs.iter().filter_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.app_id.clone()))),
        app_version: first.app_version.clone(),
        started_at: first.started_at.clone(),
        finished_at: Some(util::now_rfc3339()),
        duration_ms: runs.iter().filter_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.duration_ms)).max().unwrap_or(0),
        status: worst.to_string(),
        mode: if split { "split" } else { "devices" }.into(),
        flows: if split { flows } else { first.flows.clone() },
        sources,
        stuck,
        network_capture: unique(runs.iter().filter_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.network_capture.clone()))),
        notes: vec![format!(
            "Combined from {} device runs{}; see devices.md.",
            runs.len(),
            if split { ", each running its share of the flows" } else { "" }
        )],
        tool_version: env!("CARGO_PKG_VERSION").into(),
        dir: dir.display().to_string(),
        ..Default::default()
    };
    let data = RunData { meta, steps, findings: store.items.clone() };
    std::fs::write(dir.join("run.json"), serde_json::to_vec_pretty(&data)?)?;
    let mut meta_json = serde_json::to_value(&data.meta)?;
    meta_json["feature"] = Value::String(data.meta.feature.clone().unwrap_or_else(|| "-".into()));
    crate::findings::write_files(&dir, &meta_json, &store)?;
    let _ = std::fs::write(dir.join("junit.xml"), crate::publish::junit(&data));
    let _ = crate::analysis::write(&dir, &data);
    Ok((dir, data))
}

fn fingerprint_without_flow(f: &crate::findings::Finding) -> String {
    let mut g = f.clone();
    g.flow = None;
    fingerprint(&g)
}

fn unique(it: impl Iterator<Item = String>) -> String {
    let mut v: Vec<String> = it.collect();
    v.sort();
    v.dedup();
    v.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shards_cover_every_file_once_and_balance() {
        let dir = std::env::temp_dir().join(format!("graphene-shard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut files = vec![];
        for (name, steps) in [("a", 10), ("b", 2), ("c", 7), ("d", 3), ("e", 5)] {
            let p = dir.join(format!("{name}.yaml"));
            std::fs::write(&p, format!("steps:\n{}", "  - launch\n".repeat(steps))).unwrap();
            files.push(p);
        }
        let parts: Vec<Vec<PathBuf>> = (0..2).map(|i| shard(&files, i, 2)).collect();
        let _ = std::fs::remove_dir_all(&dir);
        let mut all: Vec<&PathBuf> = parts.iter().flatten().collect();
        all.sort();
        assert_eq!(all, files.iter().collect::<Vec<_>>());
        let names = |v: &Vec<PathBuf>| v.iter().map(|p| p.file_stem().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>();
        // The longest first, each to the lighter part: a(10) | c(7), e(5) → 10 | 12, d(3) → 13 | 12, b(2) → 13 | 14.
        assert_eq!(names(&parts[0]), ["a", "d"]);
        assert_eq!(names(&parts[1]), ["b", "c", "e"]);
        assert_eq!(parse_shard("1/3"), Some((1, 3)));
        assert_eq!(parse_shard("3/3"), None);
    }
    #[test]
    fn device_lists() {
        assert!(super::is_multi(Some("iPhone SE, Pixel 9a")));
        assert!(super::is_multi(Some("all")));
        assert!(!super::is_multi(Some("emulator-5554")));
        assert!(!super::is_multi(None));
    }
}
