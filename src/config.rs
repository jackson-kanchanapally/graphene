//! `graphene.yaml` configuration. Every field has a sensible default so an
//! empty (or missing) config file still works.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::device::Platform;

pub const CONFIG_NAMES: &[&str] = &["graphene.yaml", "graphene.yml", ".graphene.yaml", ".graphene/graphene.yaml"];

/// The hidden folder in a project that holds everything graphene writes there (runs, recorded flows, the
/// config from `graphene init`). It ignores itself in git, so a project's tree and `git status` stay clean.
pub const WORKSPACE: &str = ".graphene";
const DEFAULT_OUTPUT: &str = ".graphene/runs";
const DEFAULT_FLOWS: &str = ".graphene/flows";
const DEFAULT_SETUP: &str = ".graphene/setup";
pub const DEFAULT_WORKBOOK: &str = "graphene-results.xlsx";
/// Where the workbook was before it moved into view.
pub const OLD_WORKBOOK: &str = ".graphene/results.xlsx";
const WORKSPACE_GITIGNORE: &str = "# Written by graphene: test runs, recorded flows and screen maps.\n\
# Everything here is ignored by git. To share recorded flows with your team: git add -f .graphene/flows\n\
*\n";
/// The same for the visible folders of projects set up before `.graphene/` (`test-findings/`, `graphene/`).
const LEGACY_GITIGNORE: &str = "# Written by graphene: everything in this folder is ignored by git.\n\
# Delete this file to commit the folder, or share one file with: git add -f <file>\n\
*\n";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    /// Project / product name shown in reports.
    pub project: Option<String>,
    /// Default platform when several kinds of devices are connected.
    pub platform: Option<Platform>,
    /// Default device serial / UDID.
    pub device: Option<String>,
    pub app: AppConfig,
    /// Where run folders (findings, screenshots, logs, PDFs) are written.
    pub output_dir: String,
    /// Source folders searched to point fix prompts at likely files.
    pub source_dirs: Vec<String>,
    pub timeouts: Timeouts,
    pub evidence: EvidenceConfig,
    pub network: NetworkConfig,
    pub checks: ChecksConfig,
    pub explore: ExploreConfig,
    pub report: ReportConfig,
    pub flows: FlowsConfig,
    /// Where results go besides the run folder: GitHub or Jira issues, Slack.
    pub integrations: IntegrationsConfig,
    /// Optional built-in AI agent for plain-English scenarios (not needed
    /// when an AI harness such as Claude Code drives graphene over MCP).
    pub ai: AiConfig,
    /// Where this config was loaded from (not serialized).
    #[serde(skip)]
    pub root: PathBuf,
    /// The folders of a project from before `.graphene/` that graphene still writes into (not serialized).
    #[serde(skip)]
    pub legacy_dirs: Vec<String>,
    /// Settings in the file that graphene does not have, each with what it may have meant (not serialized).
    #[serde(skip)]
    pub unknown: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            project: None,
            platform: None,
            device: None,
            app: AppConfig::default(),
            output_dir: DEFAULT_OUTPUT.into(),
            source_dirs: vec![],
            timeouts: Timeouts::default(),
            evidence: EvidenceConfig::default(),
            network: NetworkConfig::default(),
            checks: ChecksConfig::default(),
            explore: ExploreConfig::default(),
            report: ReportConfig::default(),
            flows: FlowsConfig::default(),
            integrations: IntegrationsConfig::default(),
            ai: AiConfig::default(),
            root: PathBuf::from("."),
            legacy_dirs: vec![],
            unknown: vec![],
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub name: Option<String>,
    pub version: Option<String>,
    pub android: Option<AndroidApp>,
    pub ios: Option<IosApp>,
    pub web: Option<WebApp>,
}

impl AppConfig {
    /// No app is configured for any platform.
    pub fn is_empty(&self) -> bool {
        self.android.is_none() && self.ios.is_none() && self.web.is_none()
    }

    /// The app that a command or a flow names, for a project without a configuration: the address of a web app, or one
    /// id for both phone platforms.
    pub fn set_both(&mut self, id: Option<String>) {
        if let Some(url) = id.as_ref().filter(|i| crate::device::web::is_address(i)) {
            let web = self.web.get_or_insert_with(Default::default);
            web.url = url.clone();
            return;
        }
        self.android = id.clone().map(|package| AndroidApp { package, ..Default::default() });
        self.ios = id.map(|bundle_id| IosApp { bundle_id, ..Default::default() });
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct AndroidApp {
    pub package: String,
    #[serde(default)]
    pub activity: Option<String>,
    #[serde(default)]
    pub apk: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct IosApp {
    pub bundle_id: String,
    #[serde(default)]
    pub app_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct WebApp {
    /// Where the app is: `http://localhost:3000`, `https://shop.example.com`, or an .html file in the project.
    pub url: String,
    /// The command that starts the app's own server (`npm run dev`). graphene runs it when nothing answers at a local
    /// `url`, and ends it after the tests.
    pub start: Option<String>,
    /// How long that may take.
    pub start_timeout_s: u64,
    /// Run without a window (`--headed` shows it).
    pub headless: bool,
    /// The size of the window on a computer, `WIDTHxHEIGHT` (default 1280x800).
    pub viewport: Option<String>,
    /// Accept certificates that are not trusted (default: only for local addresses).
    pub ignore_https_errors: Option<bool>,
    /// More arguments for the browser.
    pub args: Vec<String>,
}

impl Default for WebApp {
    fn default() -> Self {
        Self {
            url: String::new(),
            start: None,
            start_timeout_s: 120,
            headless: true,
            viewport: None,
            ignore_https_errors: None,
            args: vec![],
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Timeouts {
    /// Max time to wait for an element to appear.
    pub element_ms: u64,
    /// Max time to wait for the screen to stop changing after an action.
    pub settle_ms: u64,
    /// Poll interval while waiting.
    pub poll_ms: u64,
    pub launch_ms: u64,
    /// How long the screen must stay unchanged to count as settled (longer than a screen transition). 30% of
    /// it once the screen has reacted to the action and nothing is mid-transition.
    pub stable_ms: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self { element_ms: 8000, settle_ms: 2000, poll_ms: 50, launch_ms: 15000, stable_ms: 500 }
    }
}

/// When steps get a screenshot. A `screenshot` step always takes one.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotMode {
    /// Every step (slower; when the user wants a picture of each screen).
    EveryStep,
    /// Only steps that fail or where graphene finds an issue.
    #[serde(alias = "on_failure")]
    OnIssue,
    /// None, except `screenshot` steps and findings.
    Off,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct EvidenceConfig {
    pub screenshots: ScreenshotMode,
    /// Draw a box around the element that was acted on.
    pub annotate: bool,
    /// A screenshot of the screen each passing flow ends on: the evidence of a passed test case.
    pub pass_screenshot: bool,
    /// Film every flow (simulators, emulators and Android devices).
    pub video: bool,
}

impl Default for EvidenceConfig {
    fn default() -> Self {
        Self { screenshots: ScreenshotMode::OnIssue, annotate: true, pass_screenshot: true, video: false }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    /// Android: logcat (zero setup). iOS: proxy if `ios_system_proxy`, else off.
    Auto,
    /// Built-in MITM proxy (full request/response bodies).
    Proxy,
    /// Parse OkHttp `HttpLoggingInterceptor` output from logcat (Android only).
    Logcat,
    Off,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct NetworkConfig {
    pub capture: CaptureMode,
    pub proxy_port: u16,
    /// Decrypt HTTPS (requires the graphene CA to be trusted by the app).
    pub mitm: bool,
    /// Hosts that belong to *your* backend. Empty = every non-ignored host.
    pub backend_hosts: Vec<String>,
    /// Hosts never reported (analytics, crash reporters...). Substring match.
    pub ignore_hosts: Vec<String>,
    /// Hosts tunnelled without decryption (pinned certs, websockets, gRPC).
    pub passthrough_hosts: Vec<String>,
    /// Responses slower than this are reported as performance issues.
    pub slow_ms: u64,
    pub logcat_tags: Vec<String>,
    /// Header values masked in saved logs.
    pub redact_headers: Vec<String>,
    /// Body fields and address parameters whose values are personal: saved as placeholders (`<email-1>`).
    pub redact_fields: Vec<String>,
    /// iOS simulator: set the macOS system proxy for the duration of a run.
    pub ios_system_proxy: bool,
    /// macOS network service used for `ios_system_proxy`.
    pub macos_network_service: String,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            capture: CaptureMode::Auto,
            proxy_port: 8899,
            mitm: true,
            backend_hosts: vec![],
            ignore_hosts: [
                "google-analytics",
                "googletagmanager",
                "firebaselogging",
                "app-measurement",
                "crashlytics",
                "sentry.io",
                "doubleclick",
                "facebook.com/tr",
                "mixpanel",
                "segment.io",
                "amplitude",
                "appsflyer",
                "branch.io",
                "optimizely.com",
                "backtrace.io",
                "bugsnag.com",
                "rollbar.com",
                "newrelic.com",
                "nr-data.net",
                "datadoghq",
                "hotjar.",
                "clarity.ms",
                "fullstory.com",
                "logrocket",
                "posthog.com",
                "clients4.google",
                // Android itself and Google Play services, whose calls also go through the device's proxy.
                "update.googleapis",
                "android.clients.google",
                "android.googleapis",
                "gvt1.com",
                "connectivitycheck",
                "google.com/gen_204",
                "play.googleapis",
                "gstatic",
                "apple.com",
                "icloud.com",
                "mzstatic",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            passthrough_hosts: vec![],
            slow_ms: 3000,
            logcat_tags: vec!["okhttp.OkHttpClient".into(), "OkHttp".into()],
            redact_headers: vec!["authorization".into(), "cookie".into(), "set-cookie".into(), "x-api-key".into()],
            redact_fields: vec![],
            ios_system_proxy: false,
            macos_network_service: "Wi-Fi".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ChecksConfig {
    pub enabled: bool,
    pub accessibility: bool,
    /// Minimum touch target in dp (Android) / pt (iOS).
    pub min_touch_target: f32,
    /// Case-insensitive regexes for visible error messages.
    pub error_patterns: Vec<String>,
    /// Exact or contained strings that indicate unbound data.
    pub placeholder_patterns: Vec<String>,
    pub overlap: bool,
    pub offscreen: bool,
    pub blank_screen: bool,
    /// Secrets, tokens and card numbers in the app's logs or URLs, plain HTTP, unprotected PIN screens.
    pub security: bool,
    /// A screen that took longer than this to appear (`wait_for`, `assert_visible`) is reported. 0 = off.
    pub slow_screen_ms: u64,
    /// The app's memory growing by more than this during a run is reported. 0 = off.
    pub memory_growth_mb: f64,
}

impl Default for ChecksConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            accessibility: true,
            min_touch_target: 40.0,
            error_patterns: vec![
                r"something went wrong".into(),
                r"unexpected error".into(),
                r"an error (has )?occurred".into(),
                r"failed to (load|fetch|connect|get|retrieve|save|send|update|complete|process)".into(),
                r"(network|server|internal|unknown) error".into(),
                r"please try again( later)?".into(),
                // Not the plain word: "an exception to this rule".
                r"\w+exception\b|(unhandled|fatal|uncaught) exception|exception( occurred| thrown|:)".into(),
                r"unable to (load|fetch|connect|get|retrieve|save|send|update|complete|process)".into(),
                r"could(n['’]t| not) (load|fetch|connect|get|retrieve|save|send|update|complete|process)".into(),
            ],
            placeholder_patterns: vec![
                "null".into(),
                "undefined".into(),
                "NaN".into(),
                "[object Object]".into(),
                "{{".into(),
                "%s".into(),
                "%d".into(),
                "lorem ipsum".into(),
                "Optional(".into(),     // Swift
                "Instance of '".into(), // Dart
                "TODO".into(),
            ],
            overlap: true,
            offscreen: true,
            blank_screen: true,
            security: true,
            slow_screen_ms: 5000,
            memory_growth_mb: 150.0,
        }
    }
}

/// Publishing findings and summaries. Tokens and webhook URLs are read like flow variables (environment,
/// then the macOS Keychain), never from this file.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct IntegrationsConfig {
    /// Findings below this severity are not published as issues.
    pub min_severity: String,
    /// `owner/repo` for GitHub issues (default: the repo `gh` sees in the current folder).
    pub github_repo: Option<String>,
    pub github_labels: Vec<String>,
    /// e.g. https://yourteam.atlassian.net
    pub jira_url: Option<String>,
    pub jira_project: Option<String>,
    pub jira_issue_type: String,
    /// Account e-mail for the Jira API token (variable JIRA_TOKEN).
    pub jira_email: Option<String>,
    /// Variable holding the Slack incoming-webhook URL.
    pub slack_webhook_var: String,
}

impl Default for IntegrationsConfig {
    fn default() -> Self {
        Self {
            min_severity: "medium".into(),
            github_repo: None,
            github_labels: vec!["graphene".into()],
            jira_url: None,
            jira_project: None,
            jira_issue_type: "Bug".into(),
            jira_email: None,
            slack_webhook_var: "SLACK_WEBHOOK_URL".into(),
        }
    }
}

/// Recording sessions as flows, and healing flow steps whose element changed.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct FlowsConfig {
    /// Where recorded flows are saved (relative to graphene.yaml).
    pub dir: String,
    /// Save each AI-driven or plain-English session as a replayable flow when it finishes with every step passed.
    pub record: bool,
    /// When a replayed step's element is gone, find it by its other attributes or a close text match, and
    /// update the step in the flow file.
    pub heal: bool,
    /// Where setup flows named by `setup:` are looked up (also a `setup/` folder next to the flow).
    pub setup_dir: String,
    /// Split runs: run a flow that failed once more, on another device when one is free. A flow that passes then
    /// is reported as flaky instead of failed.
    pub retry: bool,
}

impl Default for FlowsConfig {
    fn default() -> Self {
        Self { dir: DEFAULT_FLOWS.into(), record: true, heal: true, setup_dir: DEFAULT_SETUP.into(), retry: true }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ExploreConfig {
    pub max_actions: usize,
    pub max_depth: usize,
    pub max_minutes: u64,
    /// Elements whose text matches any of these are never tapped.
    pub avoid: Vec<String>,
    /// Text typed into empty input fields.
    pub sample_text: String,
    /// Keywords to prioritise (e.g. the feature under test).
    pub focus: Vec<String>,
}

impl Default for ExploreConfig {
    fn default() -> Self {
        Self {
            max_actions: 60,
            max_depth: 6,
            max_minutes: 10,
            avoid: [
                "log out",
                "logout",
                "sign out",
                "delete",
                "remove account",
                "deactivate",
                "pay",
                "purchase",
                "buy now",
                "place order",
                "subscribe",
                "uninstall",
                "reset",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            sample_text: "graphene test".into(),
            focus: vec![],
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AiConfig {
    /// anthropic | openai (any OpenAI-compatible endpoint, e.g. a local model)
    pub provider: String,
    pub model: String,
    /// Override the API base URL (e.g. http://localhost:11434/v1 for Ollama).
    pub base_url: Option<String>,
    /// Environment variable holding the API key.
    pub api_key_env: Option<String>,
    /// Read the token of `ant auth login`. Off unless set: another program
    /// named `ant` (Apache Ant) would otherwise be run in the project folder.
    pub ant_login: bool,
    /// Effort level sent to Anthropic models (low|medium|high|xhigh|max).
    pub effort: Option<String>,
    pub max_steps: usize,
    /// Send a screenshot with every turn (better visual bug detection).
    pub screenshots: bool,
    pub max_tokens: u32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: "anthropic".into(),
            model: "claude-opus-5-5".into(),
            base_url: None,
            api_key_env: None,
            ant_login: false,
            effort: None,
            max_steps: 40,
            screenshots: true,
            max_tokens: 16000,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ReportConfig {
    pub pdf: PdfConfig,
    /// The workbook with every run's results (Test Cases, Defects, Runs, Run History, Changes), rebuilt after each
    /// run. In the project folder where people find it, and kept out of git. Empty: none.
    pub workbook: String,
    /// Also write the Markdown files of earlier versions into each run folder: findings.md, analysis.md,
    /// changes.md, devices.md and fix-prompts/.
    pub markdown: bool,
}

impl Default for ReportConfig {
    fn default() -> Self {
        Self { pdf: PdfConfig::default(), workbook: DEFAULT_WORKBOOK.into(), markdown: false }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CustomSection {
    pub title: String,
    pub body: String,
}

/// Layout of the generated PDF. Sections are rendered in the listed order.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PdfConfig {
    /// `{{feature}}` is what was tested: the feature or test, or the project
    /// for a run of several. Also {{project}}, {{date}}, {{platform}}, {{app}}.
    pub title: String,
    pub subtitle: Option<String>,
    pub company: Option<String>,
    pub author: Option<String>,
    /// PNG or JPEG logo shown on the cover.
    pub logo: Option<String>,
    /// A4 | Letter
    pub page_size: String,
    pub primary_color: String,
    /// cover, summary, environment, custom, flows (a part for each test with
    /// its steps, findings and screenshots), test_steps, findings,
    /// backend_issues, fix_prompts, screenshots, sign_off
    pub sections: Vec<String>,
    /// id, severity, category, owner, title, description, steps, screen,
    /// evidence, fix_prompt, backend
    pub finding_fields: Vec<String>,
    /// Inline a screenshot next to each test step.
    pub step_screenshots: bool,
    pub screenshots_per_row: usize,
    pub max_log_chars: usize,
    pub footer: String,
    pub custom_sections: Vec<CustomSection>,
    pub sign_off: Vec<String>,
    /// Output filename inside the run folder. Supports the title placeholders.
    pub filename: String,
}

impl Default for PdfConfig {
    fn default() -> Self {
        Self {
            title: "{{feature}} — Test Report".into(),
            subtitle: None,
            company: None,
            author: None,
            logo: None,
            page_size: "A4".into(),
            primary_color: crate::report::BLACK.into(),
            sections: ["cover", "summary", "environment", "custom", "flows", "backend_issues", "sign_off"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            finding_fields: ["severity", "category", "owner", "description", "steps", "evidence", "fix_prompt", "backend"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            step_screenshots: false,
            screenshots_per_row: 3,
            max_log_chars: 1200,
            footer: "{{project}} · Generated by graphene".into(),
            custom_sections: vec![],
            sign_off: vec!["Tested by".into(), "Reviewed by".into(), "Date".into()],
            filename: "report-{{feature}}.pdf".into(),
        }
    }
}

impl PdfConfig {
    /// The template of earlier versions named a made-up company, which took the place of graphene's logo in the reports
    /// of every project set up with it.
    fn drop_example_company(&mut self) {
        if self.company.as_deref().is_some_and(|c| c.trim() == "Acme Inc.") {
            self.company = None;
            if self.footer == "{{company}} · Confidential · Generated by graphene" {
                self.footer = PdfConfig::default().footer;
            }
        }
    }
}

/// The settings of a configuration file that graphene does not know, by their path (`network.redact_field`), with the one
/// each most resembles.
fn unknown_settings(text: &str) -> Vec<(String, Option<String>)> {
    // (Everything that can be set, so also what is left out when it is not.)
    let app =
        AppConfig { android: Some(Default::default()), ios: Some(Default::default()), web: Some(Default::default()), ..Default::default() };
    let known = serde_yaml::to_value(Config { app, ..Default::default() }).unwrap_or_default();
    let mut out = vec![];
    if let Ok(given) = serde_yaml::from_str::<serde_yaml::Value>(text) {
        compare_settings(&given, &known, "", &mut out);
    }
    out
}

fn compare_settings(given: &serde_yaml::Value, known: &serde_yaml::Value, at: &str, out: &mut Vec<(String, Option<String>)>) {
    let (Some(given), Some(known)) = (given.as_mapping(), known.as_mapping()) else { return };
    // (An empty one takes any names: headers, variables.)
    if known.is_empty() {
        return;
    }
    let path = |k: &str| if at.is_empty() { k.to_string() } else { format!("{at}.{k}") };
    for (k, v) in given {
        let Some(k) = k.as_str() else { continue };
        match known.get(k) {
            Some(deeper) => compare_settings(v, deeper, &path(k), out),
            None => {
                let names = known.keys().filter_map(|n| n.as_str());
                // (Letters in the wrong order, `ulr`, are the commonest slip.)
                let letters = |t: &str| {
                    let mut l: Vec<char> = t.chars().collect();
                    l.sort_unstable();
                    l
                };
                let like = |n: &str| if letters(n) == letters(k) { 0.99 } else { crate::record::edit_ratio(k, n) };
                let near = names.map(|n| (like(n), n)).max_by(|a, b| a.0.total_cmp(&b.0));
                out.push((path(k), near.filter(|(like, _)| *like >= 0.6).map(|(_, n)| path(n))));
            }
        }
    }
}

impl Config {
    /// Load an explicit path, or search the current directory and its parents.
    pub fn load(explicit: Option<&Path>) -> Result<Config> {
        let path = match explicit {
            Some(p) => Some(p.to_path_buf()),
            None => find_config(),
        };
        let Some(path) = path else {
            let mut cfg = Config::default();
            cfg.keep_legacy_layout();
            return Ok(cfg);
        };
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading config {}", path.display()))?;
        let mut cfg: Config = if text.trim().is_empty() {
            Config::default()
        } else {
            serde_yaml::from_str(&text).with_context(|| format!("parsing config {}", path.display()))?
        };
        let unknown = unknown_settings(&text);
        // (One that was to keep personal data out of the files, and does not, is no detail to mention by the way.)
        if let Some((k, Some(near))) = unknown.iter().find(|(_, near)| near.as_ref().is_some_and(|n| n.starts_with("network.redact"))) {
            bail!("`{k}` in {} is not a setting of graphene: did you mean `{near}`? Nothing would be redacted by it", path.display());
        }
        cfg.unknown = unknown
            .into_iter()
            .map(|(k, near)| match near {
                Some(n) => format!("`{k}` is not a setting of graphene and does nothing: did you mean `{n}`?"),
                None => format!("`{k}` is not a setting of graphene and does nothing"),
            })
            .collect();
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        // Resolved first, so that `--config ../graphene.yaml` from inside `.graphene/` is seen for what it is.
        let mut parent = parent.canonicalize().unwrap_or(parent);
        // `.graphene/graphene.yaml` belongs to the project folder around it.
        if parent.file_name().is_some_and(|n| n == WORKSPACE) {
            parent = parent.parent().map(Path::to_path_buf).unwrap_or(parent);
        }
        if let Some(pkg) = cfg.app.android.as_ref().map(|a| a.package.trim()).filter(|p| !p.is_empty()) {
            if !crate::device::android::is_package(pkg) {
                bail!(
                    "app.android.package in {} is `{pkg}`, which is not an Android package name (such as com.example.shop)",
                    path.display()
                );
            }
        }
        cfg.root = parent;
        cfg.report.pdf.drop_example_company();
        cfg.keep_legacy_layout();
        Ok(cfg)
    }

    /// Projects set up before the `.graphene/` folder keep their visible folders (`test-findings/`,
    /// `graphene/flows/`, `graphene/setup/`) while those exist and the config does not name others.
    fn keep_legacy_layout(&mut self) {
        let root = self.root.clone();
        let mut kept = vec![];
        // `folder` is what gets hidden from git: all of `graphene/`, which also holds the screen map.
        let mut legacy = |cur: &mut String, default: &str, old: &str, folder: &str| {
            if cur == default && root.join(old).is_dir() && !root.join(default).exists() {
                *cur = old.into();
                if !kept.iter().any(|k| k == folder) {
                    kept.push(folder.to_string());
                }
            }
        };
        legacy(&mut self.output_dir, DEFAULT_OUTPUT, "test-findings", "test-findings");
        legacy(&mut self.flows.dir, DEFAULT_FLOWS, "graphene/flows", "graphene");
        legacy(&mut self.flows.setup_dir, DEFAULT_SETUP, "graphene/setup", "graphene");
        self.legacy_dirs = kept;
    }

    /// Create the project's `.graphene/` folder with the `.gitignore` that hides it from git, when graphene is
    /// about to write into it. Call before writing runs or flows. The older visible folders a project still uses
    /// are hidden the same way, unless git already tracks files in them (the team commits that folder).
    pub fn ensure_workspace(&self) {
        let ws = self.root.join(WORKSPACE);
        let used = [&self.output_dir, &self.flows.dir, &self.flows.setup_dir, &self.report.workbook]
            .iter()
            .any(|d| !d.trim().is_empty() && self.resolve(d).starts_with(&ws));
        if used {
            ensure_workspace_dir(&ws);
        }
        for d in &self.legacy_dirs {
            hide_from_git(&self.resolve(d));
        }
    }

    pub fn resolve(&self, p: &str) -> PathBuf {
        let pb = PathBuf::from(p);
        if pb.is_absolute() { pb } else { self.root.join(pb) }
    }

    pub fn output_root(&self) -> PathBuf {
        self.resolve(&self.output_dir)
    }

    pub fn app_id(&self, platform: Platform) -> Option<String> {
        match platform {
            Platform::Android => self.app.android.as_ref().map(|a| a.package.clone()),
            Platform::Ios => self.app.ios.as_ref().map(|a| a.bundle_id.clone()),
            Platform::Web => {
                let url = self.app.web.as_ref().map(|a| a.url.trim()).filter(|u| !u.is_empty())?;
                Some(crate::device::web::address(url, &self.root))
            }
        }
    }

    pub fn project_name(&self) -> String {
        self.project.clone().or_else(|| self.app.name.clone()).unwrap_or_else(|| "App".into())
    }
}

/// `dir` (a project's `.graphene/`) with its self-ignoring `.gitignore`.
pub fn ensure_workspace_dir(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let gi = dir.join(".gitignore");
    if !gi.exists() {
        let _ = std::fs::write(gi, WORKSPACE_GITIGNORE);
    }
}

/// Give `dir` a `.gitignore` that ignores everything in it, itself included, unless it has one or git tracks
/// files in it.
fn hide_from_git(dir: &Path) {
    let gi = dir.join(".gitignore");
    if gi.exists() || !dir.is_dir() || tracks_files(dir) {
        return;
    }
    if std::fs::write(&gi, LEGACY_GITIGNORE).is_ok() {
        eprintln!("graphene: {} is now ignored by git ({} added; delete it to commit the folder)", dir.display(), gi.display());
    }
}

/// Whether git tracks any file in `dir`. False outside a git repository or without git.
fn tracks_files(dir: &Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "--", "."])
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

fn find_config() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        for name in CONFIG_NAMES {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
        if !dir.pop() {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_graphene_does_not_have_is_named() {
        let found = |t: &str| unknown_settings(t);
        let one = |k: &str, near: Option<&str>| vec![(k.to_string(), near.map(str::to_string))];
        assert_eq!(found("app:\n  web:\n    ulr: http://localhost:3000\n"), one("app.web.ulr", Some("app.web.url")));
        assert_eq!(found("network:\n  redact_field: [email]\n"), one("network.redact_field", Some("network.redact_fields")));
        assert_eq!(found("colour: blue\n"), one("colour", None));
        // What graphene writes itself, and every setting there is, are known.
        let app = AppConfig {
            android: Some(Default::default()),
            ios: Some(Default::default()),
            web: Some(Default::default()),
            ..Default::default()
        };
        let all = serde_yaml::to_string(&Config { app, ..Default::default() }).unwrap();
        assert_eq!(found(&all), vec![]);
        // A typo in what keeps personal data out stops the run.
        let dir = crate::util::private_dir("graphene-conf").unwrap();
        let file = dir.join("graphene.yaml");
        std::fs::write(&file, "network:\n  redact_field: [email]\n").unwrap();
        assert!(Config::load(Some(&file)).unwrap_err().to_string().contains("did you mean `network.redact_fields`"));
        std::fs::write(&file, "timeouts:\n  element: 3\n").unwrap();
        assert!(Config::load(Some(&file)).unwrap().unknown[0].contains("timeouts.element"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_made_up_company_of_the_old_template_is_ignored() {
        let pdf = |y: &str| {
            let mut c: PdfConfig = serde_yaml::from_str(y).unwrap();
            c.drop_example_company();
            (c.company, c.footer)
        };
        let old = "footer: \"{{company}} · Confidential · Generated by graphene\"";
        assert_eq!(pdf(&format!("company: Acme Inc.\n{old}")), (None, PdfConfig::default().footer));
        let own = pdf(&format!("company: Blue Shop\n{old}"));
        assert_eq!(own.0.as_deref(), Some("Blue Shop"));
        assert!(own.1.starts_with("{{company}}"), "a team's own stays");
        let template: Config = serde_yaml::from_str(include_str!("../graphene.example.yaml")).unwrap();
        assert!(template.report.pdf.company.is_none() && template.report.pdf.logo.is_none());
    }

    #[test]
    fn screenshots_default_to_issues_only() {
        assert_eq!(Config::default().evidence.screenshots, ScreenshotMode::OnIssue);
        let old: EvidenceConfig = serde_yaml::from_str("screenshots: on_failure").unwrap();
        assert_eq!(old.screenshots, ScreenshotMode::OnIssue, "the old name still works");
        let all: EvidenceConfig = serde_yaml::from_str("screenshots: every_step").unwrap();
        assert_eq!(all.screenshots, ScreenshotMode::EveryStep);
    }

    #[test]
    fn empty_config_parses_with_defaults() {
        let c: Config = serde_yaml::from_str("app:\n  android:\n    package: com.x\n").unwrap();
        assert_eq!(c.output_dir, ".graphene/runs");
        assert_eq!(c.app.android.unwrap().package, "com.x");
        assert!(c.report.pdf.sections.contains(&"flows".to_string()));
    }

    #[test]
    fn an_old_folder_the_team_commits_is_left_visible() {
        let root = std::env::temp_dir().join(format!("graphene-committed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("graphene/flows")).unwrap();
        std::fs::write(root.join("graphene/flows/login.yaml"), "- launch\n").unwrap();
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&root).args(args).output();
        if !git(&["init", "-q"]).is_ok_and(|o| o.status.success()) {
            return; // no git here
        }
        git(&["add", "graphene/flows/login.yaml"]).unwrap();
        let mut cfg = Config { root: root.clone(), ..Config::default() };
        cfg.keep_legacy_layout();
        assert_eq!(cfg.legacy_dirs, ["graphene"]);
        cfg.ensure_workspace();
        assert!(!root.join("graphene/.gitignore").exists(), "tracked files mean the team commits the folder");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_android_package_that_could_break_a_shell_line_is_refused() {
        let dir = std::env::temp_dir().join(format!("graphene-pkg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("graphene.yaml");
        std::fs::write(&file, "app:\n  android:\n    package: \"com.x; reboot\"\n").unwrap();
        let err = Config::load(Some(&file)).unwrap_err().to_string();
        assert!(err.contains("not an Android package name"), "{err}");
        std::fs::write(&file, "app:\n  android:\n    package: com.example.shop\n").unwrap();
        assert!(Config::load(Some(&file)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_go_into_a_hidden_self_ignoring_folder_and_old_projects_keep_theirs() {
        let root = std::env::temp_dir().join(format!("graphene-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".graphene")).unwrap();
        std::fs::write(root.join(".graphene/graphene.yaml"), "project: Demo\n").unwrap();
        let cfg = Config::load(Some(&root.join(".graphene/graphene.yaml"))).unwrap();
        assert_eq!(cfg.root, root.canonicalize().unwrap(), "the config inside .graphene/ belongs to the project");
        assert_eq!(cfg.output_root(), cfg.root.join(".graphene/runs"));
        cfg.ensure_workspace();
        let gi = std::fs::read_to_string(root.join(".graphene/.gitignore")).unwrap();
        assert!(gi.lines().any(|l| l == "*"));
        // Named from inside the folder (`--config ../graphene.yaml` run in a folder under it).
        std::fs::create_dir_all(root.join(".graphene/notes")).unwrap();
        let inside = Config::load(Some(&root.join(".graphene/notes/../graphene.yaml"))).unwrap();
        assert_eq!(inside.root, cfg.root);

        // A project from before keeps its folders.
        std::fs::create_dir_all(root.join("graphene/flows")).unwrap();
        std::fs::create_dir_all(root.join("test-findings")).unwrap();
        let old = Config::load(Some(&root.join(".graphene/graphene.yaml"))).unwrap();
        assert_eq!(old.output_dir, "test-findings");
        assert_eq!(old.flows.dir, "graphene/flows");
        assert_eq!(old.flows.setup_dir, ".graphene/setup");
        // ...and they are hidden from git like `.graphene/`.
        old.ensure_workspace();
        assert_eq!(old.legacy_dirs, ["test-findings", "graphene"]);
        for d in ["test-findings", "graphene"] {
            let gi = std::fs::read_to_string(root.join(d).join(".gitignore")).unwrap();
            assert!(gi.lines().any(|l| l == "*"), "{d} ignores itself");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
