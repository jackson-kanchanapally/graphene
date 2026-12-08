//! graphine — lightweight, AI-native mobile app tester for Android & iOS.

// Proxy plumbing is unused when the `proxy` feature is off.
#![cfg_attr(not(feature = "proxy"), allow(dead_code))]

mod agent;
mod checks;
mod config;
mod device;
mod evidence;
mod explore;
mod findings;
mod flow;
mod integrate;
mod mcp;
mod network;
mod record;
mod report;
mod runner;
mod scenario;
mod session;
mod ui;
mod util;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;

use config::Config;
use device::Platform;
use session::{RunData, Session, StartOptions};

#[derive(Parser)]
#[command(
    name = "graphine",
    version,
    about = "Test Android & iOS apps: flows, plain-English scenarios or autonomous exploration — with screenshot evidence, client/backend triage, fix prompts and PDF reports."
)]
struct Cli {
    /// Path to graphine.yaml (default: search current directory and parents)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone, Default)]
struct RunOpts {
    /// Run name (used for the run folder)
    #[arg(long)]
    name: Option<String>,
    /// Feature under test (findings + PDF are scoped to it)
    #[arg(long, short = 'f')]
    feature: Option<String>,
    /// android | ios
    #[arg(long, short = 'p')]
    platform: Option<Platform>,
    /// Device serial / UDID / name
    #[arg(long, short = 'd')]
    device: Option<String>,
    /// App package / bundle id (overrides config)
    #[arg(long)]
    app: Option<String>,
    /// Install the APK/.app from config before testing
    #[arg(long)]
    install: bool,
    /// Build the PDF report at the end
    #[arg(long)]
    pdf: bool,
    /// Print a machine-readable JSON summary on stdout (for AI agents/CI)
    #[arg(long)]
    json: bool,
    /// Disable API capture
    #[arg(long)]
    no_network: bool,
    /// When steps get a screenshot (default from graphine.yaml: on-issue)
    #[arg(long, value_enum)]
    screenshots: Option<config::ScreenshotMode>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create graphine.yaml, examples, and wire graphine into AI harnesses
    Init {
        /// claude, codex, opencode, cursor, gemini, agents, antigravity, all (default: all project-level)
        #[arg(long, value_delimiter = ',')]
        harness: Vec<String>,
        /// Overwrite existing files
        #[arg(long)]
        force: bool,
    },
    /// Check tools, devices, config, CA and AI credentials
    Doctor,
    /// List devices, emulators and simulators
    Devices {
        #[arg(long)]
        json: bool,
    },
    /// Run YAML flows and/or plain-English scenario files (.md/.txt), or folders of them
    Run {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Use the AI agent even when every step compiles
        #[arg(long)]
        ai: bool,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Test a scenario described in plain English
    Test {
        /// e.g. "open the app, tap Sign in, enter \"qa@x.com\" into Email and verify \"Welcome\" is shown"
        scenario: String,
        #[arg(long)]
        ai: bool,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Explore the app without test cases
    Explore {
        #[arg(long)]
        max_actions: Option<usize>,
        #[arg(long)]
        minutes: Option<u64>,
        /// Comma-separated keywords to prioritise
        #[arg(long, value_delimiter = ',')]
        focus: Vec<String>,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Quick launch + health check
    Smoke {
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Print the current screen's elements (and optionally save a screenshot)
    Inspect {
        #[arg(long, short = 'p')]
        platform: Option<Platform>,
        #[arg(long, short = 'd')]
        device: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        screenshot: Option<PathBuf>,
    },
    /// Build a PDF: the test report, or a document such as release notes (--doc)
    #[command(visible_alias = "pdf")]
    Report {
        /// Run folder (default: the newest run, for --feature the newest that tested it)
        run_dir: Option<PathBuf>,
        #[arg(long, short = 'f')]
        feature: Option<String>,
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Markdown document to render (`# Title`, `## Section`…), e.g. release notes; `-` reads stdin
        #[arg(long)]
        doc: Option<PathBuf>,
        /// PDF title (overrides the document's `# Title` and report.pdf.title)
        #[arg(long)]
        title: Option<String>,
        /// Comma-separated sections: cover, summary, environment, custom (the document), test_steps,
        /// findings, backend_issues, fix_prompts, screenshots, sign_off
        #[arg(long, value_delimiter = ',')]
        sections: Option<Vec<String>>,
    },
    /// Show / install the local CA used to decrypt HTTPS API traffic
    Ca {
        #[arg(long)]
        install: bool,
        #[arg(long, short = 'p')]
        platform: Option<Platform>,
        #[arg(long, short = 'd')]
        device: Option<String>,
    },
    /// Run the API capture proxy standalone and print calls (physical devices, debugging)
    Proxy {
        #[arg(long)]
        port: Option<u16>,
        /// Tunnel HTTPS without decrypting
        #[arg(long)]
        no_mitm: bool,
    },
    /// Run the MCP server on stdio (used by AI harnesses)
    Mcp,
}

fn main() {
    // ring keeps the binary small and needs no C toolchain (aws-lc-rs would).
    #[cfg(any(feature = "ai", feature = "proxy"))]
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cli = Cli::parse();
    match real_main(cli) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(2);
        }
    }
}

fn start(cfg: &Config, o: &RunOpts, default_name: &str, mode: &str) -> Result<Session> {
    let mut cfg = cfg.clone();
    if let Some(m) = o.screenshots {
        cfg.evidence.screenshots = m;
    }
    let mut s = Session::start(
        cfg,
        StartOptions {
            name: o.name.clone().or_else(|| o.feature.clone()).unwrap_or_else(|| default_name.into()),
            feature: o.feature.clone(),
            platform: o.platform,
            device: o.device.clone(),
            app: o.app.clone(),
            mode: mode.into(),
            install: o.install,
            no_network: o.no_network,
        },
    )?;
    s.quiet = false;
    if !o.json {
        eprintln!("graphine · {} · {} ({}) · {}", s.meta.platform, s.meta.device, s.meta.os_version, s.app);
        eprintln!("run folder: {}", s.dir.display());
        for n in &s.meta.notes {
            eprintln!("note: {n}");
        }
    }
    Ok(s)
}

fn finish(cfg: &Config, mut s: Session, o: &RunOpts, flows: Vec<serde_json::Value>) -> Result<i32> {
    let data = s.finish()?;
    let pdf = if o.pdf {
        Some(report::build(cfg, report::ReportInput { data: &data, run_dir: &s.dir, feature: o.feature.as_deref() }, None)?)
    } else {
        None
    };
    print_summary(&data, &s.dir, pdf.as_deref(), o.json, flows);
    Ok(match data.meta.status.as_str() {
        "error" => 2,
        "failed" => 1,
        _ => 0,
    })
}

fn print_summary(data: &RunData, dir: &std::path::Path, pdf: Option<&std::path::Path>, as_json: bool, flows: Vec<serde_json::Value>) {
    if as_json {
        let findings: Vec<serde_json::Value> = data
            .findings
            .iter()
            .map(|f| json!({
                "id": f.id, "severity": f.severity, "category": f.category, "owner": f.owner, "title": f.title,
                "step": f.step, "fix_prompt_file": f.fix_prompt_file,
                "backend_logs": f.backend.as_ref().map(|b| json!({"request": b.request_file, "response": b.response_file, "curl": b.curl_file})),
                "evidence": f.evidence,
            }))
            .collect();
        let out = json!({
            "status": data.meta.status,
            "run_dir": dir,
            "findings_file": dir.join("findings.md"),
            "pdf": pdf,
            "steps": {"total": data.steps.len(), "failed": data.steps.iter().filter(|s| s.status == session::StepStatus::Failed).count()},
            "flows": flows,
            "findings": findings,
            "notes": flow_notes(data),
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return;
    }
    eprintln!();
    let icon = match data.meta.status.as_str() {
        "passed" => "✅",
        "passed_with_issues" => "🟡",
        "error" => "⚠️",
        _ => "❌",
    };
    eprintln!(
        "{icon} {} — {} steps, {} findings ({:.1}s)",
        data.meta.status.to_uppercase(),
        data.steps.len(),
        data.findings.len(),
        data.meta.duration_ms as f64 / 1000.0
    );
    let mut fs: Vec<&findings::Finding> = data.findings.iter().collect();
    fs.sort_by_key(|f| (f.severity, f.id.clone()));
    for f in fs {
        let extra = match (&f.backend, &f.fix_prompt_file) {
            (Some(b), _) if f.owner == findings::Owner::Backend => format!("  → logs: {}", b.request_file),
            (_, Some(p)) => format!("  → fix prompt: {p}"),
            _ => String::new(),
        };
        let owner = if f.owner == findings::Owner::Backend { "BACKEND".to_string() } else { f.owner.as_str().to_string() };
        eprintln!("  {} {:<8} {:<8} {}{}", f.id, f.severity.as_str(), owner, f.title, extra);
    }
    for n in flow_notes(data) {
        eprintln!("\n{n}");
    }
    eprintln!("\nfindings: {}", dir.join("findings.md").display());
    if let Some(p) = pdf {
        eprintln!("pdf:      {}", p.display());
    }
}

/// Run notes about flows: a recording saved, steps healed.
fn flow_notes(data: &RunData) -> Vec<String> {
    data.meta
        .notes
        .iter()
        .filter(|n| {
            n.starts_with("Saved this session")
                || n.starts_with("Healed")
                || n.starts_with("Updated step")
                || n.contains("recorded-flow.yaml")
        })
        .cloned()
        .collect()
}

fn real_main(cli: Cli) -> Result<i32> {
    let cfg = Config::load(cli.config.as_deref())?;
    match cli.cmd {
        Cmd::Init { harness, force } => {
            for h in &harness {
                if h != "all" && !integrate::HARNESSES.contains(&h.as_str()) {
                    anyhow::bail!("unknown harness `{h}` (choose from {} or all)", integrate::HARNESSES.join(", "));
                }
            }
            let root = std::env::current_dir()?;
            let log = integrate::init(&root, &harness, force)?;
            println!("graphine initialised in {}", root.display());
            for l in log {
                println!("{l}");
            }
            println!(
                "\nNext: start an emulator/simulator, check `graphine doctor`, then try:\n  graphine smoke\n  graphine test \"open the app and verify 'Sign in' is shown\"\n  graphine run graphine/flows --pdf\nIn your AI harness, ask: \"test the login flow with graphine and give me the PDF\"."
            );
            Ok(0)
        }
        Cmd::Doctor => doctor(&cfg),
        Cmd::Devices { json } => {
            let d = device::list_devices();
            if json {
                println!("{}", serde_json::to_string_pretty(&d)?);
            } else if d.is_empty() {
                println!("No devices. Start an Android emulator or boot an iOS simulator.");
            } else {
                for x in d {
                    println!("{:<40} {:<8} {:<10} {} ({})", x.id, x.platform, x.kind, x.name, x.os_version);
                }
            }
            Ok(0)
        }
        Cmd::Run { paths, ai, opts } => {
            let files = flow::collect_files(&paths);
            if files.is_empty() {
                anyhow::bail!("no flow/scenario files found in {:?}", paths);
            }
            let mut s = start(
                &cfg,
                &opts,
                files.first().and_then(|f| f.file_stem()).map(|x| x.to_string_lossy().to_string()).as_deref().unwrap_or("run"),
                "flows",
            )?;
            let mut results = vec![];
            for f in &files {
                match runner::run_file(&mut s, f, ai) {
                    Ok(r) => results.push(serde_json::to_value(&r)?),
                    Err(e) => {
                        eprintln!("✗ {}: {e:#}", f.display());
                        s.meta.errors.push(format!("{}: {e:#}", f.display()));
                        results.push(json!({"name": f.display().to_string(), "passed": false, "error": format!("{e:#}")}));
                    }
                }
            }
            finish(&cfg, s, &opts, results)
        }
        Cmd::Test { scenario, ai, opts } => {
            let name = opts.name.clone().unwrap_or_else(|| util::short(&scenario, 48));
            let mut s = start(&cfg, &opts, &name, "scenario")?;
            let r = runner::run_scenario(&mut s, &name, opts.feature.clone(), &scenario, ai);
            let flows = match r {
                Ok(r) => vec![serde_json::to_value(&r)?],
                Err(e) => {
                    eprintln!("✗ {e:#}");
                    s.meta.errors.push(format!("{e:#}"));
                    vec![json!({"name": name, "passed": false, "error": format!("{e:#}")})]
                }
            };
            finish(&cfg, s, &opts, flows)
        }
        Cmd::Explore { max_actions, minutes, focus, opts } => {
            let mut s = start(&cfg, &opts, "exploration", "explore")?;
            let mut focus = if focus.is_empty() { cfg.explore.focus.clone() } else { focus };
            if let Some(f) = &opts.feature {
                focus.push(f.clone());
            }
            let r = explore::explore(
                &mut s,
                explore::ExploreOptions {
                    max_actions: max_actions.unwrap_or(cfg.explore.max_actions),
                    max_depth: cfg.explore.max_depth,
                    max_minutes: minutes.unwrap_or(cfg.explore.max_minutes),
                    focus,
                },
            );
            finish(&cfg, s, &opts, vec![serde_json::to_value(&r)?])
        }
        Cmd::Smoke { opts } => {
            let mut s = start(&cfg, &opts, "smoke", "smoke")?;
            let r = runner::smoke(&mut s);
            finish(&cfg, s, &opts, vec![serde_json::to_value(&r)?])
        }
        Cmd::Inspect { platform, device, json, screenshot } => {
            let mut d = device::connect(&cfg, platform, device.as_deref())?;
            let els = d.hierarchy()?;
            let screen = d.screen_size()?;
            let list = ui::interesting(&els, screen);
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                println!("{} — {} ({}x{})\n{}", d.info().name, ui::screen_name(&els), screen.0, screen.1, ui::listing(&list));
            }
            if let Some(p) = screenshot {
                std::fs::write(&p, d.screenshot()?)?;
                eprintln!("screenshot: {}", p.display());
            }
            Ok(0)
        }
        Cmd::Report { run_dir, feature, out, doc, title, sections } => {
            let run_dir = match run_dir {
                Some(d) => d,
                None => report::latest_run(&cfg, feature.as_deref())?,
            };
            let data = RunData::load(&run_dir)?;
            let markdown = match &doc {
                Some(p) if p.as_os_str() == "-" => Some(std::io::read_to_string(std::io::stdin())?),
                Some(p) => Some(std::fs::read_to_string(p).map_err(|e| anyhow::anyhow!("reading {}: {e}", p.display()))?),
                None => None,
            };
            let cfg = report::with_doc(
                &cfg,
                &report::DocOptions {
                    markdown: markdown.as_deref(),
                    title: title.as_deref(),
                    sections: sections.map(|s| s.iter().map(|x| x.trim().to_string()).collect()),
                },
            );
            let p =
                report::build(&cfg, report::ReportInput { data: &data, run_dir: &run_dir, feature: feature.as_deref() }, out.as_deref())?;
            println!("{}", p.display());
            Ok(0)
        }
        Cmd::Ca { install, platform, device } => {
            #[cfg(feature = "proxy")]
            {
                let ca = network::proxy::Ca::load_or_create()?;
                println!("CA certificate: {}", ca.pem_path.display());
                if install {
                    let mut d = device::connect(&cfg, platform, device.as_deref())?;
                    println!("{}", d.install_ca(&ca.pem_path.to_string_lossy())?);
                }
                Ok(0)
            }
            #[cfg(not(feature = "proxy"))]
            {
                let _ = (install, platform, device);
                anyhow::bail!("built without the `proxy` feature")
            }
        }
        Cmd::Proxy { port, no_mitm } => {
            #[cfg(feature = "proxy")]
            {
                let port = port.unwrap_or(cfg.network.proxy_port);
                let store = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let _h = network::proxy::start(port, !no_mitm, cfg.network.passthrough_hosts.clone(), store.clone())?;
                if !no_mitm {
                    eprintln!(
                        "CA: {} (trust it on the device: `graphine ca --install`)",
                        network::proxy::ca_dir().join("graphine-ca.pem").display()
                    );
                }
                eprintln!("proxy listening on 127.0.0.1:{port} — Ctrl-C to stop");
                let mut seen = 0;
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let all = store.lock().unwrap().clone();
                    for e in &all[seen..] {
                        let verdict = network::classify(e, &cfg.network)
                            .map(|v| format!("  ⚑ {} [{}]", v.title, v.owner.as_str()))
                            .unwrap_or_default();
                        println!(
                            "{} {} → {} ({} ms){verdict}",
                            e.method,
                            e.url,
                            if e.status == 0 { e.error.clone().unwrap_or_default() } else { e.status.to_string() },
                            e.duration_ms
                        );
                    }
                    seen = all.len();
                }
            }
            #[cfg(not(feature = "proxy"))]
            {
                let _ = (port, no_mitm);
                anyhow::bail!("built without the `proxy` feature")
            }
        }
        Cmd::Mcp => {
            mcp::serve(cfg)?;
            Ok(0)
        }
    }
}

fn doctor(cfg: &Config) -> Result<i32> {
    let ok = |b: bool| if b { "✓" } else { "✗" };
    println!("graphine {}", env!("CARGO_PKG_VERSION"));
    let adb = device::android::available();
    println!("{} adb (Android){}", ok(adb), if adb { "" } else { " — install Android platform-tools" });
    let xcrun = util::which("xcrun").is_some();
    println!("{} xcrun simctl (iOS simulators){}", ok(xcrun), if xcrun { "" } else { " — macOS + Xcode only" });
    let (idb, companion) = (util::which("idb").is_some(), device::ios::idb_companion().is_some());
    let missing = match (idb, companion) {
        (true, true) => String::new(),
        (true, false) => " — idb_companion missing: brew tap facebook/fb && brew install idb-companion".into(),
        (false, true) => " — idb client missing: pipx install fb-idb".into(),
        (false, false) => format!(" — {}", device::ios::IDB_INSTALL),
    };
    println!("{} idb + idb_companion (iOS UI automation){missing}", ok(idb && companion));
    let devices = device::list_devices();
    println!(
        "{} devices: {}",
        ok(!devices.is_empty()),
        if devices.is_empty() {
            "none".to_string()
        } else {
            devices.iter().map(|d| format!("{} [{}]", d.name, d.platform)).collect::<Vec<_>>().join(", ")
        }
    );
    let found = config::CONFIG_NAMES.iter().any(|n| cfg.root.join(n).is_file());
    println!("{} config: {}", ok(found), if found { cfg.root.display().to_string() } else { "not found (run `graphine init`)".into() });
    println!("  android app: {}", cfg.app_id(Platform::Android).unwrap_or_else(|| "-".into()));
    println!("  ios app:     {}", cfg.app_id(Platform::Ios).unwrap_or_else(|| "-".into()));
    #[cfg(feature = "proxy")]
    {
        let ca = network::proxy::ca_dir().join("graphine-ca.pem");
        println!(
            "{} HTTPS CA: {}",
            ok(ca.is_file()),
            if ca.is_file() { ca.display().to_string() } else { "not created yet (`graphine ca`)".into() }
        );
    }
    println!("  API capture: {:?}", cfg.network.capture);
    let ai = agent::configured(&cfg.ai);
    println!(
        "{} built-in AI agent ({} / {}){}",
        ok(ai),
        cfg.ai.provider,
        cfg.ai.model,
        if ai { "" } else { " — optional: `ant auth login` or set ANTHROPIC_API_KEY; not needed when driven from an AI harness" }
    );
    let out = cfg.output_root();
    let writable = std::fs::create_dir_all(&out).is_ok();
    println!("{} output: {}", ok(writable), out.display());
    Ok(if devices.is_empty() { 1 } else { 0 })
}
