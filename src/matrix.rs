//! The same test on several devices at once (`-d "iPhone SE,Pixel 9a"` or `-d all`): one graphene process per
//! device, run in parallel, then one combined run folder (`run.json`, added to the results workbook) that
//! `graphene report` turns into a single PDF.

use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::Config;
use crate::device::{self, DeviceInfo, Platform};
use crate::findings::{Category, FindingStore, Severity, fingerprint, issue_key};
use crate::session::{Flaky, FlowRun, RunData, RunMeta, StepStatus};
use crate::{term, util};

/// Is this `--device` value a list of devices (or `all`)?
pub fn is_multi(spec: Option<&str>) -> bool {
    spec.is_some_and(|s| s.contains(',') || s.trim().eq_ignore_ascii_case("all"))
}

/// The devices a `--device` list names: ids, names, or `all` booted devices (of `platform` when given).
pub fn resolve(cfg: &Config, spec: &str, platform: Option<Platform>) -> Result<Vec<DeviceInfo>> {
    let every = spec.trim().eq_ignore_ascii_case("all");
    let names: Vec<&str> = if every { vec![] } else { spec.split(',').map(str::trim).filter(|w| !w.is_empty()).collect() };
    let all: Vec<DeviceInfo> =
        device::list_for(cfg, platform, &names).into_iter().filter(|d| platform.is_none_or(|p| d.platform == p)).collect();
    if spec.trim().eq_ignore_ascii_case("all") {
        // Only platforms the app is configured for.
        let v: Vec<DeviceInfo> = all.into_iter().filter(|d| platform.is_some() || cfg.app_id(d.platform).is_some()).collect();
        if v.is_empty() {
            bail!("no booted devices or simulators for this app (see `graphene devices`)");
        }
        // Devices another graphene run is testing on (another harness, another terminal) are left to it.
        let (busy, free): (Vec<DeviceInfo>, Vec<DeviceInfo>) = v.into_iter().partition(|d| crate::claim::holder(&d.id).is_some());
        for d in &busy {
            if let Some(h) = crate::claim::holder(&d.id) {
                eprintln!("note: {}: left out.", h.describe());
            }
        }
        if free.is_empty() {
            bail!("every booted device for this app is in use by another graphene run (see the notes above)");
        }
        return Ok(free);
    }
    let mut out: Vec<DeviceInfo> = vec![];
    for want in spec.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        let hit = all
            .iter()
            .find(|d| d.id == want || d.name.eq_ignore_ascii_case(want))
            .or_else(|| all.iter().find(|d| d.name.to_lowercase().contains(&want.to_lowercase())));
        match hit {
            Some(d) if !out.iter().any(|o| o.id == d.id) => {
                if let Some(h) = crate::claim::holder(&d.id) {
                    bail!("{}. Name another device, or wait for that run to finish.", h.describe());
                }
                out.push(d.clone())
            }
            Some(_) => {}
            None => bail!(
                "no booted device matches `{want}`. Booted: {}",
                all.iter().map(|d| format!("{} ({})", d.name, d.platform)).collect::<Vec<_>>().join(", ")
            ),
        }
    }
    Ok(out)
}

/// The devices that share out the flows of a split run. One browser is started several times instead of all of them
/// once: a flow runs in one of them only.
pub fn for_split(cfg: &Config, spec: Option<&str>, platform: Option<Platform>) -> Result<Vec<DeviceInfo>> {
    let mut v = resolve(cfg, spec.unwrap_or("all"), platform)?;
    if spec.is_none_or(|s| s.trim().eq_ignore_ascii_case("all")) && v.iter().any(|d| d.platform == Platform::Web) {
        let phones = v.iter().any(|d| d.platform != Platform::Web);
        if phones {
            v.retain(|d| d.platform != Platform::Web);
        } else {
            let cores = std::thread::available_parallelism().map_or(2, usize::from);
            v = (1..=(cores / 2).clamp(1, 6)).map(|n| device::web::copy(&v[0], &n.to_string())).collect();
        }
    }
    Ok(v)
}

/// No more copies of a browser than there are flows to share out: each takes time to start, and has nothing to do.
/// (Devices stay as they are: they run already.)
pub fn enough(mut devices: Vec<DeviceInfo>, flows: usize) -> Vec<DeviceInfo> {
    if devices.iter().all(device::web::is_copy) {
        devices.truncate(flows.max(1));
    }
    devices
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

/// Run the command once per device in parallel and combine the results. Returns the exit code. With a `split`
/// queue (`run --split`), the devices share out its flows instead of each running all of them.
pub fn run(cfg: &Config, devices: Vec<DeviceInfo>, json_out: bool, pdf: bool, split: Option<Vec<crate::queue::Item>>) -> Result<i32> {
    let queue_dir = match &split {
        Some(items) => {
            cfg.ensure_workspace();
            let d = cfg.output_root().join(format!(".queue-{}-{}", util::run_stamp(), std::process::id()));
            crate::queue::create(&d, items)?;
            Some(d)
        }
        None => None,
    };
    let split = queue_dir.is_some();
    let exe = std::env::current_exe()?;
    let base_args = args_without_device();
    let has_json = base_args.iter().any(|a| a == "--json");
    if !json_out && term::err().on() {
        let what = format!("{} devices{}", devices.len(), if split { ", flows split between them" } else { "" });
        let mut about = vec![what.as_str()];
        about.extend(devices.iter().map(|d| d.name.as_str()));
        eprintln!("\n{}\n", term::err().header(&about));
    } else if !json_out {
        eprintln!(
            "graphene · {} devices{}: {}",
            devices.len(),
            if split { ", flows split between them" } else { "" },
            devices.iter().map(|d| format!("{} ({})", d.name, d.platform)).collect::<Vec<_>>().join(", ")
        );
    }
    let _server = if devices.iter().any(|d| d.platform == Platform::Web) { device::web::shared_server(cfg)? } else { None };
    let mut handles = vec![];
    let mut pids = vec![];
    let wide = devices.iter().map(|d| d.name.chars().count()).max().unwrap_or(0);
    for (i, d) in devices.iter().enumerate() {
        let mut args = base_args.clone();
        args.extend(["-d".into(), d.id.clone(), "-p".into(), d.platform.to_string()]);
        if !has_json {
            args.push("--json".into());
        }
        let mut cmd = Command::new(&exe);
        if let Some(q) = &queue_dir {
            cmd.env(crate::queue::ENV, q);
        }
        cmd.args(&args)
            .env("GRAPHENE_DEVICE_LABEL", &d.name)
            .env("GRAPHENE_PROXY_PORT", (cfg.network.proxy_port + i as u16).to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // (Its own group: a Ctrl-C reaches it once, passed on below.)
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        pids.push(child.id());
        let label = d.name.clone();
        let quiet = json_out;
        let err = child.stderr.take();
        let errs = std::thread::spawn(move || {
            if let Some(e) = err {
                for line in std::io::BufReader::new(e).lines().map_while(Result::ok) {
                    if !quiet {
                        let p = term::err();
                        let pad = " ".repeat(if p.on() { wide - label.chars().count() } else { 0 });
                        eprintln!("{}{pad} {}", p.muted(&format!("[{label}]")), p.line(&line));
                    }
                }
            }
        });
        // Waited for side by side: a device that ends (or crashes) leaves the queue at once, so no other waits for it.
        let (info, q) = (d.clone(), queue_dir.clone());
        handles.push(std::thread::spawn(move || {
            let mut out = String::new();
            if let Some(mut o) = child.stdout.take() {
                use std::io::Read;
                let _ = o.read_to_string(&mut out);
            }
            let status = child.wait().ok().and_then(|s| s.code());
            if let Some(q) = &q {
                crate::queue::leave(q, &info.id);
            }
            let _ = errs.join();
            Child { info, status, summary: serde_json::from_str::<Value>(&out).ok() }
        }));
    }
    // Asked to stop: every device's run ends in order, and what they did is combined. (On Windows Ctrl-C reaches them all.)
    #[cfg(unix)]
    while handles.iter().any(|h| !h.is_finished()) {
        if util::stopping() {
            let _ = Command::new("kill").arg("-TERM").args(pids.iter().map(u32::to_string)).stderr(Stdio::null()).status();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    #[cfg(not(unix))]
    drop(pids);
    let children: Vec<Child> = handles.into_iter().filter_map(|h| h.join().ok()).collect();
    if let Some(q) = &queue_dir {
        let _ = std::fs::remove_dir_all(q);
    }

    let (dir, data) = combine(cfg, &children, split)?;
    let pdf_path = if pdf {
        Some(crate::report::build(cfg, crate::report::ReportInput { data: &data, run_dir: &dir, feature: None }, None)?)
    } else {
        None
    };
    let code = children.iter().map(|c| c.status.unwrap_or(2)).max().unwrap_or(2);
    let code = crate::rules::exit_code(&data, code);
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
                "status": data.meta.status, "errors": data.meta.errors, "run_dir": dir, "workbook": crate::workbook::path(cfg),
                "analysis": crate::analysis::run_text(&dir).ok(), "stuck": data.meta.stuck, "flaky": data.meta.flaky,
                "changes_since_last_run": data.meta.compared_with.as_ref().and_then(|_| crate::compare::load(&dir)).map(|c| c.headline()),
                "not_confirmed": crate::rules::details(&data), "pdf": pdf_path, "devices": rows,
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
            let status = if status == "error" && util::stopping() { "stopped" } else { status };
            let p = term::err();
            if p.on() {
                let (role, sign, words) = term::status(status);
                let name = format!("{:<28}", r["device"].as_str().unwrap_or(""));
                let found = p.muted(&format!("{} findings", r["findings"]));
                eprintln!("  {} {} {} {found}", p.as_a(role, sign), p.strong(&name), p.as_a(role, &format!("{words:<20}")));
                continue;
            }
            eprintln!("{icon} {:<28} {:<20} {} findings", r["device"].as_str().unwrap_or(""), status, r["findings"]);
        }
        if split {
            let icon = match data.meta.status.as_str() {
                "passed" => "✅",
                "passed_with_issues" => "🟡",
                _ => "❌",
            };
            let p = term::err();
            if p.on() {
                let (role, _, words) = term::status(&data.meta.status);
                eprintln!("\n  {}  whole suite", p.badge(role, &words.to_uppercase()));
            } else {
                eprintln!("\n{icon} whole suite: {}", data.meta.status.to_uppercase());
            }
        }
        if let Some(w) = data.why() {
            eprintln!("{w}");
        }
        crate::print_not_started(&data);
        for f in &data.meta.flaky {
            eprintln!("  ↻ flaky: {} failed on {}, passed on {}", f.flow, f.failed_on, f.passed_on);
        }
        if !data.meta.stuck.is_empty() {
            eprintln!("\n{} flow step(s) could not find their element: see `graphene results`", data.meta.stuck.len());
        }
        if let Some(c) = data.meta.compared_with.as_ref().and_then(|_| crate::compare::load(&dir)) {
            eprintln!("{}", c.headline());
        }
        if let Some(n) = crate::rules::summary(&data) {
            eprintln!("\n{n}");
        }
        if let Some(g) = crate::coverage::after_run(&dir) {
            eprintln!("\n{}", crate::ui::plain_step(&g));
        }
        let list = crate::findings::by_test(&data.findings, &crate::test_names(&data), term::err());
        if !list.is_empty() {
            eprintln!("\n{}", list.trim_end());
        }
        eprintln!();
        crate::next_steps(&data.findings, crate::workbook::path(cfg).as_deref(), &dir, pdf_path.as_deref());
    }
    Ok(code)
}

/// Retried flows across the devices of a split run: for each device, the run steps of first attempts that failed
/// and then passed on the retry (forgiven), and what is reported about them.
fn flaky_attempts(runs: &[(&DeviceInfo, Option<(PathBuf, RunData)>)]) -> (Vec<(usize, usize, usize)>, Vec<Flaky>) {
    let mut forgiven = vec![];
    let mut flaky = vec![];
    for (i, (d, r)) in runs.iter().enumerate() {
        let Some((_, r)) = r else { continue };
        for first in r.meta.flow_runs.iter().filter(|f| f.attempt == 1 && !f.passed) {
            let retry = runs.iter().filter_map(|(d2, r2)| Some((d2, r2.as_ref()?))).find_map(|(d2, (_, r2))| {
                r2.meta.flow_runs.iter().find(|f| f.attempt == 2 && f.file == first.file && f.variant == first.variant).map(|f| (d2, f))
            });
            let Some((d2, again)) = retry else { continue };
            if !again.passed {
                continue;
            }
            let error = r.steps[first.first_step.saturating_sub(1)..first.last_step.min(r.steps.len())]
                .iter()
                .find(|s| s.status == StepStatus::Failed)
                .map(|s| format!("{}: {}", s.action, s.error.clone().unwrap_or_default()))
                .unwrap_or_default();
            forgiven.push((i, first.first_step, first.last_step));
            flaky.push(Flaky {
                flow: first.name.clone(),
                file: first.file.clone(),
                failed_on: d.name.clone(),
                passed_on: d2.name.clone(),
                error,
            });
        }
    }
    (forgiven, flaky)
}

/// One run folder for all devices. Several devices running the same test: steps and findings labelled with their
/// device. A split run: one run of the whole suite, its flows under their own names (so it lines up with earlier
/// runs of the suite), flows that only failed once marked flaky, and compared with the previous run.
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
    cfg.ensure_workspace();
    std::fs::create_dir_all(&dir)?;
    let (forgiven, flaky) = if split && cfg.flows.retry { flaky_attempts(&runs) } else { (vec![], vec![]) };
    let in_forgiven = |dev: usize, step: usize| forgiven.iter().any(|&(i, a, b)| i == dev && (a..=b).contains(&step));

    let mut steps = vec![];
    let mut store = FindingStore::default();
    let mut by_issue: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut statuses = vec![];
    let mut stuck = vec![];
    let mut sources = BTreeMap::new();
    let mut flows: Vec<String> = vec![];
    let mut flow_runs = vec![];
    let mut api = vec![];
    let mut md = format!(
        "# {base_name} {} {} devices\n\n| Device | Platform | Status | Steps failed | Findings | Run folder |\n|---|---|---|---|---|---|\n",
        if split { "split across" } else { "on" },
        runs.len()
    );
    let (mut errors, mut unfinished) = (vec![], vec![]);
    let mut not_started: Vec<crate::session::NotStarted> = vec![];
    for (dev, (d, r)) in runs.iter().enumerate() {
        let Some((rdir, r)) = r else {
            statuses.push("error".to_string());
            errors.push(format!("{}: the run did not finish", d.name));
            md.push_str(&format!("| {} | {} | error (did not finish) | - | - | - |\n", d.name, d.platform));
            continue;
        };
        statuses.push(r.meta.status.clone());
        errors.extend(r.meta.errors.iter().map(|e| format!("{}: {e}", d.name)));
        // (A mistake in a test's file is the same on every device.)
        for t in &r.meta.not_started {
            if !not_started.iter().any(|x| x.file == t.file && x.error == t.error) {
                not_started.push(t.clone());
            }
        }
        unfinished.extend(r.meta.unfinished.iter().map(|f| if split { f.clone() } else { format!("{} · {f}", d.name) }));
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
            let own = s.index;
            s.index += offset;
            s.screenshot = s.screenshot.as_deref().map(abs);
            s.findings.clear();
            if !split {
                s.flow = Some(format!("{} · {}", d.name, s.flow.clone().unwrap_or_else(|| r.meta.name.clone())));
            } else if s.status == StepStatus::Failed && in_forgiven(dev, own) {
                s.status = StepStatus::Skipped;
                s.error = Some(format!("failed on {}, then passed when run again: {}", d.name, s.error.unwrap_or_default()));
            } else if s.status == StepStatus::Failed {
                s.error = Some(format!("on {}: {}", d.name, s.error.unwrap_or_default()));
            }
            steps.push(s);
        }
        for f in &r.findings {
            // A step failure of an attempt that passed when run again is not an app issue; anything else it found
            // (a crash, a failing API call) still is.
            if split && f.category == Category::Functional && f.step.is_some_and(|st| in_forgiven(dev, st)) {
                continue;
            }
            let devs = &mut by_issue.entry(fingerprint_without_flow(f)).or_insert_with(|| (f.title.clone(), vec![])).1;
            if !devs.contains(&d.name) {
                devs.push(d.name.clone());
            }
            let (mut f, was) = (f.clone(), f.id.clone());
            f.step = f.step.map(|i| i + offset);
            f.evidence = f.evidence.iter().map(|p| abs(p)).collect();
            f.fix_prompt_file = f.fix_prompt_file.as_deref().map(abs);
            if split {
                // Devices ran different flows: the same issue twice (on a screen both reached, in a shared setup
                // flow, in a retry) is one, naming every device it was seen on.
                f.key = issue_key(&f);
                if let Some(seen) = store.items.iter_mut().find(|x| x.key == f.key) {
                    if !seen.description.contains(&format!("Also on {}.", d.name))
                        && !seen.description.contains(&format!("Device: {} (", d.name))
                    {
                        seen.description.push_str(&format!(" Also on {}.", d.name));
                    }
                    continue;
                }
                f.description.push_str(&format!("\n\nDevice: {} ({} {}).", d.name, d.platform, r.meta.os_version));
            } else {
                // The same test on each device: what several of them saw is one issue, to fix and to publish once.
                f.key = fingerprint(&f);
                if let Some(seen) = store.items.iter_mut().find(|x| x.key == f.key) {
                    seen.seen_at.extend(f.step);
                    if !seen.devices.contains(&d.name) {
                        seen.devices.push(d.name.clone());
                    }
                    let shots = f.evidence.into_iter().filter(|e| !e.contains("/api/GF-"));
                    seen.evidence.extend(shots.take(1));
                    continue;
                }
                f.devices = vec![d.name.clone()];
            }
            // (Its number is another one here: the files of its call and what is written of them go by the new one.)
            if let Some(id) = store.add(f) {
                let from = rdir.join("api").join(&was);
                let moved = from.is_dir() && copy_files(&from, &dir.join("api").join(&id)).is_ok();
                if let Some(f) = store.get_mut(&id) {
                    renumber(f, &was, &id, moved.then_some(from.as_path()));
                }
            }
        }
        for st in &r.meta.stuck {
            if split && in_forgiven(dev, st.run_step) {
                continue;
            }
            let mut st = st.clone();
            st.flow = format!("{} · {}", d.name, st.flow);
            st.run_step += offset;
            st.screenshot = st.screenshot.as_deref().map(abs);
            stuck.push(st);
        }
        for fr in &r.meta.flow_runs {
            flow_runs.push(FlowRun {
                first_step: fr.first_step + offset,
                last_step: fr.last_step + offset,
                device: d.name.clone(),
                ..fr.clone()
            });
        }
        sources.extend(r.meta.sources.clone());
        for fl in &r.meta.flows {
            if !flows.contains(fl) {
                flows.push(fl.clone());
            }
        }
        api.extend(crate::compare::load_api(rdir).into_iter().map(|a| crate::compare::ApiCall { device: d.name.clone(), ..a }));
    }
    if !split {
        let ran = runs.iter().filter(|(_, r)| r.is_some()).count();
        for f in &mut store.items {
            // (Seen on every device: nothing to say about where.)
            if f.devices.len() >= ran {
                f.devices.clear();
            } else {
                f.description.push_str(&format!("\n\nSeen only on {}.", f.devices.join(", ")));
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
    if !flaky.is_empty() {
        md.push_str("\n## Flaky: failed once, passed when run again\n\n");
        for f in &flaky {
            md.push_str(&format!("- {}: failed on {}, passed on {} ({})\n", f.flow, f.failed_on, f.passed_on, util::short(&f.error, 160)));
        }
    }
    if cfg.report.markdown {
        std::fs::write(dir.join("devices.md"), &md)?;
    }

    let worst = ["error", "failed", "passed_with_issues", "passed"].iter().find(|s| statuses.iter().any(|x| x == *s)).unwrap_or(&"error");
    // A split run's status is that of the whole suite, after flaky attempts are set aside (as in Session::finish).
    let status = if !split || *worst == "error" {
        worst.to_string()
    } else if steps.iter().any(|s| s.status == StepStatus::Failed) || store.items.iter().any(|f| f.severity <= Severity::High) {
        "failed".into()
    } else if store.items.iter().any(|f| f.severity <= Severity::Low) {
        "passed_with_issues".into()
    } else {
        "passed".into()
    };
    let first = runs.iter().find_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.clone())).unwrap_or_default();
    let mut notes =
        vec![format!("Combined from {} device runs{}.", runs.len(), if split { ", which took the flows from one queue" } else { "" })];
    if !flaky.is_empty() {
        notes.push(format!("{} flow(s) failed once and passed when run again: flaky, not counted as failures.", flaky.len()));
    }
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
        status,
        mode: if split { "split" } else { "devices" }.into(),
        flows: if split { flows } else { first.flows.clone() },
        sources,
        stuck,
        not_started,
        flow_runs,
        flaky,
        errors,
        unfinished,
        network_capture: unique(runs.iter().filter_map(|(_, r)| r.as_ref().map(|(_, r)| r.meta.network_capture.clone()))),
        notes,
        tool_version: env!("CARGO_PKG_VERSION").into(),
        dir: dir.display().to_string(),
        ..Default::default()
    };
    let mut data = RunData { meta, steps, findings: store.items.clone() };
    // The parts of a split run are not compared on their own (each got different flows): the whole run is.
    if split && data.meta.status != "error" {
        if !api.is_empty() {
            let _ = std::fs::write(dir.join("api.json"), serde_json::to_vec_pretty(&api).unwrap_or_default());
        }
        if let Some((base_dir, base)) = crate::compare::previous_run(&cfg.output_root(), &data) {
            let changes = crate::compare::compare(&base, &base_dir, &data, &crate::compare::load_api(&base_dir), &api);
            crate::compare::mark_regressions(&mut data.findings, &data.steps, &changes);
            data.meta.compared_with = Some(base.meta.run_id.clone());
            data.meta.notes.push(changes.headline());
            let _ = crate::compare::write(&dir, &changes, cfg.report.markdown);
            store = FindingStore::from_items(data.findings.clone());
        }
    }
    std::fs::write(dir.join("run.json"), serde_json::to_vec_pretty(&data)?)?;
    let mut meta_json = serde_json::to_value(&data.meta)?;
    meta_json["feature"] = Value::String(data.meta.feature.clone().unwrap_or_else(|| "-".into()));
    crate::coverage::write(cfg, &dir, &data);
    if cfg.report.markdown {
        crate::findings::write_files(&dir, &meta_json, &store)?;
        let _ = crate::analysis::write(&dir, &data);
    }
    let _ = std::fs::write(dir.join("junit.xml"), crate::publish::junit(&data));
    if let Err(e) = crate::workbook::update(cfg) {
        eprintln!("note: could not update the results workbook: {e:#}");
    }
    if let Err(e) = crate::flowreport::write(cfg, &dir) {
        eprintln!("note: could not write the result files per test case: {e:#}");
    }
    Ok((dir, data))
}

/// The files of a folder, copied into another.
fn copy_files(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for f in std::fs::read_dir(from)?.flatten().filter(|f| f.path().is_file()) {
        std::fs::copy(f.path(), to.join(f.file_name()))?;
    }
    Ok(())
}

/// A finding of a device's run under its number in the combined run. `files` is where that device kept the files of its
/// call, when they were copied.
fn renumber(f: &mut crate::findings::Finding, was: &str, id: &str, files: Option<&Path>) {
    let (old, new) = (format!("api/{was}/"), format!("api/{id}/"));
    if let Some(from) = files {
        let absolute = format!("{}/", from.display());
        for p in &mut f.evidence {
            *p = p.replace(&absolute, &new);
        }
        if let Some(b) = &mut f.backend {
            for p in [&mut b.request_file, &mut b.response_file, &mut b.curl_file] {
                *p = p.replace(&old, &new);
            }
        }
        f.fix_prompt = f.fix_prompt.take().map(|p| p.replace(&old, &new));
    }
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
    use crate::session::StepRecord;

    #[test]
    fn a_flow_that_passes_when_run_again_is_flaky() {
        let dev = |id: &str| DeviceInfo {
            id: id.into(),
            platform: Platform::Ios,
            name: id.into(),
            os_version: "26".into(),
            kind: "simulator".into(),
        };
        let (a, b) = (dev("A"), dev("B"));
        let step = |i, status| StepRecord {
            index: i,
            flow: Some("Pay".into()),
            feature: None,
            action: format!("Tap \"B{i}\""),
            status,
            duration_ms: 1,
            screenshot: None,
            screen: None,
            error: (status == StepStatus::Failed).then(|| "not found".into()),
            findings: vec![],
            started_ms: 0,
            controls: vec![],
            touched: vec![],
        };
        let fr = |file: &str, attempt, passed, first, last| FlowRun {
            name: file.into(),
            file: file.into(),
            attempt,
            passed,
            first_step: first,
            last_step: last,
            ..Default::default()
        };
        let run = |steps, flow_runs| RunData { meta: RunMeta { flow_runs, ..Default::default() }, steps, findings: vec![] };
        // A: pay.yaml fails (steps 1-2), cart.yaml fails twice. B: pay.yaml passes on the retry, cart.yaml fails again.
        let ra = run(
            vec![step(1, StepStatus::Passed), step(2, StepStatus::Failed), step(3, StepStatus::Failed)],
            vec![fr("pay.yaml", 1, false, 1, 2), fr("cart.yaml", 1, false, 3, 3)],
        );
        let rb = run(
            vec![step(1, StepStatus::Passed), step(2, StepStatus::Failed)],
            vec![fr("pay.yaml", 2, true, 1, 1), fr("cart.yaml", 2, false, 2, 2)],
        );
        let runs = vec![(&a, Some((PathBuf::from("/a"), ra))), (&b, Some((PathBuf::from("/b"), rb)))];
        let (forgiven, flaky) = flaky_attempts(&runs);
        assert_eq!(forgiven, [(0, 1, 2)]);
        assert_eq!(flaky.len(), 1);
        assert_eq!((flaky[0].file.as_str(), flaky[0].failed_on.as_str(), flaky[0].passed_on.as_str()), ("pay.yaml", "A", "B"));
        assert!(flaky[0].error.contains("not found"), "{:?}", flaky[0]);
    }

    #[test]
    fn no_more_browsers_than_flows() {
        let dev =
            |id: &str, platform| DeviceInfo { id: id.into(), platform, name: id.into(), os_version: String::new(), kind: String::new() };
        let chrome = dev("chrome", Platform::Web);
        let copies: Vec<_> = (1..=5).map(|n| device::web::copy(&chrome, &n.to_string())).collect();
        for (flows, browsers) in [(0, 1), (1, 1), (2, 2), (5, 5), (40, 5)] {
            assert_eq!(enough(copies.clone(), flows).len(), browsers, "{flows} flows");
        }
        // Devices that run already, and browsers that were named, are all used.
        assert_eq!(enough(vec![dev("A", Platform::Ios), dev("B", Platform::Android)], 1).len(), 2);
        assert_eq!(enough(vec![chrome, dev("edge", Platform::Web)], 1).len(), 2);
    }

    #[test]
    fn device_lists() {
        assert!(super::is_multi(Some("iPhone SE, Pixel 9a")));
        assert!(super::is_multi(Some("all")));
        assert!(!super::is_multi(Some("emulator-5554")));
        assert!(!super::is_multi(None));
    }
}
