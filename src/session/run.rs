//! What a run is, as it is saved in `run.json`.

use super::*;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub index: usize,
    pub flow: Option<String>,
    pub feature: Option<String>,
    pub action: String,
    pub status: StepStatus,
    pub duration_ms: u64,
    pub screenshot: Option<String>,
    pub screen: Option<String>,
    pub error: Option<String>,
    pub findings: Vec<String>,
    pub started_ms: u64,
    /// The buttons and fields on screen after the step (digits as `#`), to notice screens that changed between runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<String>,
    /// The button or field the step used, as `controls` has it (two, where it holds the one that was named).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched: Vec<String>,
}

/// Timings and resource use, compared between runs.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Metrics {
    /// Each launch: ms until the first screen had content.
    #[serde(default)]
    pub launch_ms: Vec<u64>,
    /// The app's memory after each launch and at the end of the run.
    #[serde(default)]
    pub memory_mb: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunMeta {
    pub run_id: String,
    pub name: String,
    pub feature: Option<String>,
    pub project: String,
    pub platform: String,
    pub device: String,
    pub device_id: String,
    pub os_version: String,
    pub app_id: String,
    pub app_version: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: u64,
    /// passed | passed_with_issues | failed
    pub status: String,
    pub mode: String,
    pub flows: Vec<String>,
    pub network_capture: String,
    pub notes: Vec<String>,
    /// Tool/setup errors (not app issues). Any error makes the run status `error`.
    #[serde(default)]
    pub errors: Vec<String>,
    /// The tests that could not be run at all: a mistake in their file, a value they need that is missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_started: Vec<NotStarted>,
    pub tool_version: String,
    pub dir: String,
    #[serde(default)]
    pub metrics: Metrics,
    /// The earlier run this one was compared with (see changes.json).
    #[serde(default)]
    pub compared_with: Option<String>,
    /// Flow and scenario files run, by flow name: what `graphene verify` replays.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sources: std::collections::BTreeMap<String, String>,
    /// This session recorded as a flow (MCP-driven and plain-English sessions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<String>,
    /// Flow steps whose element was gone and could not be healed. The run went on; each one is repaired after it
    /// (see the run analysis, `graphene results`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stuck: Vec<StuckStep>,
    /// Each flow file run, with its time: what the next split run orders its queue by, and how a retried flow's
    /// attempts are told apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flow_runs: Vec<FlowRun>,
    /// Flows that failed once and passed when run again on another device (split runs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky: Vec<Flaky>,
    /// One device's part of a run on several devices: the combined run reports it (see matrix.rs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub part: bool,
    /// The tests that were being run when the run was stopped (Ctrl-C, a closed terminal), one for each device: neither
    /// passed nor failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unfinished: Vec<String>,
}

/// A test that could not be run, and why.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NotStarted {
    pub name: String,
    pub file: String,
    pub error: String,
}

/// One run of one flow file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FlowRun {
    pub name: String,
    /// The flow's test-case fields (id, precondition, expected result, priority), for the results workbook.
    #[serde(default, skip_serializing_if = "crate::flow::TestCase::is_empty")]
    pub case: crate::flow::TestCase,
    /// The flow file, as an absolute path.
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
    /// 1, or 2 for the retry of a flow that failed.
    pub attempt: u32,
    pub passed: bool,
    /// Every step passed, and it failed all the same: so many critical or high issues were found on its steps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub serious: usize,
    pub duration_ms: u64,
    /// The run steps it took (1-based, inclusive): setup steps included.
    pub first_step: usize,
    pub last_step: usize,
    /// The device it ran on, in a run on several devices (empty otherwise: the run's device).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A flow that failed on one device and passed when retried on another.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Flaky {
    pub flow: String,
    pub file: String,
    pub failed_on: String,
    pub passed_on: String,
    /// Why the first attempt failed.
    pub error: String,
}

/// A flow step that could not find its element, even by a close match: the flow is out of date or the control is
/// really gone. Holds what is needed to repair the flow without going back to the device.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StuckStep {
    pub flow: String,
    /// The flow file.
    pub file: String,
    /// The step's number in the flow file (1-based).
    pub step: usize,
    pub action: String,
    /// The run step it failed as.
    pub run_step: usize,
    pub screen: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
    /// The elements on screen when the step gave up, as `graphene inspect` lists them.
    pub elements: String,
}

/// Persisted as `run.json`; everything reports are built from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunData {
    pub meta: RunMeta,
    pub steps: Vec<StepRecord>,
    pub findings: Vec<Finding>,
}

impl RunData {
    /// Why the run failed when no step did: the serious issues found on the way.
    pub fn why(&self) -> Option<String> {
        if self.meta.status != "failed" || self.steps.iter().any(|s| s.status == StepStatus::Failed) {
            return None;
        }
        let ids: Vec<&str> = self.findings.iter().filter(|f| f.severity <= Severity::High).map(|f| f.id.as_str()).collect();
        let named = if ids.len() > 6 { format!("{} and {} more", ids[..5].join(", "), ids.len() - 5) } else { ids.join(", ") };
        (!ids.is_empty()).then(|| {
            format!(
                "Every step passed. It failed for the {} found on the way: {named}.",
                if ids.len() == 1 { "serious issue" } else { "serious issues" }
            )
        })
    }

    /// The critical and high issues found on the steps from `first` to `last`.
    pub fn serious_in(&self, first: usize, last: usize) -> usize {
        self.findings.iter().filter(|f| f.severity <= Severity::High && f.steps().any(|s| (first..=last).contains(&s))).count()
    }

    /// The tests that were not run at all, because what they need did not pass.
    pub fn not_run(&self) -> Vec<String> {
        let ran = |name: &String| self.steps.iter().any(|s| s.flow.as_ref() == Some(name) && s.status != StepStatus::Skipped);
        let mut out: Vec<String> = vec![];
        for name in self.steps.iter().filter(|s| s.status == StepStatus::Skipped).filter_map(|s| s.flow.clone()) {
            if !out.contains(&name) && !ran(&name) {
                out.push(name);
            }
        }
        out
    }

    pub fn load(dir: &Path) -> Result<RunData> {
        let p = dir.join("run.json");
        let text = std::fs::read_to_string(&p).with_context(|| format!("no run.json in {}", dir.display()))?;
        Ok(serde_json::from_str(&text)?)
    }
}
