//! What a session leaves for the next one: its steps as a flow, and flows whose elements were found again.

use super::*;

impl Session {
    /// A replayed step now finds its element with `new`: say so, and update the step in its flow file.
    pub(super) fn note_heal(&mut self, old: &Selector, new: &Selector, by: &str) {
        let Some((file, idx)) = self.replaying.clone() else { return };
        let mut msg = format!("Healed step {} ({} → {})", idx + 1, old.describe(), new.describe());
        if let Some(path) = file {
            match self.rewrite_flow_step(
                &path,
                idx,
                new,
                &format!("healed by {by} on {}: was {}", &util::now_rfc3339()[..10], old.describe()),
            ) {
                Ok(()) => {
                    msg.push_str(&format!(" and updated {}", path.display()));
                    // (The next run knows the step by what it says then.)
                    self.known_key = self.known_key.take().map(|k| k.replace(&old.describe(), &new.describe()));
                }
                Err(e) => msg.push_str(&format!("; could not update {}: {e:#}", path.display())),
            }
        }
        self.log(&format!("       ↻ {msg}"));
        self.meta.notes.push(msg.clone());
        self.heals.push(msg);
    }

    pub(super) fn rewrite_flow_step(&self, path: &Path, idx: usize, sel: &Selector, note: &str) -> Result<()> {
        let text = std::fs::read_to_string(path)?;
        let step = record::retarget_step(&text, idx, sel).context("cannot find the step in the file")?;
        let new_text = record::rewrite_step(&text, idx, &step, note).context("the file's layout is not one graphene can edit safely")?;
        std::fs::write(path, new_text)?;
        Ok(())
    }

    /// The driving AI redid a step that could not be found (see `pending_heal`): update the flow file with the
    /// element it used. Returns what was updated.
    pub fn apply_pending_heal(&mut self) -> Option<String> {
        let (path, idx, desc, failed_step) = self.pending_heal.clone()?;
        let (_, sel) = self.last_target.clone()?;
        self.pending_heal = None;
        let file = path.display().to_string();
        self.meta.stuck.retain(|st| !(st.file == file && st.step == idx + 1));
        // The step failed because the flow was out of date, not the app: drop that failure.
        self.findings.remove(|f| f.category == Category::Functional && f.step == Some(failed_step) && f.title.starts_with("Step failed"));
        if let Some(rec) = self.steps.get_mut(failed_step.wrapping_sub(1)) {
            rec.status = StepStatus::Skipped;
            rec.error = Some(format!("{} (the flow was out of date; redone and updated)", rec.error.clone().unwrap_or_default()));
            rec.findings.clear();
        }
        let note = format!("updated by the AI on {}: was {desc}", &util::now_rfc3339()[..10]);
        let msg = match self.rewrite_flow_step(&path, idx, &sel, &note) {
            Ok(()) => format!("Updated step {} of {} to {}", idx + 1, path.display(), sel.describe()),
            Err(e) => format!("Could not update step {} of {}: {e:#}", idx + 1, path.display()),
        };
        self.meta.notes.push(msg.clone());
        self.heals.push(msg.clone());
        Some(msg)
    }

    /// Add a step to this session's recording, with the element it touched as a stable selector and its text
    /// as given (variables, not their values).
    pub(super) fn record_step(&mut self, action: &Action, ok: bool) {
        let raw = self.record_text.take();
        if !self.record || !self.cfg.flows.record || self.replaying.as_ref().is_some_and(|(f, _)| f.is_some()) {
            return;
        }
        // A failed tap changed nothing; a failed check is still a check worth replaying.
        if !ok && action.mutates() {
            return;
        }
        let stable = self.last_target.as_ref().map(|(_, s)| s.clone());
        let retarget =
            |sel: &Selector| if sel.element.is_some() || sel.any.is_some() { stable.clone().unwrap_or(sel.clone()) } else { sel.clone() };
        let action = match action {
            Action::Tap(s) => Action::Tap(retarget(s)),
            Action::LongPress(s) => Action::LongPress(retarget(s)),
            Action::Hover(s) => Action::Hover(retarget(s)),
            Action::Input { target: Some(s), text, clear, enter, secret, given } => Action::Input {
                target: Some(retarget(s)),
                text: text.clone(),
                clear: *clear,
                enter: *enter,
                secret: *secret,
                given: given.clone(),
            },
            a @ (Action::WaitFor { target, .. } | Action::AssertVisible { target, .. } | Action::AssertNotVisible { target, .. })
                if target.element.is_some() =>
            {
                let t = retarget(target);
                match a {
                    Action::WaitFor { timeout, .. } => Action::WaitFor { target: t, timeout: *timeout },
                    Action::AssertVisible { timeout, .. } => Action::AssertVisible { target: t, timeout: *timeout },
                    _ => Action::AssertNotVisible { target: t, timeout: None },
                }
            }
            a => a.clone(),
        };
        let as_given = |t: &str| self.given_texts.iter().find(|(now, _)| now == t).map(|(_, raw)| raw.clone());
        let raw = raw.filter(|r| !matches!(action, Action::Input { secret: true, .. }) || r.contains("${"));
        let raw = raw.or_else(|| match &action {
            Action::Input { text, .. } => as_given(text),
            Action::Keypad { keys, .. } => as_given(keys),
            _ => None,
        });
        // (Two passwords in one test are two names.)
        let raw = raw.or_else(|| match &action {
            Action::Input { text, secret: true, .. } => {
                let known = self.unnamed_secrets.iter().position(|s| s == text);
                let n = known.unwrap_or_else(|| {
                    self.unnamed_secrets.push(text.clone());
                    self.unnamed_secrets.len() - 1
                });
                Some(if n == 0 {
                    record::SECRET_PLACEHOLDER.into()
                } else {
                    record::SECRET_PLACEHOLDER.replace('}', &format!("_{}}}", n + 1))
                })
            }
            _ => None,
        });
        if let Some(mut step) = record::step_value(&action, raw.as_deref()) {
            record::replace_texts(&mut step, &as_given);
            self.recorded.push((step, action.mutates()));
        }
    }

    /// Save the recording as a flow file when the session did something worth replaying.
    /// How many steps are recorded; with a number, only that many are kept.
    pub fn recorded_steps(&mut self, keep: Option<usize>) -> usize {
        self.recorded.truncate(keep.unwrap_or(usize::MAX));
        self.recorded.len()
    }

    /// The steps recorded after the first `n`.
    pub fn recorded_from(&self, n: usize) -> Vec<serde_yaml::Value> {
        self.recorded.iter().skip(n).map(|(s, _)| s.clone()).collect()
    }

    pub fn take_recording(&mut self) -> Vec<serde_yaml::Value> {
        std::mem::take(&mut self.recorded).into_iter().map(|(s, _)| s).collect()
    }

    pub(super) fn save_recording(&mut self) {
        if !self.cfg.flows.record || self.recorded.len() < 2 || !self.recorded.iter().any(|(_, m)| *m) {
            return;
        }
        let name = self.meta.feature.clone().or_else(|| self.feature.clone()).unwrap_or_else(|| self.meta.name.clone());
        let mut steps: Vec<serde_yaml::Value> = self.recorded.iter().map(|(s, _)| s.clone()).collect();
        // Replays start from a fresh launch: `launch` alone brings back the app where it was left.
        if steps.first().and_then(serde_yaml::Value::as_str) == Some("launch") {
            steps.insert(0, serde_yaml::Value::String("stop".into()));
        }
        let dir = self.cfg.resolve(&self.cfg.flows.dir);
        self.cfg.ensure_workspace();
        // (Another test may have the name already, as names are cut short: this one gets a number, unless it is that test.)
        let (path, saved_already) = record::free_file(&dir, &name, &steps);
        let shown = path.strip_prefix(&self.cfg.root).map(Path::to_path_buf).unwrap_or(path.clone());
        let body = steps.iter().map(record::step_line).collect::<Vec<_>>().join("\n");
        let mut header = format!(
            "Recorded by graphene on {} (session: {}, {}, {}).\nReplay it with: graphene run {}",
            &util::now_rfc3339()[..10],
            self.meta.mode,
            self.meta.platform,
            self.meta.device,
            shown.display()
        );
        // (What was typed without a variable has a name that graphene gave it, which nobody has set.)
        let bare = |v: &str| v.trim_start_matches("${").trim_end_matches('}').to_string();
        let mut named = util::var_names(&body);
        named.retain(|n| n.starts_with(&bare(record::PIN_PLACEHOLDER)) || n.starts_with(&bare(record::SECRET_PLACEHOLDER)));
        named.sort();
        named.dedup();
        for var in &named {
            header.push_str(&format!(
                "\nSet {var} before replaying (environment, or the macOS Keychain: security add-generic-password -U -s graphene -a {var} -w)."
            ));
        }
        let text = record::flow_file(&name, self.meta.feature.as_deref().or(self.feature.as_deref()), &header, &steps);
        let _ = std::fs::write(self.dir.join("recorded-flow.yaml"), &text);
        self.meta.replay = Some(self.dir.join("recorded-flow.yaml").display().to_string());
        // (The tests that were run are saved already: a recording of them all would be one more test.)
        if self.meta.mode == "flows" {
            return;
        }
        // A test that failed is no test to keep: it would fail in every `graphene run all` after it, and as a failed
        // tap is left out of the recording, it would not even be the same test. It is saved once it passes.
        if !self.meta.errors.is_empty() || self.steps.iter().any(|s| s.status == StepStatus::Failed) {
            if !self.keep_flow {
                return;
            }
            self.meta.notes.push(format!(
                "Not saved to {}: a step failed. Its steps are in {}; once the test passes, it is saved.",
                dir.strip_prefix(&self.cfg.root).unwrap_or(&dir).display(),
                self.dir.join("recorded-flow.yaml").display()
            ));
            return;
        }
        if !self.keep_flow {
            self.meta.notes.push(format!(
                "To keep this test and run it again: add --save to the command. (Its steps: {})",
                self.dir.join("recorded-flow.yaml").display()
            ));
            return;
        }
        if saved_already {
            self.meta.notes.push(format!("This test is saved already: {} (graphene run {})", shown.display(), shown.display()));
            self.saved_flow = Some(path);
            return;
        }
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &text)).is_ok() {
            let numbered = path.file_stem().is_some_and(|s| s.to_string_lossy() != util::slug(&name));
            let why = if numbered { ". Another test has that name: --name gives this one a name of its own" } else { "" };
            self.meta.notes.push(format!(
                "Saved this session as a replayable flow: {} (graphene run {}){why}",
                shown.display(),
                shown.display()
            ));
            for var in util::missing_vars(&body, &Default::default()).iter().filter(|v| named.contains(v)) {
                self.meta.notes.push(format!("The password or PIN typed is not in the saved test. {}", util::missing_var_help(var)));
            }
            self.meta.replay = Some(std::fs::canonicalize(&path).unwrap_or(path.clone()).display().to_string());
            self.saved_flow = Some(path);
        }
    }
}
