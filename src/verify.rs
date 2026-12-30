//! `graphene verify GF-003`: after a fix, replay the flow that found the issue and record whether it is gone.
//! The original run's findings get `verification: verified | still_present | not_reached`.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::findings::{Finding, FindingStore, Verification, fingerprint};
use crate::session::{RunData, Session, StartOptions, StepRecord, StepStatus};

pub struct Outcome {
    /// verified | still_present | not_reached
    pub status: String,
    pub message: String,
    pub run_dir: PathBuf,
}

/// Did the finding come back in the replay? `still_present` (with the new id), `verified` when the replay got
/// past the step it was on without it, `not_reached` when the replay stopped earlier.
fn verdict(f: &Finding, before: &RunData, after: &RunData) -> (&'static str, Option<String>) {
    let fp = fingerprint(f);
    if let Some(n) = after.findings.iter().find(|n| fingerprint(n) == fp) {
        return ("still_present", Some(n.id.clone()));
    }
    let step = f.step.and_then(|i| before.steps.get(i - 1));
    // (A run on several devices names the device before the test: "Pixel 9 · Login".)
    let named = |flow: &Option<String>| match flow {
        Some(f) if before.meta.mode == "devices" => Some(f.split_once(" · ").map_or(f.as_str(), |(_, t)| t).to_string()),
        f => f.clone(),
    };
    let again = |b: &StepRecord, st: &StepRecord| {
        st.status != StepStatus::Skipped && st.flow == named(&b.flow) && crate::compare::same_step(&st.action, &b.action)
    };
    let reached = step.is_none_or(|b| after.steps.iter().any(|st| again(b, st)));
    if reached { ("verified", None) } else { ("not_reached", None) }
}

/// The flow file that produced the finding: its source, or the recording of the session.
fn replay_file(data: &RunData, flow: Option<&str>) -> Option<PathBuf> {
    flow.and_then(|f| data.meta.sources.get(f))
        .or(data.meta.replay.as_ref())
        .or_else(|| (data.meta.sources.len() == 1).then(|| data.meta.sources.values().next()).flatten())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
}

pub fn verify(cfg: &Config, run_dir: &Path, id: &str, opts: StartOptions) -> Result<Outcome> {
    let mut data = RunData::load(run_dir)?;
    let id = id.trim().to_uppercase();
    let f = data.findings.iter().find(|f| f.id.eq_ignore_ascii_case(&id)).cloned().with_context(|| {
        format!(
            "no finding {id} in {} (ids: {})",
            run_dir.display(),
            data.findings.iter().map(|f| f.id.as_str()).collect::<Vec<_>>().join(", ")
        )
    })?;
    // A finding from a `--variants` pass ("Login [dark]") is checked under the same device setting.
    let (flow_name, variant) = match f.flow.as_deref().and_then(|n| n.strip_suffix(']')).and_then(|n| n.rsplit_once(" [")) {
        Some((name, v)) if v == "normal" || crate::flow::preset(v).is_ok() => (Some(name.to_string()), Some(v.to_string())),
        _ => (f.flow.clone(), None),
    };
    let Some(file) = replay_file(&data, flow_name.as_deref()) else {
        bail!(
            "{id} came from a session with no flow file to replay (an exploration or an unsaved session). Re-test it with \
             graphene_act / graphene test, then compare the runs with `graphene compare`."
        );
    };
    let platform = data.meta.platform.parse().ok();
    let mut s = Session::start(
        cfg.clone(),
        StartOptions {
            name: data.meta.name.clone(),
            feature: data.meta.feature.clone(),
            platform: opts.platform.or(platform),
            device: opts.device.clone().or_else(|| Some(data.meta.device_id.clone())),
            app: opts.app.clone().or_else(|| Some(data.meta.app_id.clone())),
            mode: "verify".into(),
            ..opts
        },
    )?;
    s.quiet = true;
    s.record = false;
    if let Some(v) = &variant {
        s.variant = Some(v.clone());
        for (k, val) in crate::flow::preset(v).unwrap_or_default() {
            s.change_setting(k, &val)?;
        }
    }
    let ran = crate::runner::run_file(&mut s, &file, false);
    let new = s.finish()?;
    let new_dir = s.dir.clone();
    drop(s);
    ran?;
    if crate::util::stopping() {
        bail!("{id} was not checked: the run was {}. See {}", crate::util::STOPPED, new_dir.display());
    }

    let (status, again) = verdict(&f, &data, &new);
    let message = match (status, again) {
        ("still_present", Some(n)) => format!("{id} is still there: seen again as {n} in {}.", new_dir.display()),
        ("verified", _) => format!("{id} is fixed: the steps ran again ({}) and it did not come back.", new_dir.display()),
        _ => format!(
            "{id} could not be checked: the replay stopped before the step it was on ({}). See `graphene results --run {}`.",
            new.steps.iter().find(|s| s.status == StepStatus::Failed).map(|s| s.action.as_str()).unwrap_or("an earlier step"),
            new_dir.display()
        ),
    };
    // Record the result on the original finding.
    if let Some(orig) = data.findings.iter_mut().find(|x| x.id == f.id) {
        orig.verification = Some(Verification { status: status.into(), run: new.meta.run_id.clone(), at: crate::util::now_rfc3339() });
    }
    std::fs::write(run_dir.join("run.json"), serde_json::to_vec_pretty(&data)?)?;
    let mut meta_json = serde_json::to_value(&data.meta)?;
    meta_json["feature"] = serde_json::Value::String(data.meta.feature.clone().unwrap_or_else(|| "-".into()));
    meta_json["device"] = serde_json::Value::String(format!("{} ({}, {})", data.meta.device, data.meta.os_version, data.meta.device_id));
    if cfg.report.markdown {
        let store = FindingStore::from_items(data.findings.clone());
        crate::findings::write_files(run_dir, &meta_json, &store)?;
    }
    let _ = crate::workbook::update(cfg);
    Ok(Outcome { status: status.into(), message, run_dir: new_dir })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::{Category, Owner, Severity};
    use crate::session::RunMeta;

    fn run(steps: &[(&str, StepStatus)], findings: Vec<Finding>) -> RunData {
        RunData {
            meta: RunMeta::default(),
            steps: steps
                .iter()
                .enumerate()
                .map(|(i, (a, st))| StepRecord {
                    index: i + 1,
                    flow: Some("Login".into()),
                    feature: None,
                    action: a.to_string(),
                    status: *st,
                    duration_ms: 0,
                    screenshot: None,
                    screen: None,
                    error: None,
                    findings: vec![],
                    started_ms: 0,
                    controls: vec![],
                    touched: vec![],
                })
                .collect(),
            findings,
        }
    }

    #[test]
    fn verdicts() {
        let mut f = Finding::new("Text cut off: \"Total\" (12px)", Severity::Medium, Category::Ui, Owner::Client, "");
        f.id = "GF-002".into();
        f.flow = Some("Login".into());
        f.step = Some(2);
        let before = run(&[("Launch app", StepStatus::Passed), ("Tap \"Pay\"", StepStatus::Passed)], vec![f.clone()]);
        // Found on one of several devices: its test has the device's name before it there.
        let mut several = run(&[("Launch app", StepStatus::Passed), ("Tap \"Pay\"", StepStatus::Passed)], vec![f.clone()]);
        several.meta.mode = "devices".into();
        several.steps.iter_mut().for_each(|s| s.flow = Some("Pixel 9 · Login".into()));
        assert_eq!(verdict(&f, &several, &run(&[("Tap \"Pay\"", StepStatus::Passed)], vec![])).0, "verified");
        // Gone, and the replay got past that step.
        assert_eq!(
            verdict(&f, &before, &run(&[("Launch app", StepStatus::Passed), ("Tap \"Pay\"", StepStatus::Passed)], vec![])).0,
            "verified"
        );
        // Still there (other numbers, new id).
        let mut again = f.clone();
        again.id = "GF-001".into();
        again.title = "Text cut off: \"Total\" (14px)".into();
        let after = run(&[("Launch app", StepStatus::Passed), ("Tap \"Pay\"", StepStatus::Passed)], vec![again]);
        assert_eq!(verdict(&f, &before, &after), ("still_present", Some("GF-001".into())));
        // The replay failed before reaching the step: nothing can be said.
        let short = run(&[("Launch app", StepStatus::Failed), ("Tap \"Pay\"", StepStatus::Skipped)], vec![]);
        assert_eq!(verdict(&f, &before, &short).0, "not_reached");
    }
}
