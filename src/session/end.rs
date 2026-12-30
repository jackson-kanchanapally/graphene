//! The end of a session: putting the device back, the last checks, and the files of the run.

use super::*;

impl Session {
    /// End a session that was no test (`graphene new`): the device is as it was, and nothing is left of the run.
    pub fn discard(&mut self) {
        self.end_flow();
        self.restore_device();
        self.net.stop(self.device.as_mut());
        self.evidence.flush();
        self.finished = true;
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// Put back device settings and the network as they were before the test.
    pub fn restore_device(&mut self) {
        for (s, v) in std::mem::take(&mut self.changed_settings).into_iter().rev() {
            if let Err(e) = self.device.set_setting(s, &v) {
                self.meta.notes.push(format!("Could not restore the {}: {e}", s.name()));
            }
        }
        if self.net_condition.take().is_some() {
            let _ = self.set_network(network::Condition::Normal);
        }
    }

    /// Compare with the previous run of the same test, mark findings it did not have, write changes.json.
    pub(super) fn compare_with_previous(&mut self) {
        let Ok(cur) = self.data() else { return };
        let Some((base_dir, base)) = compare::previous_run(&self.cfg.output_root(), &cur) else { return };
        let changes = compare::compare(&base, &base_dir, &cur, &compare::load_api(&base_dir), &compare::load_api(&self.dir));
        compare::mark_regressions(&mut self.findings.items, &self.steps, &changes);
        self.meta.compared_with = Some(base.meta.run_id.clone());
        let _ = compare::write(&self.dir, &changes, self.cfg.report.markdown);
        self.meta.notes.push(changes.headline());
    }

    /// A run that did not come to its end has not passed, whatever its steps so far: it was stopped, or graphene broke off.
    pub(super) fn note_cut_off(&mut self) {
        let why = if util::stopping() {
            "the run was stopped before its end"
        } else if std::thread::panicking() {
            "graphene broke off because of a fault of its own, before the end of the run"
        } else {
            return;
        };
        let last = self.steps.last().map(|s| s.index).unwrap_or(0);
        let at = self.steps.last().and_then(|s| s.flow.clone()).unwrap_or_else(|| self.meta.name.clone());
        let done = last > 0 && self.meta.flow_runs.iter().any(|r| r.last_step == last);
        self.meta.errors.push(if done { why.to_string() } else { format!("{why}, while running \"{at}\"") });
        self.meta.unfinished = (!done).then_some(at).into_iter().collect();
    }

    pub fn finish(&mut self) -> Result<RunData> {
        if self.finished {
            return self.data();
        }
        self.note_cut_off();
        self.end_flow();
        if let Some(why) = self.unreachable.take() {
            self.meta.errors.push(why);
            // (Without the app no step was done.)
            if self.steps.iter().all(|s| s.status == StepStatus::Skipped || s.action == Action::Stop.describe()) {
                self.steps.clear();
            }
        }
        self.poll_network(None);
        self.await_crash_report();
        self.report_uncaptured();
        let app = self.app.clone();
        if let Ok(Some(mb)) = self.device.memory_mb(&app) {
            self.meta.metrics.memory_mb.push(mb);
        }
        self.restore_device();
        if self.meta.unfinished.is_empty() {
            self.final_checks();
        }
        let mut calls: Vec<Exchange> = self.net.all().into_iter().filter(|e| network::is_relevant(e, &self.cfg.network)).collect();
        if !self.cfg.network.redact_fields.is_empty() {
            for e in &mut calls {
                *e = network::redact::clean(e, &self.cfg.network);
            }
        }
        let api = compare::api_calls(&calls);
        if !api.is_empty() {
            let _ = std::fs::write(self.dir.join("api.json"), serde_json::to_vec_pretty(&api).unwrap_or_default());
        }
        self.net.stop(self.device.as_mut());
        self.evidence.flush();
        self.save_recording();
        let _ = std::fs::remove_dir_all(self.states_dir());
        self.finished = true;
        self.meta.finished_at = Some(util::now_rfc3339());
        self.meta.duration_ms = self.started.elapsed().as_millis() as u64;
        let failed_steps = self.steps.iter().any(|s| s.status == StepStatus::Failed);
        let serious = self.findings.items.iter().any(|f| f.severity <= Severity::High);
        // (The run fails for these, and so does the test they were found in: one verdict wherever the run is shown.)
        for r in self.meta.flow_runs.iter_mut().filter(|r| r.passed) {
            let on = |f: &&Finding| f.severity <= Severity::High && f.step.is_some_and(|s| (r.first_step..=r.last_step).contains(&s));
            r.serious = self.findings.items.iter().filter(on).count();
            r.passed = r.serious == 0;
        }
        self.meta.status = if !self.meta.errors.is_empty() {
            "error".into()
        } else if failed_steps || serious {
            "failed".into()
        } else if self.findings.items.iter().any(|f| f.severity <= Severity::Low) {
            "passed_with_issues".into()
        } else {
            "passed".into()
        };
        // One part of a split run is compared as part of the whole run (see matrix.rs), not on its own.
        if self.meta.errors.is_empty() && std::env::var_os(crate::queue::ENV).is_none() {
            self.compare_with_previous();
        }
        let data = self.data()?;
        std::fs::write(self.dir.join("run.json"), serde_json::to_vec_pretty(&data)?)?;
        let mut meta_json = serde_json::to_value(&self.meta)?;
        meta_json["feature"] = serde_json::Value::String(self.meta.feature.clone().unwrap_or_else(|| "-".into()));
        meta_json["device"] =
            serde_json::Value::String(format!("{} ({}, {})", self.meta.device, self.meta.os_version, self.meta.device_id));
        if !self.meta.part {
            crate::coverage::write(&self.cfg, &self.dir, &data);
        }
        if self.cfg.report.markdown {
            findings::write_files(&self.dir, &meta_json, &self.findings)?;
            let _ = crate::analysis::write(&self.dir, &data);
        }
        let _ = std::fs::write(self.dir.join("junit.xml"), crate::publish::junit(&data));
        // A device's part of a combined run is added to the workbook with the combined run.
        if !self.meta.part {
            if let Err(e) = crate::workbook::update(&self.cfg) {
                eprintln!("note: could not update the results workbook: {e:#}");
            }
        }
        // One result file per test case, for evaluating the run afterwards (after the workbook: it gives the ids).
        if let Err(e) = crate::flowreport::write(&self.cfg, &self.dir) {
            eprintln!("note: could not write the result files per test case: {e:#}");
        }
        Ok(data)
    }

    /// Note a test that could not be run.
    pub fn could_not_run(&mut self, file: &Path, error: &str) {
        let test = crate::flow::read_saved(file.to_path_buf());
        self.unreachable = None;
        self.meta.errors.push(format!("{}: {error}", file.display()));
        self.meta.not_started.push(NotStarted {
            name: if test.name.is_empty() { test.stem } else { test.name },
            file: std::fs::canonicalize(file).unwrap_or(file.to_path_buf()).display().to_string(),
            error: error.to_string(),
        });
    }

    pub fn data(&self) -> Result<RunData> {
        Ok(RunData { meta: self.meta.clone(), steps: self.steps.clone(), findings: self.findings.items.clone() })
    }
}
