//! graphene — lightweight, AI-native tester for Android, iOS and web apps.

// Proxy plumbing is unused when the `proxy` feature is off.
#![cfg_attr(not(feature = "proxy"), allow(dead_code))]

// (First: the others use its macros. Tests keep the standard ones, whose output the test runner collects.)
#[cfg(not(test))]
#[macro_use]
mod output;

mod again;
mod agent;
mod analysis;
mod author;
mod checks;
mod claim;
mod compare;
mod compat;
mod config;
mod coverage;
mod design;
mod design_svg;
mod device;
mod evidence;
mod explore;
mod expr;
mod figma;
mod findings;
mod flow;
mod flowreport;
mod integrate;
mod js;
mod known;
mod map;
mod matrix;
mod mcp;
mod menu;
mod network;
mod publish;
mod queue;
mod record;
mod report;
mod rules;
mod runner;
mod scenario;
mod security;
mod session;
mod term;
mod ui;
mod util;
mod verify;
mod workbook;
mod xlsx;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;

use config::Config;
use device::Platform;
use session::{RunData, Session, StartOptions};

#[derive(Parser)]
#[command(
    name = "graphene",
    version,
    about = "Test Android, iOS and web apps: flows, plain-English scenarios or autonomous exploration — with screenshot evidence, client/backend triage, fix prompts and PDF reports."
)]
struct Cli {
    /// Path to graphene.yaml (default: search current directory and parents)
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
    /// android | ios | web
    #[arg(long, short = 'p')]
    platform: Option<Platform>,
    /// Device serial / UDID / name, or a browser: chrome, chrome-phone, edge, brave…
    #[arg(long, short = 'd')]
    device: Option<String>,
    /// App package / bundle id / address of a web app (overrides config)
    #[arg(long)]
    app: Option<String>,
    /// Show the browser's window while testing a web app
    #[arg(long)]
    headed: bool,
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
    /// When steps get a screenshot (default from graphene.yaml: on-issue)
    #[arg(long, value_enum)]
    screenshots: Option<config::ScreenshotMode>,
    /// After the run, publish to: github, jira, slack (comma-separated)
    #[arg(long, value_delimiter = ',')]
    publish: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create .graphene/graphene.yaml and examples, and wire graphene into AI harnesses (`--harness none`: no AI files)
    Init {
        /// claude, codex, opencode, cursor, gemini, agents, antigravity, all (default: all project-level), or none for no
        /// AI harness files
        #[arg(long, value_delimiter = ',')]
        harness: Vec<String>,
        /// Overwrite existing files
        #[arg(long)]
        force: bool,
        /// List every file written
        #[arg(short, long)]
        verbose: bool,
    },
    /// Check tools, devices, config, CA and AI credentials
    Doctor,
    /// List the saved tests, with their features: what `graphene run <name>` can run
    List,
    /// List devices, emulators, simulators and browsers
    Devices {
        /// Print the list as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run saved tests, without AI: `graphene run login` runs one, `graphene run "Cart"` a feature, `graphene run all` all (`graphene list` lists them)
    Run {
        /// A test's name (or a part of it), a feature, a tag, `all`, or files and folders: YAML flows (graphene's or
        /// Maestro's) and plain-English scenarios (.md/.txt). Nothing: choose from the saved tests in a terminal,
        /// else list them
        #[arg(value_name = "TEST")]
        paths: Vec<PathBuf>,
        /// Only the tests that did not pass when they last ran, and the tests those need
        #[arg(long)]
        failed: bool,
        /// Run everything once per device setting: normal, dark, large-text, larger-text, small-text, landscape
        #[arg(long, value_delimiter = ',')]
        variants: Vec<String>,
        /// Use the AI agent even when every step compiles
        #[arg(long)]
        ai: bool,
        /// Split the files between devices and run the parts in parallel (with `-d "a,b"`, or every booted device)
        #[arg(long)]
        split: bool,
        /// A value for `${NAME}` in the flows (repeatable)
        #[arg(long = "env", short = 'e', value_name = "NAME=VALUE")]
        env: Vec<String>,
        /// Only flows with one of these `tags`
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// Not the flows with one of these `tags`
        #[arg(long, value_delimiter = ',')]
        exclude_tags: Vec<String>,
        /// Take the pictures that `compare_screenshot` / `assertScreenshot` compare with anew, instead of comparing.
        #[arg(long)]
        update_screenshots: bool,
        /// Do not count the run as passed while what a test expects is confirmed by no requirement and no person
        /// (see `graphene rules`)
        #[arg(long)]
        require_confirmed: bool,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Write a test step by step, without AI: graphene lists what is on the screen, you say what to do and what must be
    /// shown, and it saves the test
    #[command(visible_alias = "record")]
    New {
        /// The test's name, such as "Add to the cart" (default: asked at the end)
        name: Option<String>,
        /// The feature it belongs to (default: asked at the end)
        #[arg(long, short = 'f')]
        feature: Option<String>,
        /// Start with the app's data cleared, as after a new install, and have the test do the same
        #[arg(long)]
        fresh: bool,
        /// android | ios | web
        #[arg(long, short = 'p')]
        platform: Option<Platform>,
        /// Device serial / UDID / name, or a browser: chrome, chrome-phone, edge, brave…
        #[arg(long, short = 'd')]
        device: Option<String>,
        /// App package / bundle id / address of a web app (overrides config)
        #[arg(long)]
        app: Option<String>,
        /// Do not show the browser's window (web apps)
        #[arg(long)]
        headless: bool,
    },
    /// Test a scenario described in plain English
    Test {
        /// e.g. "open the app, tap Sign in, enter \"qa@x.com\" into Email and verify \"Welcome\" is shown"
        scenario: String,
        /// Have the AI agent drive it, even when every step is plain
        #[arg(long)]
        ai: bool,
        /// Keep it as a saved test when it passes, to run again with `graphene run`
        #[arg(long)]
        save: bool,
        /// A value for `${NAME}` in the scenario (repeatable)
        #[arg(long = "env", short = 'e', value_name = "NAME=VALUE")]
        env: Vec<String>,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Explore the app without test cases; also updates the screen map (.graphene/map.md) flows can be written from
    #[command(visible_alias = "map")]
    Explore {
        /// Stop after this many taps and entries (default: explore.max_actions)
        #[arg(long)]
        max_actions: Option<usize>,
        /// Stop after this many minutes (default: explore.max_minutes)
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
        /// android | ios | web
        #[arg(long, short = 'p')]
        platform: Option<Platform>,
        /// Device serial / UDID / name, or a browser
        #[arg(long, short = 'd')]
        device: Option<String>,
        /// Address of a web app (default: app.web.url)
        #[arg(long)]
        app: Option<String>,
        /// Print the elements as JSON
        #[arg(long)]
        json: bool,
        /// Save a screenshot to this file too
        #[arg(long)]
        screenshot: Option<PathBuf>,
    },
    /// Build a PDF: the test report, or a document such as release notes (--doc)
    #[command(visible_alias = "pdf")]
    Report {
        /// Run folder (default: the newest run, for --feature the newest that tested it)
        run_dir: Option<PathBuf>,
        /// Report on this feature only
        #[arg(long, short = 'f')]
        feature: Option<String>,
        /// Where to write the PDF (default: the run folder)
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Markdown document to render (`# Title`, `## Section`…), e.g. release notes; `-` reads stdin
        #[arg(long)]
        doc: Option<PathBuf>,
        /// PDF title (overrides the document's `# Title` and report.pdf.title)
        #[arg(long)]
        title: Option<String>,
        /// Comma-separated sections: cover, summary, environment, custom (the document), flows (one part per
        /// test), test_steps, findings, backend_issues, fix_prompts, screenshots, sign_off
        #[arg(long, value_delimiter = ',')]
        sections: Option<Vec<String>>,
    },
    /// Show / install the local CA used to decrypt HTTPS API traffic
    Ca {
        /// Install it on a device (without: show where it is)
        #[arg(long)]
        install: bool,
        /// android | ios
        #[arg(long, short = 'p')]
        platform: Option<Platform>,
        /// Device serial / UDID / name
        #[arg(long, short = 'd')]
        device: Option<String>,
    },
    /// One-time setup for capturing iOS simulator API calls: trust graphene's CA in the booted simulators.
    /// Every run then routes simulator traffic through graphene and puts the Mac's proxy settings back after.
    SetupCapture {
        /// Simulator name or UDID (default: every booted simulator)
        #[arg(long, short = 'd')]
        device: Option<String>,
    },
    /// Run the API capture proxy standalone and print calls (physical devices, debugging)
    Proxy {
        /// Port to listen on (default: network.proxy_port)
        #[arg(long)]
        port: Option<u16>,
        /// Tunnel HTTPS without decrypting
        #[arg(long)]
        no_mitm: bool,
    },
    /// Publish a run's findings as GitHub or Jira issues, or its summary to Slack
    Publish {
        /// github, jira, slack
        #[arg(required = true, value_delimiter = ',')]
        targets: Vec<String>,
        /// Run folder (default: the newest run)
        #[arg(long)]
        run: Option<PathBuf>,
        /// Lowest severity published as an issue (default: integrations.min_severity, medium)
        #[arg(long)]
        min_severity: Option<String>,
        /// Show what would be sent, send nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// A run's results for reading in a terminal or by an AI: the analysis (issues by root cause, new vs known,
    /// flows to repair), or everything about one issue with its fix prompt. All runs are in graphene-results.xlsx
    #[command(alias = "findings")]
    Results {
        /// Finding id, e.g. GF-003 (default: the whole run)
        finding: Option<String>,
        /// Run folder (default: the newest run)
        #[arg(long)]
        run: Option<PathBuf>,
        /// Rebuild the results workbook from every run and print its path
        #[arg(long)]
        workbook: bool,
        /// One test case's result file instead: its number in the run, its Test Case ID or part of its name
        #[arg(long, conflicts_with = "finding")]
        flow: Option<String>,
    },
    /// After a fix: replay the flow that found an issue and mark it verified or still present
    Verify {
        /// Finding id, e.g. GF-003
        finding: String,
        /// Run folder the finding is in (default: the newest run)
        #[arg(long)]
        run: Option<PathBuf>,
        /// Device serial / UDID / name, or a browser
        #[arg(long, short = 'd')]
        device: Option<String>,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
    /// What changed between two runs of the same test: new and fixed issues, broken steps, screens, API calls,
    /// timings (default: the newest run and the run of the same test before it)
    Compare {
        /// Run folder (default: the newest run)
        run: Option<PathBuf>,
        /// Run folder to compare with (default: the previous run of the same test)
        #[arg(long)]
        against: Option<PathBuf>,
        /// Print the comparison as JSON
        #[arg(long)]
        json: bool,
    },
    /// What of a feature is tested and what is not, without AI and without a device: its flows with their last result,
    /// controls that were on screen and no test used, and buttons in the app's code no test ever reached
    Coverage {
        /// The feature, as its tests call it (default: every saved test)
        feature: Option<String>,
        /// Write the list of the feature's flows (.graphene/features/<feature>.yaml) for you to correct
        #[arg(long)]
        save: bool,
        /// Print it as JSON
        #[arg(long)]
        json: bool,
    },
    /// What is right, apart from what the app does: the rules of a feature, which tests check them and which nobody has
    /// confirmed. In a terminal it asks about each of those. Without AI and without a device
    Rules {
        /// The feature, as its tests call it (default: list all)
        feature: Option<String>,
        /// Write what the feature's tests expect now as rules (.graphene/features/<feature>.yaml) to correct or approve
        #[arg(long, requires = "feature")]
        save: bool,
        /// Approve these rules at once: R1,R2 or all (only a person in a terminal can)
        #[arg(long, value_delimiter = ',', requires = "feature", conflicts_with = "save")]
        approve: Vec<String>,
        /// Add a rule in your own words: --add "A cart holds at most 10 of one item"
        #[arg(long, value_name = "RULE", requires = "feature", conflicts_with_all = ["save", "approve"])]
        add: Option<String>,
        /// Where the added rule is written down, e.g. "Requirements, page 4"
        #[arg(long, requires = "add")]
        source: Option<String>,
        /// Print the rules as JSON
        #[arg(long)]
        json: bool,
    },
    /// Get designs from Figma, free: set up graphene's Figma plugin, then keep the frames it sends for `match_design`
    Figma {
        /// (For tests: the plugin itself sends to 7357.)
        #[arg(long, default_value_t = figma::PORT, hide = true)]
        port: u16,
        /// Stop after the first design
        #[arg(long, hide = true)]
        once: bool,
    },
    /// The colours graphene uses in the terminal: show the themes, or choose one
    Theme {
        /// The theme to use from now on (default: show them all)
        name: Option<String>,
    },
    /// Run the MCP server on stdio (used by AI harnesses)
    Mcp,
}

fn main() {
    util::keep_output();
    // ring keeps the binary small and needs no C toolchain (aws-lc-rs would).
    #[cfg(any(feature = "ai", feature = "proxy", feature = "js", feature = "design"))]
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    if let Some(wrong) = term::init() {
        eprintln!("note: {wrong}");
    }
    // `graphene` alone: where things stand. (A script gets the help, and its exit code.)
    if std::env::args_os().len() == 1 && term::out().on() {
        home();
        return;
    }
    let cli = read_args();
    // (Asked for by any command that has it: a script reading JSON gets its error as JSON too.)
    let json = std::env::args().skip(1).any(|a| a == "--json");
    match real_main(cli) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            if json {
                println!("{}", json!({"status": "error", "error": format!("{e:#}")}));
            }
            std::process::exit(2);
        }
    }
}

/// The arguments, with `--help` and mistakes in the theme's colours.
fn read_args() -> Cli {
    use clap::{ColorChoice, CommandFactory, FromArgMatches};
    let p = if term::out().on() { term::out() } else { term::err() };
    let choice = match std::env::var("GRAPHENE_COLOR").as_deref() {
        Ok("always") => ColorChoice::Always,
        Ok("never") => ColorChoice::Never,
        _ => ColorChoice::Auto,
    };
    let matches = Cli::command().styles(term::clap_styles(p)).color(choice).get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

fn start(cfg: &Config, o: &RunOpts, default_name: &str, mode: &str) -> Result<Session> {
    let mut cfg = cfg.clone();
    if let Some(m) = o.screenshots {
        cfg.evidence.screenshots = m;
    }
    let busy = term::busy("Getting the app and its device ready");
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
    drop(busy);
    s.quiet = false;
    if !o.json {
        let p = term::err();
        if p.on() {
            eprintln!("\n{}", p.header(&[&format!("{} {}", s.meta.device, s.meta.os_version), &s.meta.platform, &s.app]));
            eprintln!("  {}", p.muted(&format!("run folder: {}", near(&s.dir))));
        } else {
            eprintln!("graphene · {} · {} ({}) · {}", s.meta.platform, s.meta.device, s.meta.os_version, s.app);
            eprintln!("run folder: {}", s.dir.display());
        }
        for n in &s.meta.notes {
            eprintln!("note: {n}");
        }
    }
    Ok(s)
}

/// A path as short as it can be typed from here.
fn near(p: &std::path::Path) -> String {
    let here = std::env::current_dir().ok().and_then(|d| d.canonicalize().ok());
    let full = p.canonicalize().unwrap_or(p.to_path_buf());
    let short = here.and_then(|d| full.strip_prefix(d).ok().map(|s| s.display().to_string())).filter(|s| !s.is_empty());
    short.unwrap_or_else(|| p.display().to_string())
}

fn finish(cfg: &Config, mut s: Session, o: &RunOpts, flows: Vec<serde_json::Value>) -> Result<i32> {
    let busy = term::busy("Writing the results");
    let data = s.finish()?;
    let mut flows = flows;
    for f in &mut flows {
        if let Some(r) = data.meta.flow_runs.iter().find(|r| r.serious > 0 && f["name"] == r.name.as_str()) {
            f["passed"] = json!(false);
            f["serious_findings"] = json!(r.serious);
        }
    }
    let pdf = if o.pdf {
        Some(report::build(cfg, report::ReportInput { data: &data, run_dir: &s.dir, feature: o.feature.as_deref() }, None)?)
    } else {
        None
    };
    drop(busy);
    // A device's part of a combined run is not in the workbook (the combined run is).
    let book = if data.meta.part { None } else { workbook::path(cfg) };
    print_summary(&data, &s.dir, pdf.as_deref(), book.as_deref(), o.json, flows);
    if !o.publish.is_empty() {
        match publish::publish(cfg, &o.publish, &s.dir, None, false) {
            Ok(out) => eprintln!("\n{}", out.trim_end()),
            Err(e) => eprintln!("\npublish failed: {e:#}"),
        }
    }
    let code = match data.meta.status.as_str() {
        _ if util::stopping() => return Ok(130),
        "error" => 2,
        "failed" => 1,
        _ => 0,
    };
    Ok(rules::exit_code(&data, code))
}

/// The project with the app that `--app` or the flows name, and the platform that is on. Maestro flows say which app they
/// test: no graphene.yaml is needed to run them, on one device or on several.
fn app_of_flows(mut cfg: Config, opts: &RunOpts, files: &[PathBuf]) -> (Config, Option<Platform>) {
    if let Some(app) = &opts.app {
        let web = device::web::is_address(app);
        if web || cfg.app.is_empty() {
            cfg.app.set_both(Some(app.clone()));
        }
        return (cfg, opts.platform.or(web.then_some(Platform::Web)));
    }
    if cfg.app.web.is_some() {
        return (cfg, opts.platform);
    }
    let app = files.iter().find_map(|f| flow::parse_flow(&std::fs::read_to_string(f).ok()?, Some(f)).ok()?.app);
    let web = app.as_deref().is_some_and(device::web::is_address);
    // (`-p` for a phone says more than an address in one of the flows.)
    if web && opts.platform.is_some_and(|p| p != Platform::Web) {
        return (cfg, opts.platform);
    }
    if web || cfg.app.is_empty() {
        cfg.app.set_both(app);
    }
    (cfg, opts.platform.or(web.then_some(Platform::Web)))
}

/// Run flows from a split run's queue until it is empty. A flow that fails is put back once for another device.
fn run_queue(
    cfg: &Config,
    s: &mut Session,
    q: &mut queue::Queue,
    variants: &[(String, Vec<(device::Setting, String)>)],
    ai: bool,
    results: &mut Vec<serde_json::Value>,
) {
    let mut current: Option<String> = None;
    while let Some(item) = q.next() {
        if current.as_deref() != Some(item.variant.as_str()) {
            s.restore_device();
            s.variant = (!item.variant.is_empty()).then(|| item.variant.clone());
            let settings = variants.iter().find(|(v, _)| *v == item.variant).map(|(_, x)| x.clone()).unwrap_or_default();
            if let Err(e) = settings.iter().try_for_each(|(k, v)| s.change_setting(*k, v)) {
                eprintln!("✗ variant {}: {e:#}", item.variant);
                s.meta.errors.push(format!("variant {}: {e:#}", item.variant));
                q.done();
                continue;
            }
            current = Some(item.variant.clone());
        }
        match runner::run_file(s, &item.file, ai) {
            Ok(r) => {
                if let Some(fr) = s.meta.flow_runs.last_mut() {
                    fr.attempt = item.attempt;
                }
                if !r.passed && item.attempt == 1 && cfg.flows.retry && !util::stopping() {
                    eprintln!("  ↻ {} failed: it runs once more, on another device if one is free", r.name);
                    q.retry(&item);
                }
                results.push(serde_json::to_value(&r).unwrap_or_default());
            }
            Err(e) => {
                eprintln!("✗ {}: {e:#}", item.file.display());
                s.could_not_run(&item.file, &format!("{e:#}"));
                results.push(json!({"name": item.file.display().to_string(), "passed": false, "error": format!("{e:#}")}));
            }
        }
        q.done();
    }
    s.restore_device();
}

fn print_summary(
    data: &RunData,
    dir: &std::path::Path,
    pdf: Option<&std::path::Path>,
    book: Option<&std::path::Path>,
    as_json: bool,
    flows: Vec<serde_json::Value>,
) {
    if as_json {
        let findings: Vec<serde_json::Value> = data
            .findings
            .iter()
            .map(|f| json!({
                "id": f.id, "severity": f.severity, "category": f.category, "owner": f.owner, "title": f.title,
                "step": f.step, "points": f.points, "has_fix_prompt": f.fix_prompt.is_some(), "details": format!("graphene results {} --run {}", f.id, dir.display()),
                "backend_logs": f.backend.as_ref().map(|b| json!({"request": b.request_file, "response": b.response_file, "curl": b.curl_file})),
                "evidence": f.evidence,
            }))
            .collect();
        let out = json!({
            "status": data.meta.status,
            "errors": data.meta.errors,
            "not_run": data.meta.not_started,
            "why": data.why(),
            "run_dir": dir,
            "workbook": book,
            "analysis": analysis::run_text(dir).ok(),
            "stuck": data.meta.stuck,
            "coverage": coverage::load(dir),
            "not_confirmed": rules::details(data),
            "pdf": pdf,
            "steps": {"total": data.steps.len(), "failed": data.steps.iter().filter(|s| s.status == session::StepStatus::Failed).count()},
            "flows": flows,
            "findings": findings,
            "notes": flow_notes(data),
            "changes_since_last_run": compare::load(dir).map(|c| json!({
                "summary": c.headline(),
                "baseline": c.baseline_run,
                "new_findings": c.new_findings.iter().map(|f| &f.id).collect::<Vec<_>>(),
                "fixed": c.fixed_findings.iter().map(|f| &f.title).collect::<Vec<_>>(),
                "now_failing": c.now_failing.iter().map(|s| &s.action).collect::<Vec<_>>(),
            })),
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return;
    }
    eprintln!();
    let p = term::err();
    let icon = match data.meta.status.as_str() {
        "passed" => "✅",
        "passed_with_issues" => "🟡",
        "error" => "⚠️",
        _ => "❌",
    };
    let tests = test_names(data);
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let ran = if tests.is_empty() { String::new() } else { format!("{}, ", count(tests.len(), "test")) };
    let ran = match data.meta.not_started.len() {
        0 => ran,
        n => format!("{ran}{n} could not be run, "),
    };
    if p.on() {
        let status = if util::stopping() { "stopped" } else { data.meta.status.as_str() };
        let (role, _, words) = term::status(status);
        let took = term::seconds(std::time::Duration::from_millis(data.meta.duration_ms));
        let of = format!("{ran}{}, {}, {took}", count(data.steps.len(), "step"), count(data.findings.len(), "finding"));
        eprintln!("{}\n\n  {}  {}", p.rule(), p.badge(role, &words.to_uppercase()), of.replace(", ", &p.muted(" · ")));
        let table = tests_table(data, p);
        if !table.is_empty() {
            eprintln!("{table}");
        }
    } else {
        eprintln!(
            "{icon} {} — {ran}{}, {} ({:.1}s)",
            if util::stopping() { "STOPPED".into() } else { data.meta.status.to_uppercase() },
            count(data.steps.len(), "step"),
            count(data.findings.len(), "finding"),
            data.meta.duration_ms as f64 / 1000.0
        );
    }
    if let Some(w) = data.why() {
        term::gap();
        eprintln!("{w}");
    }
    print_not_started(data);
    if util::stopping() {
        term::gap();
        eprintln!("Not a result: {}.", data.meta.errors.join("; "));
    }
    let notes = flow_notes(data);
    if p.on() && !notes.is_empty() {
        eprintln!();
    }
    for n in notes {
        eprintln!("{n}");
    }
    let idle = data.not_run();
    if !idle.is_empty() {
        eprintln!("Not run, as what they need did not pass: {}", idle.join(", "));
    }
    if !data.meta.stuck.is_empty() {
        eprintln!("\n{} flow step(s) could not find their element; the run went on without them:", data.meta.stuck.len());
        for st in &data.meta.stuck {
            eprintln!("  ✗ {} step {} ({}): {}", st.file, st.step, st.flow, st.action);
        }
    }
    if let Some(n) = rules::summary(data) {
        eprintln!("\n{n}");
    }
    if let Some(g) = coverage::after_run(dir) {
        eprintln!("\n{}", ui::plain_step(&g));
    }
    // (The findings last, where the eye ends: by test, each in plain words.)
    let list = findings::by_test(&data.findings, &tests, p);
    if !list.is_empty() {
        eprintln!("\n{}", list.trim_end());
    }
    eprintln!();
    if p.on() && data.meta.flow_runs.iter().any(|r| !r.passed) {
        eprintln!("  {} {}", p.muted(&format!("{:<14}", "Failed, again")), p.accent("graphene run --failed"));
    }
    next_steps(&data.findings, book, dir, pdf);
}

/// The tests that could not be run, by name and why: "ERROR" alone says neither.
pub(crate) fn print_not_started(data: &RunData) {
    let tests = &data.meta.not_started;
    if !tests.is_empty() {
        eprintln!("\nCould not be run ({}):", tests.len());
        for t in tests {
            eprintln!("  ✗ {}: {}", t.name, t.error.replace('\n', "\n      "));
        }
    }
    // (What went wrong with no test to name: a device, a variant.)
    for e in data.meta.errors.iter().filter(|e| !tests.iter().any(|t| e.contains(&t.error)) && !util::stopping()) {
        eprintln!("  ✗ {e}");
    }
}

/// How each test of a run of several went. Of a long run those that passed are only counted.
fn tests_table(data: &RunData, p: term::Paint) -> String {
    const MOST: usize = 12;
    let runs = &data.meta.flow_runs;
    if runs.len() < 2 {
        return String::new();
    }
    let long = runs.len() > MOST;
    let name = |r: &session::FlowRun| {
        let again = if r.attempt > 1 { ", again" } else { "" };
        if r.variant.is_empty() { format!("{}{again}", r.name) } else { format!("{} [{}]{again}", r.name, r.variant) }
    };
    let mut out = String::new();
    for r in runs.iter().filter(|r| !long || !r.passed) {
        out += &format!("\n{}", p.step(if r.passed { '✓' } else { '✗' }, "", &name(r), std::time::Duration::from_millis(r.duration_ms)));
    }
    if long {
        let passed = runs.iter().filter(|r| r.passed).count();
        out += &format!("\n  {} {passed} tests passed", p.as_a(term::Role::Pass, "✓"));
    }
    out
}

/// The tests a run ran, by name, in order.
pub(crate) fn test_names(data: &RunData) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for r in &data.meta.flow_runs {
        if !names.contains(&r.name) {
            names.push(r.name.clone());
        }
    }
    names
}

/// Where to look next: one finding in full, the workbook, the run's folder.
pub(crate) fn next_steps(
    findings: &[findings::Finding],
    book: Option<&std::path::Path>,
    dir: &std::path::Path,
    pdf: Option<&std::path::Path>,
) {
    let worst = findings.iter().min_by_key(|f| (f.severity, f.id.clone()));
    let p = term::err();
    if p.on() {
        let row = |what: &str, value: &str| eprintln!("  {} {}", p.muted(&format!("{what:<14}")), p.accent(value));
        if let Some(f) = worst {
            row("Look closer", &format!("graphene results {}", f.id));
        }
        if let Some(b) = book {
            row("Every result", &near(b));
        }
        row("Run folder", &near(dir));
        if let Some(f) = pdf {
            row("PDF", &near(f));
        }
        return eprintln!();
    }
    if let Some(f) = worst {
        eprintln!("One finding in full, with its fix prompt:  graphene results {}", f.id);
    }
    if let Some(b) = book {
        eprintln!("Every result (Excel):  {}", b.display());
    }
    eprintln!("Run folder:            {}", dir.display());
    if dir.join(analysis::FILE).is_file() {
        eprintln!("Analysis:              {}", dir.join(analysis::FILE).display());
    }
    if let Some(p) = pdf {
        eprintln!("PDF:                   {}", p.display());
    }
}

/// Run notes about flows: a recording saved, steps healed.
fn flow_notes(data: &RunData) -> Vec<String> {
    data.meta
        .notes
        .iter()
        .filter(|n| {
            n.starts_with("Saved this session")
                || n.starts_with("This test is saved already")
                || n.starts_with("The password or PIN typed")
                || n.starts_with("Healed")
                || n.starts_with("Updated step")
                || n.contains("recorded-flow.yaml")
                || n.starts_with("Since the last run")
                || n.starts_with("Same as the last run")
        })
        .cloned()
        .collect()
}

/// When the words given to `graphene test` are no steps at all but the name of saved tests ("Gift cards" for a feature
/// of that name), what to run instead. Nothing is run by itself: the tests named may pay or send.
fn names_saved_tests(cfg: &Config, scenario: &str) -> Option<String> {
    // (A quote left over from typing is no part of the name.)
    let text = scenario.trim().trim_matches(['"', '\'', '“', '”', '’', '`']).trim_end_matches(['.', '!', '?']).trim();
    let dir = cfg.resolve(&cfg.flows.dir);
    // Words that would be one tap ("open settings", "go to orders") and are the whole name of saved tests: the tests are
    // meant. (With quotes inside it says what to tap.)
    if let [flow::Action::Tap(at)] = scenario::compile(text).actions().as_slice() {
        let tests = flow::saved(&dir);
        let files = flow::called(&tests, text);
        if !files.is_empty() && !text.contains(['"', '\'']) {
            let on = at.any.clone().unwrap_or_default();
            return Some(run_instead(&dir, text, &files, &format!("To tap it on the screen instead: graphene test \"tap '{on}'\"")));
        }
    }
    // (Paths and sentences are left to the scenario.)
    if text.is_empty() || text.len() > 80 || text.contains(['/', '\\', '.', ',', '"', '\'']) {
        return None;
    }
    if !scenario::compile(text).actions().is_empty() {
        return None;
    }
    let how = "`graphene test` takes steps in plain words, such as: open the app, tap \"Sign in\", verify \"Welcome\" is shown.";
    match flow::pick(&dir, &[PathBuf::from(text)]) {
        Ok(files) if !files.is_empty() => Some(run_instead(&dir, text, &files, how)),
        // Several tests have the words: the list to choose from.
        Err(e) if flow::says_all(&dir, text) && !agent::configured(&cfg.ai) => Some(format!("{e:#}\n\n{how}")),
        _ => None,
    }
}

/// That `text` names these saved tests, and how to run them.
fn run_instead(dir: &std::path::Path, text: &str, files: &[PathBuf], how: &str) -> String {
    if files.len() == 1 {
        return format!("\"{text}\" is the name of a saved test, not steps. Run it with:\n  graphene run {}\n\n{how}", shell_word(text));
    }
    // One of a feature's tests may have the feature's name.
    let own = files.iter().find(|f| flow::read_saved((*f).clone()).is(text)).and_then(|f| flow::word_for(dir, std::slice::from_ref(f)));
    let own = own.map(|w| format!("Only the one of that name:\n  graphene run {}\n", shell_word(&w))).unwrap_or_default();
    format!(
        "\"{text}\" names {} saved tests, not steps. Run them with:\n  graphene run {}\n{own}(`graphene list` lists them all.)\n\n{how}",
        files.len(),
        shell_word(text)
    )
}

/// A word as it is typed in a shell.
fn shell_word(w: &str) -> String {
    let simple = |c: char| c.is_alphanumeric() || "-_./:@%+=,".contains(c);
    if !w.is_empty() && w.chars().all(simple) { w.into() } else { format!("\"{}\"", w.replace(['"', '$', '`', '\\'], "")) }
}

/// Run what was chosen in the menu, as if it had been typed after the command. (In this program's place, so that Ctrl-C,
/// several devices and the exit code are those of any run.)
fn run_chosen(dir: &std::path::Path, chosen: menu::Choice) -> Result<i32> {
    let words: Vec<String> = match chosen {
        menu::Choice::Nothing => {
            println!("Nothing was run.");
            return Ok(2);
        }
        menu::Choice::Failed => vec!["--failed".into()],
        menu::Choice::Tests(files) => match flow::word_for(dir, &files) {
            Some(w) => vec![w],
            None => files.iter().map(|f| near(f)).collect(),
        },
    };
    let given: Vec<String> = std::env::args().skip(1).collect();
    let p = term::out();
    let typed = given.iter().chain(&words).map(|w| shell_word(w)).collect::<Vec<_>>().join(" ");
    println!("{} {}", p.accent("›"), p.strong(&format!("graphene {typed}")));
    let mut run = std::process::Command::new(std::env::current_exe()?);
    run.args(given).args(words);
    #[cfg(unix)]
    return Err(std::os::unix::process::CommandExt::exec(&mut run).into());
    #[cfg(not(unix))]
    Ok(run.status()?.code().unwrap_or(2))
}

/// The saved tests, and how to run them.
fn saved_list(tests: &str) -> String {
    let p = term::out();
    if p.on() {
        let how =
            [("Run one", "graphene run <name>"), ("Run a feature", "graphene run \"<feature>\""), ("Run them all", "graphene run all")];
        return format!("{}\n\n{tests}\n{}", p.strong("Saved tests"), commands(p, &how));
    }
    format!(
        "Saved tests:\n\n{tests}\nRun one:        graphene run <name>\nRun a feature:  graphene run \"<feature>\"\nRun them all:   graphene run all\n"
    )
}

/// What to type for what.
fn commands(p: term::Paint, rows: &[(&str, &str)]) -> String {
    rows.iter().map(|(what, how)| format!("  {} {}\n", p.muted(&format!("{what:<24}")), p.accent(how))).collect()
}

/// `graphene` alone in a terminal: the project, its tests and its last run, and what can be done.
fn home() {
    let p = term::out();
    let mut about = vec![format!("{} {}", p.as_a(term::Role::Brand, "graphene"), p.muted(env!("CARGO_PKG_VERSION")))];
    let mut first = vec![];
    match Config::load(None) {
        Err(e) => about.push(p.line(&format!("✗ {e:#}"))),
        Ok(cfg) => {
            let set_up = config::CONFIG_NAMES.iter().any(|n| cfg.root.join(n).is_file());
            let tests = flow::saved(&cfg.resolve(&cfg.flows.dir));
            if set_up {
                let mut features: Vec<&str> = tests.iter().map(|t| t.feature.as_str()).filter(|f| !f.is_empty()).collect();
                features.sort();
                features.dedup();
                let of = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
                let mut has = of(tests.len(), "saved test");
                if !features.is_empty() {
                    has += &format!(" in {}", of(features.len(), "feature"));
                }
                about.push(format!("{}{}", p.strong(&cfg.project_name()), p.muted(&format!(" · {has}"))));
            } else {
                about.push(p.muted("not set up in this folder yet"));
                first.push(("Set it up here", "graphene init"));
            }
            if let Some(d) = report::latest_run(&cfg, None).ok().and_then(|d| RunData::load(&d).ok()) {
                let (role, sign, words) = term::status(&d.meta.status);
                let when = d.meta.started_at.get(..16).unwrap_or(&d.meta.started_at).replace('T', " ");
                about.push(format!(
                    "{} {}{}",
                    p.muted("last run"),
                    p.as_a(role, &format!("{sign} {words}")),
                    p.muted(&format!(" · {} · {when}", d.meta.name))
                ));
            }
            if !tests.is_empty() {
                first.push(("Choose tests to run", "graphene run"));
                first.push(("List them", "graphene list"));
            }
        }
    }
    let mark = term::mark(p, 8);
    let above = (mark.len() - about.len().min(mark.len())) / 2;
    println!();
    for (i, m) in mark.iter().enumerate() {
        println!("  {m}   {}", i.checked_sub(above).and_then(|i| about.get(i)).map_or("", String::as_str));
    }
    print!("\n{}\n{}", p.strong("Test"), commands(p, &first));
    let test = [
        ("Describe a test", "graphene test \"open the app, tap 'Sign in'\""),
        ("Write one step by step", "graphene new"),
        ("Let graphene explore", "graphene explore"),
    ];
    let read = [("The last run", "graphene results"), ("A PDF of it", "graphene report"), ("What is not tested", "graphene coverage")];
    let set = [("Check the setup", "graphene doctor"), ("Colours", "graphene theme"), ("Every command", "graphene --help")];
    print!("{}\n{}\n{}\n{}\n{}\n", commands(p, &test), p.strong("Results"), commands(p, &read), p.strong("Setup"), commands(p, &set));
}

/// Show the themes as they look here, or keep one as the person's.
fn theme(name: Option<&str>) -> Result<i32> {
    use term::Role::*;
    let sample = |p: term::Paint| {
        format!(
            "    {}  {}  {}  {}  {}  {}",
            p.as_a(Pass, "✓ passed"),
            p.as_a(Warn, "! medium"),
            p.as_a(Fail, "✗ failed"),
            p.as_a(Info, "⚑ low"),
            p.accent("graphene run cart"),
            p.muted("0.4s")
        )
    };
    let p = term::out();
    if let Some(n) = name {
        let t = term::choose(n)?;
        println!("{} The theme is now {}: {}.", p.as_a(Pass, "✓"), p.strong(t.name), t.about);
        if p.on() {
            println!("\n{}", sample(p.of(t)));
        }
        if std::env::var_os("GRAPHENE_THEME").is_some_and(|v| !v.is_empty()) {
            println!("\n{}", p.line("note: GRAPHENE_THEME is set in this terminal, and goes before it."));
        }
        return Ok(0);
    }
    println!("{}\n", p.strong("Themes"));
    for t in &term::THEMES {
        let used = t.name == term::current();
        println!("  {} {}  {}", if used { p.as_a(Pass, "●") } else { " ".into() }, p.strong(&format!("{:<10}", t.name)), p.muted(t.about));
        if p.on() {
            println!("{}\n", sample(p.of(t)));
        }
    }
    println!("{}", p.line("Choose one: `graphene theme <name>`"));
    println!("Your own colours: {}", p.accent(&term::file().display().to_string()));
    Ok(0)
}

fn real_main(mut cli: Cli) -> Result<i32> {
    // (The look is the person's: it needs no project, and none that is in order.)
    if let Cmd::Theme { name } = &cli.cmd {
        return theme(name.as_deref());
    }
    if let Cmd::Run { opts, .. } | Cmd::Test { opts, .. } | Cmd::Smoke { opts } | Cmd::Explore { opts, .. } = &cli.cmd {
        if opts.headed {
            // SAFETY: no other thread has been started yet. (The environment, for the runs on several browsers.)
            unsafe { std::env::set_var("GRAPHENE_HEADED", "1") };
        }
    }
    if let Cmd::Run { .. } | Cmd::Test { .. } | Cmd::Smoke { .. } | Cmd::Explore { .. } | Cmd::Verify { .. } | Cmd::New { .. } = &cli.cmd {
        util::stop_on_signal();
    }
    let cfg = Config::load(cli.config.as_deref())?;
    // (One warning for a run on several devices, not one from each of them.)
    let one_of_several = [queue::ENV, "GRAPHENE_DEVICE_LABEL"].iter().any(|v| std::env::var_os(v).is_some());
    if !matches!(cli.cmd, Cmd::Doctor) && !one_of_several {
        for u in &cfg.unknown {
            eprintln!("⚠ {u}");
        }
    }
    // `run --split`: one graphene per device takes flows from a shared queue, longest first (see queue.rs).
    if let Cmd::Run { env, .. } | Cmd::Test { env, .. } = &cli.cmd {
        util::give_vars(env)?;
    }
    if let Cmd::Run { update_screenshots: true, .. } = &cli.cmd {
        // SAFETY: no other thread has been started yet. (The environment, for the runs `--split` starts.)
        unsafe { std::env::set_var(session::RENEW_SCREENSHOTS, "1") };
    }
    if let Cmd::Run { require_confirmed: true, .. } = &cli.cmd {
        rules::require();
    }
    // (Several names are run in the order they are given.)
    let mut one_name = true;
    if let Cmd::Run { failed: true, paths, tags, exclude_tags, variants, opts, .. } = &mut cli.cmd {
        one_name = paths.len() <= 1;
        let dir = cfg.resolve(&cfg.flows.dir);
        let among = if !paths.is_empty() {
            Some(flow::collect_files(&flow::pick(&dir, paths)?))
        } else {
            (!tags.is_empty() || !exclude_tags.is_empty()).then(|| flow::collect_files(&[dir]))
        };
        let again = again::failed(&cfg, among.map(|f| flow::with_tags(f, tags, exclude_tags)).as_deref())?;
        if again.files.is_empty() {
            if opts.json {
                println!("{}", json!({"status": "nothing_to_run", "flows": []}));
            } else {
                println!("{}", term::out().line("✓ Every test that was run passed when it last ran: nothing to run again."));
            }
            return Ok(0);
        }
        // (One device's part of a run: the whole run has said it.)
        if !opts.json && std::env::var_os("GRAPHENE_DEVICE_LABEL").is_none() {
            let (p, wide) = (term::err(), again.list.iter().map(|(t, _)| t.chars().count()).max().unwrap_or(0));
            eprintln!("Running again:");
            for (test, why) in &again.list {
                eprintln!("  {}  {}", p.accent(&format!("{test:<wide$}")), p.muted(why));
            }
        }
        if variants.is_empty() {
            *variants = again.variants;
        }
        // (Chosen already: what a test needs may have other tags.)
        (*paths, *tags, *exclude_tags) = (again.files, vec![], vec![]);
    } else if let Cmd::Run { paths, tags, exclude_tags, opts, .. } = &mut cli.cmd {
        one_name = paths.len() <= 1;
        let dir = cfg.resolve(&cfg.flows.dir);
        if paths.is_empty() && tags.is_empty() && exclude_tags.is_empty() {
            let tests = flow::list_saved(&dir, term::out());
            if tests.is_empty() {
                anyhow::bail!(
                    "there are no saved tests in {} yet. Write one step by step with `graphene new`, save one there as a YAML flow (an example: .graphene/examples/flows/login.yaml), or try `graphene test \"open the app and verify 'Welcome' is shown\"`. If there should be some, run graphene in the app's project folder",
                    dir.display()
                );
            }
            if !opts.json && menu::possible() {
                if let Some(chosen) = menu::choose(&cfg)? {
                    return run_chosen(&dir, chosen);
                }
            }
            println!("{}\nNothing was run: name what to run.", saved_list(&tests));
            // (Nothing was tested: not a success, for a script that forgot to say what to run. `graphene list` is 0.)
            return Ok(2);
        }
        *paths = if paths.is_empty() { vec![dir] } else { flow::pick(&dir, paths)? };
    }
    if let Cmd::Run { split: true, opts, paths, variants, tags, exclude_tags, .. } = &cli.cmd {
        if std::env::var_os(queue::ENV).is_none() {
            let files = flow::with_tags(flow::collect_files(paths), tags, exclude_tags);
            let (cfg, platform) = app_of_flows(cfg.clone(), opts, &files);
            let devices = matrix::for_split(&cfg, opts.device.as_deref(), platform)?;
            if devices.len() > 1 {
                if files.is_empty() {
                    anyhow::bail!("no flow/scenario files found in {:?}", paths);
                }
                let tests: Vec<flow::Saved> = files.iter().cloned().map(flow::read_saved).collect();
                if let Some(t) = tests.iter().find(|t| t.needs.iter().any(|n| tests.iter().any(|x| x.is(n)))) {
                    anyhow::bail!(
                        "\"{}\" needs another of these tests to run first (`needs:`), so they can't be split between devices: run them \
                         without --split",
                        t.stem
                    );
                }
                let variants: Vec<String> = variants.iter().map(|v| v.trim().to_string()).collect();
                let items = queue::plan(&cfg.output_root(), &files, &variants);
                let devices = matrix::enough(devices, items.len());
                return matrix::run(&cfg, devices, opts.json, opts.pdf, Some(items));
            }
        }
    }
    match cli.cmd {
        Cmd::Init { harness, force, verbose } => {
            for h in &harness {
                if h != "all" && h != "none" && !integrate::HARNESSES.contains(&h.as_str()) {
                    anyhow::bail!("unknown harness `{h}` (choose from {}, all or none)", integrate::HARNESSES.join(", "));
                }
            }
            let root = std::env::current_dir()?;
            let log = integrate::init(&root, &harness, force)?;
            println!("graphene is set up in {}", root.display());
            for l in &log {
                // The file list only on request: the summary below says where things are.
                let t = l.trim_start();
                if verbose || t.starts_with("detected") || t.starts_with("note") || t.starts_with("left") {
                    println!("{l}");
                }
            }
            if let Some(h) = log.iter().find(|l| l.trim_start().starts_with("hidden")) {
                println!("{h}");
            }
            let cfg_file = config::CONFIG_NAMES.iter().find(|n| root.join(n).is_file()).copied().unwrap_or(".graphene/graphene.yaml");
            let agents = !harness.iter().any(|h| h == "none");
            println!(
                "\ngraphene keeps its runs and recorded flows in the hidden .graphene/ folder, which git ignores.\n\
                 Config: {cfg_file} (`graphene init -v` lists every file written).\n\
                 \nNext: start an emulator or simulator (a web app needs none), check `graphene doctor`, then try:\n  graphene smoke\n  graphene new      (write a test step by step, without AI)\n  graphene test \"open the app and verify 'Sign in' is shown\"{}",
                if agents { "\nIn your AI harness, ask: \"test the login flow with graphene and give me the PDF\"." } else { "" }
            );
            Ok(0)
        }
        Cmd::Doctor => doctor(&cfg),
        Cmd::New { name, feature, fresh, platform, device, app, headless } => {
            use std::io::IsTerminal;
            let mut own = cfg.clone();
            // (The person writing the test looks at the app meanwhile.)
            if let Some(w) = own.app.web.as_mut() {
                w.headless = headless;
            }
            let start = StartOptions {
                name: "new test".into(),
                feature: None,
                platform,
                device: device.clone(),
                app: app.clone(),
                mode: "new".into(),
                install: false,
                no_network: true,
            };
            let terminal = std::io::stdin().is_terminal();
            let o = author::Options { name, feature, fresh, start };
            let mut typed = author::Typed::new();
            let Some(w) = author::write(&own, o, &mut typed, &mut std::io::stdout(), terminal)? else {
                println!("Nothing was saved.");
                return Ok(0);
            };
            let stem = w.file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            for (n, _) in &w.secrets {
                println!("\nFor later runs: {}", util::missing_var_help(n));
            }
            print!("{}", term::out().prompt("\nRun it now, to see that it passes? [Y]es, [n]o: "));
            std::io::Write::flush(&mut std::io::stdout())?;
            let mut l = String::new();
            let answered = std::io::BufRead::read_line(&mut typed, &mut l)? > 0;
            if !answered || matches!(l.trim().to_lowercase().as_str(), "n" | "no") {
                println!("\nRun it any time: graphene run {stem}");
                return Ok(0);
            }
            // A run like any other, with the passwords in its environment, not among its words.
            let mut run = std::process::Command::new(std::env::current_exe()?);
            if let Some(c) = &cli.config {
                run.arg("--config").arg(c);
            }
            run.arg("run").arg(&w.file).envs(w.secrets);
            let platform = platform.map(|p| p.to_string());
            for (flag, v) in [("-p", platform), ("-d", device), ("--app", app)] {
                if let Some(v) = v {
                    run.arg(flag).arg(v);
                }
            }
            let code = run.status()?.code().unwrap_or(2);
            println!("\nRun it any time: graphene run {stem}");
            Ok(code)
        }
        Cmd::List => {
            let dir = cfg.resolve(&cfg.flows.dir);
            let tests = flow::list_saved(&dir, term::out());
            if tests.is_empty() {
                println!("There are no saved tests in {} yet. Write one step by step: graphene new", dir.display());
            } else {
                print!("{}", saved_list(&tests));
            }
            Ok(0)
        }
        Cmd::Devices { json } => {
            let busy = term::busy("Looking for devices");
            let d = device::list_devices();
            drop(busy);
            if json {
                println!("{}", serde_json::to_string_pretty(&claim::with_holders(&d))?);
            } else if d.is_empty() {
                println!("No devices. Start an Android emulator, boot an iOS simulator, or install Chrome for web apps.");
            } else {
                for x in d {
                    let busy = claim::holder(&x.id).map(|h| format!("  · in use by \"{}\" (process {})", h.run, h.pid)).unwrap_or_default();
                    let p = term::out();
                    let (id, kind) = (p.accent(&format!("{:<40}", x.id)), p.muted(&format!("{:<8} {:<10}", x.platform, x.kind)));
                    println!("{id} {kind} {} {}{}", x.name, p.muted(&format!("({})", x.os_version)), p.as_a(term::Role::Warn, &busy));
                }
            }
            Ok(0)
        }
        Cmd::Run { ref opts, .. } | Cmd::Test { ref opts, .. } | Cmd::Smoke { ref opts } | Cmd::Explore { ref opts, .. }
            if matrix::is_multi(opts.device.as_deref()) =>
        {
            let files = match &cli.cmd {
                Cmd::Run { paths, tags, exclude_tags, .. } => flow::with_tags(flow::collect_files(paths), tags, exclude_tags),
                _ => vec![],
            };
            let (cfg, platform) = app_of_flows(cfg, opts, &files);
            let devices = matrix::resolve(&cfg, opts.device.as_deref().unwrap_or_default(), platform)?;
            matrix::run(&cfg, devices, opts.json, opts.pdf, None)
        }
        Cmd::Run { paths, ai, variants, opts, tags, exclude_tags, .. } => {
            let files = flow::with_tags(flow::collect_files(&paths), &tags, &exclude_tags);
            if files.is_empty() {
                anyhow::bail!("no flow/scenario files found in {:?}", paths);
            }
            let files = coverage::in_order(&cfg, files, one_name)?;
            let (cfg, platform) = app_of_flows(cfg, &opts, &files);
            let opts = RunOpts { platform, ..opts };
            // Named after the whole set, so every device's part of a split run has the same name.
            let default_name = flow::set_name(&cfg.resolve(&cfg.flows.dir), &files);
            // Check the variant names before starting.
            let variants: Vec<(String, Vec<(device::Setting, String)>)> = variants
                .iter()
                .map(|v| {
                    let v = v.trim().to_string();
                    let settings = if matches!(v.as_str(), "normal" | "as-is" | "current") { Ok(vec![]) } else { flow::preset(&v) };
                    settings.map(|s| (v, s))
                })
                .collect::<Result<_>>()?;
            // PIN pads are read with a recogniser that takes a while to load: start on it now.
            let keypad =
                |f: &PathBuf| std::fs::read_to_string(f).is_ok_and(|t| ["keypad", "pin:", "tap_keys"].iter().any(|k| t.contains(k)));
            if files.iter().any(keypad) {
                device::ocr::warm_up();
            }
            let mut s = start(&cfg, &opts, &default_name, "flows")?;
            let mut results = vec![];
            // One device of a split run: flows come from the shared queue instead.
            if let Some(mut q) = queue::Queue::from_env(&s.meta.device_id) {
                run_queue(&cfg, &mut s, &mut q, &variants, ai, &mut results);
                s.variant = None;
                return finish(&cfg, s, &opts, results);
            }
            let passes = if variants.is_empty() { vec![(String::new(), vec![])] } else { variants };
            for (variant, settings) in &passes {
                s.variant = (!variant.is_empty()).then(|| variant.clone());
                s.not_passed.clear();
                if let Err(e) = settings.iter().try_for_each(|(k, v)| s.change_setting(*k, v)) {
                    eprintln!("✗ variant {variant}: {e:#}");
                    s.meta.errors.push(format!("variant {variant}: {e:#}"));
                    continue;
                }
                for f in &files {
                    if util::stopping() {
                        break;
                    }
                    match runner::run_file(&mut s, f, ai) {
                        Ok(r) => results.push(serde_json::to_value(&r)?),
                        Err(e) => {
                            eprintln!("✗ {}: {e:#}", f.display());
                            s.could_not_run(f, &format!("{e:#}"));
                            results.push(json!({"name": f.display().to_string(), "passed": false, "error": format!("{e:#}")}));
                        }
                    }
                }
                s.restore_device();
            }
            s.variant = None;
            finish(&cfg, s, &opts, results)
        }
        Cmd::Test { scenario, ai, save, opts, .. } => {
            if !ai {
                if let Some(say) = names_saved_tests(&cfg, &scenario) {
                    anyhow::bail!("{say}");
                }
            }
            // Before a device is claimed: a scenario that cannot run says so at once, with or without one.
            runner::check_scenario(&scenario, &cfg.ai, ai)?;
            let name = opts.name.clone().unwrap_or_else(|| util::short(&scenario::masked(&scenario), 48));
            let mut s = start(&cfg, &opts, &name, "scenario")?;
            s.keep_flow = save;
            s.cfg.flows.record |= save;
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
        Cmd::Inspect { platform, device, app, json, screenshot } => {
            let mut cfg = cfg;
            let url = app.filter(|a| device::web::is_address(a));
            let platform = platform.or(url.is_some().then_some(Platform::Web));
            if url.is_some() {
                cfg.app.set_both(url);
            }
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
        Cmd::SetupCapture { device } => setup_capture(&cfg, device.as_deref()),
        Cmd::Proxy { port, no_mitm } => {
            #[cfg(feature = "proxy")]
            {
                let port = port.unwrap_or(cfg.network.proxy_port);
                let store = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let _h = network::proxy::start(port, !no_mitm, cfg.network.passthrough_hosts.clone(), store.clone())?;
                if !no_mitm {
                    eprintln!(
                        "CA: {} (trust it on the device: `graphene ca --install`)",
                        network::proxy::ca_dir().join("graphene-ca.pem").display()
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
                            network::redact::clean_url(e, &cfg.network),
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
        Cmd::Publish { targets, run, min_severity, dry_run } => {
            let run = match run {
                Some(r) => r,
                None => report::latest_run(&cfg, None)?,
            };
            print!("{}", publish::publish(&cfg, &targets, &run, min_severity.as_deref(), dry_run)?);
            Ok(0)
        }
        Cmd::Results { finding, run, workbook: rebuild, flow } => {
            if rebuild {
                match workbook::update(&cfg)? {
                    Some(p) => println!("{}", p.display()),
                    None => anyhow::bail!("no workbook: report.workbook is empty in graphene.yaml"),
                }
                return Ok(0);
            }
            let run = match run {
                Some(r) => r,
                None => report::latest_run(&cfg, None)?,
            };
            flowreport::ensure(&cfg, &run);
            let p = term::out();
            match (finding, flow) {
                (_, Some(which)) => println!("{}", p.markdown(&std::fs::read_to_string(flowreport::find(&run, &which)?.0)?)),
                (Some(id), None) => println!("{}", p.markdown(&analysis::finding_text(&run, &id)?)),
                (None, None) => println!("{}", p.markdown(&analysis::run_text(&run)?)),
            }
            Ok(0)
        }
        Cmd::Verify { finding, run, device, json } => {
            let run = match run {
                Some(r) => r,
                None => report::latest_run(&cfg, None)?,
            };
            let o = verify::verify(&cfg, &run, &finding, StartOptions { device, ..Default::default() })?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({"finding": finding, "status": o.status, "message": o.message, "run_dir": o.run_dir})
                    )?
                );
            } else {
                println!("{}", term::out().text(&o.message));
            }
            Ok(if o.status == "verified" { 0 } else { 1 })
        }
        Cmd::Compare { run, against, json } => {
            let run = match run {
                Some(r) => r,
                None => report::latest_run(&cfg, None)?,
            };
            let cur = RunData::load(&run)?;
            let (base_dir, base) = match against {
                Some(b) => {
                    let d = RunData::load(&b)?;
                    (b, d)
                }
                None => compare::previous_run(run.parent().unwrap_or(&cfg.output_root()), &cur).ok_or_else(|| {
                    anyhow::anyhow!("no earlier run of \"{}\" to compare with (use --against <run folder>)", cur.meta.name)
                })?,
            };
            let c = compare::compare(&base, &base_dir, &cur, &compare::load_api(&base_dir), &compare::load_api(&run));
            compare::write(&run, &c, cfg.report.markdown)?;
            let _ = workbook::update(&cfg);
            if json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("{}", term::out().markdown(&c.markdown()));
            }
            Ok(if c.now_failing.is_empty() { 0 } else { 1 })
        }
        Cmd::Coverage { feature, save, json } => {
            let c = coverage::of(&cfg, feature.as_deref())?;
            if save {
                println!(
                    "Written: {}\nCorrect it: one line per flow of the feature. Runs of it name the ones without a test.",
                    coverage::save_checklist(&cfg, &c)?.display()
                );
                return Ok(0);
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("{}", term::out().markdown(c.markdown().trim_end()));
                if let (Some(f), None) = (&c.feature, &c.checklist) {
                    println!("\nTo say what its flows are: graphene coverage \"{f}\" --save writes a list to correct.");
                }
            }
            Ok(if c.complete() { 0 } else { 1 })
        }
        Cmd::Rules { feature, save, approve, add, source, json } => {
            use std::io::IsTerminal;
            // (Approving is a person's word. An agent or a script has no terminal to give it in.)
            let person = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            if let (Some(f), Some(words)) = (&feature, &add) {
                let mut typed = std::io::stdin().lock();
                let input = person.then_some(&mut typed as &mut dyn std::io::BufRead);
                rules::add(&cfg, f, words, source.as_deref(), input, &mut std::io::stdout())?;
                return Ok(0);
            }
            if let (Some(f), true) = (&feature, save) {
                let (file, n) = rules::draft(&cfg, f)?;
                println!(
                    "{} in {}\nCorrect them there, or go through them one by one: graphene rules \"{f}\"",
                    if n == 1 { "1 rule written".into() } else { format!("{n} rules written") },
                    file.display()
                );
                return Ok(0);
            }
            if let (Some(f), false) = (&feature, approve.is_empty()) {
                if !person {
                    anyhow::bail!("rules are approved by a person: run this in a terminal yourself");
                }
                println!("Approved: {}", rules::approve_named(&cfg, f, &approve)?);
                return Ok(0);
            }
            let all = rules::overview(&cfg, feature.as_deref());
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
                return Ok(0);
            }
            print!("{}", all.text(term::out()));
            let Some(f) = &feature else {
                println!("\nOne feature, and its rules to approve: graphene rules \"<feature>\"");
                return Ok(0);
            };
            if !all.without_rule.is_empty() {
                println!("\nTo write what these tests expect as rules to correct or approve: graphene rules \"{f}\" --save");
            }
            if person && all.rules.iter().any(|r| !r.confirmed) {
                rules::review(&cfg, f, &mut std::io::stdin().lock(), &mut std::io::stdout())?;
            }
            Ok(0)
        }
        Cmd::Figma { port, once } => figma::serve(&cfg, port, once),
        Cmd::Theme { name } => theme(name.as_deref()),
        Cmd::Mcp => {
            mcp::serve(cfg)?;
            Ok(0)
        }
    }
}

fn setup_capture(cfg: &Config, device: Option<&str>) -> Result<i32> {
    #[cfg(not(feature = "proxy"))]
    {
        let _ = (cfg, device);
        anyhow::bail!("built without the `proxy` feature")
    }
    #[cfg(feature = "proxy")]
    {
        if let Some(n) = network::macproxy::recover() {
            println!("{n}");
        }
        let ca = network::proxy::Ca::load_or_create()?;
        let sims: Vec<device::DeviceInfo> = device::list_devices()
            .into_iter()
            .filter(|d| d.platform == Platform::Ios && d.kind == "simulator")
            .filter(|d| device.is_none_or(|w| d.id == w || d.name.eq_ignore_ascii_case(w)))
            .collect();
        if sims.is_empty() {
            anyhow::bail!(
                "no booted iOS simulator{}: boot one (`xcrun simctl boot <name>`) and run this again",
                device.map(|d| format!(" matches `{d}`")).unwrap_or_default()
            );
        }
        for s in &sims {
            let mut d = device::connect(cfg, Some(Platform::Ios), Some(&s.id))?;
            println!("✓ {}", d.install_ca(&ca.pem_path.to_string_lossy())?);
        }
        let svc = network::macproxy::active_service(&cfg.network.macos_network_service);
        let now = network::macproxy::read(&svc)?;
        println!("✓ the Mac's network service is {svc} (proxy now: {})", if now.web.enabled || now.secure.enabled { "set" } else { "off" });
        if cfg.network.capture == config::CaptureMode::Off {
            println!("! network.capture is off in graphene.yaml: set it to auto to capture API calls");
        }
        println!(
            "\nDone. Runs on {} now capture API calls with full request and response bodies.\n\
             During a run the Mac's proxy points at graphene; only simulator traffic is decrypted, and the previous\n\
             settings are put back when the run ends (also after a crash or Ctrl-C). Relaunch apps that were already open.",
            sims.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
        );
        Ok(0)
    }
}

fn doctor(cfg: &Config) -> Result<i32> {
    let ok = |b: bool| if b { "✓" } else { "✗" };
    // What only phone apps need is no fault in a project that tests a web app alone.
    let web_only = cfg.app.web.is_some() && cfg.app.android.is_none() && cfg.app.ios.is_none();
    let phone = |b: bool| if !b && web_only { "-" } else { ok(b) };
    // (Each line by its sign; what to do about one that is missing stands back.)
    let p = term::out();
    macro_rules! row {
        ($($a:tt)*) => {{
            let l = format!($($a)*);
            let (what, hint) = l.split_at(l.find(" — ").filter(|_| p.on()).unwrap_or(l.len()));
            // (What is optional is no fault.)
            let what = if p.on() && hint.starts_with(" — optional") { what.replacen('✗', "-", 1) } else { what.to_string() };
            println!("{}{}", p.line(&what), p.muted(&if p.on() { hint.replace('`', "") } else { hint.into() }));
        }};
    }
    if p.on() {
        println!("{}\n", p.header(&[env!("CARGO_PKG_VERSION")]));
    } else {
        println!("graphene {}", env!("CARGO_PKG_VERSION"));
    }
    let busy = term::busy("Looking for tools and devices");
    if web_only {
        row!("  (this project tests a web app: what is marked - is for phone apps only)");
    }
    let adb = device::android::available();
    row!("{} adb (Android){}", phone(adb), if adb { "" } else { " — install Android platform-tools" });
    let xcrun = util::which("xcrun").is_some();
    row!("{} xcrun simctl (iOS simulators){}", phone(xcrun), if xcrun { "" } else { " — macOS + Xcode only" });
    let (idb, companion) = (util::which("idb").is_some(), device::ios::idb_companion().is_some());
    let missing = match (idb, companion) {
        (true, true) => String::new(),
        (true, false) => " — idb_companion missing: brew tap facebook/fb && brew install idb-companion".into(),
        (false, true) => " — idb client missing: pipx install fb-idb".into(),
        (false, false) => format!(" — {}", device::ios::IDB_INSTALL),
    };
    row!("{} idb + idb_companion (iOS UI automation){missing}", phone(idb && companion));
    let (browsers, devices): (Vec<_>, Vec<_>) = device::list_devices().into_iter().partition(|d| d.platform == Platform::Web);
    drop(busy);
    let names: Vec<&str> = browsers.iter().filter(|b| !b.id.ends_with("-phone")).map(|b| b.name.as_str()).collect();
    row!(
        "{} browsers (web apps): {}",
        ok(!names.is_empty()),
        if names.is_empty() { "none — install Chrome, Edge, Brave or Chromium".into() } else { names.join(", ") }
    );
    row!(
        "{} phones, emulators and simulators: {}",
        phone(!devices.is_empty()),
        if devices.is_empty() {
            "none running".to_string()
        } else {
            devices.iter().map(|d| format!("{} [{}]", d.name, d.platform)).collect::<Vec<_>>().join(", ")
        }
    );
    let found = config::CONFIG_NAMES.iter().map(|n| cfg.root.join(n)).find(|p| p.is_file());
    let config = found.as_ref().map_or("not found (run `graphene init`)".into(), |p| p.display().to_string());
    row!("{} config: {config}", ok(found.is_some()));
    for u in &cfg.unknown {
        row!("✗ {u}");
    }
    let app = |p| match cfg.app_id(p) {
        Some(id) if id == integrate::EXAMPLE_APP => format!("✗ {id} is the example: put your app's id in the config"),
        id => id.unwrap_or_else(|| "-".into()),
    };
    row!("  android app: {}", app(Platform::Android));
    row!("  ios app:     {}", app(Platform::Ios));
    row!("  web app:     {}", app(Platform::Web));
    #[cfg(feature = "proxy")]
    {
        let ca = network::proxy::ca_dir().join("graphene-ca.pem");
        row!(
            "{} HTTPS CA: {}",
            phone(ca.is_file()),
            if ca.is_file() { ca.display().to_string() } else { "not created yet (`graphene ca`)".into() }
        );
    }
    row!("  API capture: {:?}", cfg.network.capture);
    if let Some(n) = network::macproxy::recover() {
        row!("  {n}");
    }
    for d in devices.iter().filter(|d| d.platform == Platform::Ios && d.kind == "simulator") {
        let ready = network::macproxy::ca_marker(&d.id).is_file();
        row!("{} iOS API capture on {}{}", ok(ready), d.name, if ready { "" } else { " — run `graphene setup-capture` once" });
    }
    let ai = agent::configured(&cfg.ai);
    row!(
        "{} built-in AI agent ({} / {}){}",
        ok(ai),
        cfg.ai.provider,
        cfg.ai.model,
        if ai {
            ""
        } else {
            " — optional: set ANTHROPIC_API_KEY (or `ant auth login` with ai.ant_login: true); not needed when driven from an AI harness"
        }
    );
    let out = cfg.output_root();
    let writable = std::fs::create_dir_all(&out).is_ok();
    row!("{} output: {}", ok(writable), out.display());
    if !cfg.legacy_dirs.is_empty() {
        row!(
            "  older folders in use instead of .graphene/: {} (kept while they are there; move what you need out of them to switch)",
            cfg.legacy_dirs.iter().map(|d| format!("{d}/")).collect::<Vec<_>>().join(", ")
        );
    }
    Ok(if devices.is_empty() && browsers.is_empty() { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_that_only_name_saved_tests_lead_to_graphene_run() {
        let root = std::env::temp_dir().join(format!("graphene-names-{}", std::process::id()));
        let flows = root.join(".graphene/flows");
        std::fs::create_dir_all(&flows).unwrap();
        for (stem, name) in [("cart-add", "Cart: add an item"), ("cart-remove", "Cart: remove an item")] {
            let flow = format!("name: \"{name}\"\nfeature: Cart\nsteps:\n  - tap: \"Cart\"\n");
            std::fs::write(flows.join(format!("{stem}.yaml")), flow).unwrap();
        }
        std::fs::write(root.join(".graphene/graphene.yaml"), "project: Demo\n").unwrap();
        let cfg = Config::load(Some(&root.join(".graphene/graphene.yaml"))).unwrap();

        let say = names_saved_tests(&cfg, "Cart").unwrap();
        assert!(say.contains("names 2 saved tests") && say.contains("graphene run Cart"), "{say}");
        let say = names_saved_tests(&cfg, "cart-add").unwrap();
        assert!(say.contains("is the name of a saved test") && say.contains("graphene run cart-add"), "{say}");
        // A quote left over from typing, and words that would also be a tap ("open…"), when they are the whole name.
        assert!(names_saved_tests(&cfg, " cart-add' ").unwrap().contains("graphene run cart-add"));
        let flow = "name: \"Balance\"\nfeature: Check balance\nsteps:\n  - tap: \"Cart\"\n";
        std::fs::write(flows.join("check-balance.yaml"), flow).unwrap();
        let say = names_saved_tests(&cfg, "check balance'").unwrap();
        assert!(say.contains("Run it with:\n  graphene run \"check balance\""), "{say}");
        let orders = "name: \"History\"\nfeature: Open orders\nsteps:\n  - tap: \"Cart\"\n";
        std::fs::write(flows.join("open-orders.yaml"), orders).unwrap();
        let say = names_saved_tests(&cfg, "open orders'").unwrap();
        assert!(say.contains("Run it with:\n  graphene run \"open orders\"") && say.contains("\"tap 'orders'\""), "{say}");
        std::fs::write(flows.join("refused.yaml"), flow.replace("\"Balance\"", "Refused")).unwrap();
        let say = names_saved_tests(&cfg, "check balance").unwrap();
        assert!(say.contains("names 2 saved tests") && say.contains("of that name:\n  graphene run check-balance.yaml"), "{say}");
        assert!(names_saved_tests(&cfg, "check 'balance'").is_none() && names_saved_tests(&cfg, "check balance is shown").is_none());
        assert!(names_saved_tests(&cfg, "check the balance").is_none(), "nearly a name is a step");
        // Steps, sentences and words that name nothing are a scenario, as before.
        assert!(names_saved_tests(&cfg, "tap Cart").is_none());
        assert!(names_saved_tests(&cfg, "open the app, verify 'Cart' is shown").is_none());
        assert!(names_saved_tests(&cfg, "wishlist").is_none());
        // One word in common ("the", "an") names no test.
        assert!(names_saved_tests(&cfg, "make sure an onboarding feels friendly").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
