//! PDF report built from a run folder and `report.pdf` in the config.
//! Section order, fields, branding and text all come from config.

pub mod pdf;

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::{Config, PdfConfig};
use crate::findings::{Finding, Owner, Severity};
use crate::session::{RunData, StepRecord, StepStatus};
use crate::util;
use pdf::{Font, Pdf, Rgb};

const MARGIN: f32 = 44.0;
const TOP: f32 = 50.0;
const BOTTOM: f32 = 56.0;
const INK: Rgb = (0.11, 0.12, 0.16);
const MUTED: Rgb = (0.42, 0.45, 0.5);
const RULE: Rgb = (0.86, 0.87, 0.9);
const CODE_BG: Rgb = (0.96, 0.96, 0.97);
const GREEN: Rgb = (0.09, 0.6, 0.33);
const RED: Rgb = (0.86, 0.15, 0.15);
const ORANGE: Rgb = (0.92, 0.45, 0.1);

fn sev_color(s: Severity) -> Rgb {
    match s {
        Severity::Critical => (0.75, 0.1, 0.1),
        Severity::High => ORANGE,
        Severity::Medium => (0.85, 0.62, 0.0),
        Severity::Low => (0.2, 0.45, 0.85),
        Severity::Info => MUTED,
    }
}

fn parse_hex(s: &str) -> Rgb {
    let h = s.trim_start_matches('#');
    if h.len() != 6 {
        return (0.31, 0.27, 0.9);
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0;
    (c(0), c(2), c(4))
}

struct Layout<'a> {
    pdf: Pdf,
    y: f32,
    primary: Rgb,
    run_dir: &'a Path,
    images: HashMap<PathBuf, (usize, u32, u32)>,
}

impl<'a> Layout<'a> {
    fn width(&self) -> f32 {
        self.pdf.w - 2.0 * MARGIN
    }

    fn new_page(&mut self) {
        self.pdf.add_page();
        self.y = TOP;
    }

    fn ensure(&mut self, needed: f32) {
        if self.pdf.page_count() == 0 || self.y + needed > self.pdf.h - BOTTOM {
            self.new_page();
        }
    }

    fn space(&mut self, h: f32) {
        self.y += h;
    }

    fn heading(&mut self, s: &str) {
        self.ensure(60.0);
        self.space(8.0);
        self.pdf.text(MARGIN, self.y + 16.0, 16.0, Font::Bold, self.primary, s);
        self.y += 24.0;
        self.pdf.line(MARGIN, self.y, MARGIN + self.width(), self.y, RULE, 1.0);
        self.y += 12.0;
    }

    fn subheading(&mut self, s: &str, color: Rgb) {
        self.ensure(40.0);
        for line in pdf::wrap(s, 12.0, Font::Bold, self.width()) {
            self.ensure(16.0);
            self.pdf.text(MARGIN, self.y + 12.0, 12.0, Font::Bold, color, &line);
            self.y += 16.0;
        }
        self.y += 2.0;
    }

    fn para(&mut self, s: &str, size: f32, font: Font, color: Rgb) {
        self.para_at(MARGIN, self.width(), s, size, font, color);
    }

    fn para_at(&mut self, x: f32, w: f32, s: &str, size: f32, font: Font, color: Rgb) {
        let lh = size * 1.38;
        for line in pdf::wrap(s, size, font, w) {
            self.ensure(lh);
            self.pdf.text(x, self.y + size, size, font, color, &line);
            self.y += lh;
        }
    }

    fn kv(&mut self, rows: &[(String, String)]) {
        let kw = 130.0;
        for (k, v) in rows {
            let lines = pdf::wrap(v, 10.0, Font::Regular, self.width() - kw);
            self.ensure(14.0 * lines.len() as f32 + 4.0);
            self.pdf.text(MARGIN, self.y + 10.0, 10.0, Font::Bold, MUTED, k);
            for (i, l) in lines.iter().enumerate() {
                self.pdf.text(MARGIN + kw, self.y + 10.0 + i as f32 * 14.0, 10.0, Font::Regular, INK, l);
            }
            self.y += 14.0 * lines.len().max(1) as f32 + 4.0;
        }
    }

    fn badge(&mut self, x: f32, top: f32, text: &str, color: Rgb) -> f32 {
        let w = pdf::text_width(text, 8.0, Font::Bold) + 10.0;
        self.pdf.rect(x, top, w, 13.0, Some(color), None);
        self.pdf.text(x + 5.0, top + 9.5, 8.0, Font::Bold, (1.0, 1.0, 1.0), text);
        w
    }

    fn code(&mut self, text: &str, max_chars: usize) {
        let text = util::truncate(text, max_chars);
        let size = 7.5;
        let lh = 9.6;
        let lines = pdf::wrap(&text, size, Font::Mono, self.width() - 16.0);
        let mut i = 0;
        while i < lines.len() {
            self.ensure(lh * 2.0 + 8.0);
            let room = ((self.pdf.h - BOTTOM - self.y - 8.0) / lh).floor().max(1.0) as usize;
            let chunk = &lines[i..(i + room).min(lines.len())];
            let h = chunk.len() as f32 * lh + 8.0;
            self.pdf.rect(MARGIN, self.y, self.width(), h, Some(CODE_BG), Some((RULE, 0.5)));
            for (j, l) in chunk.iter().enumerate() {
                self.pdf.text(MARGIN + 8.0, self.y + 4.0 + size + j as f32 * lh, size, Font::Mono, INK, l);
            }
            self.y += h + 4.0;
            i += chunk.len();
        }
    }

    fn image(&mut self, rel: &str) -> Option<(usize, u32, u32)> {
        let p = self.run_dir.join(rel);
        if let Some(i) = self.images.get(&p) {
            return Some(*i);
        }
        let (jpeg, w, h) = crate::evidence::to_jpeg(&p, 900, 72).ok()?;
        let idx = self.pdf.add_jpeg(jpeg, w, h);
        self.images.insert(p, (idx, w, h));
        Some((idx, w, h))
    }

    /// Place an image within a box, keeping aspect ratio. Returns drawn height.
    fn place_image(&mut self, rel: &str, x: f32, top: f32, max_w: f32, max_h: f32) -> f32 {
        let Some((idx, w, h)) = self.image(rel) else { return 0.0 };
        let s = (max_w / w as f32).min(max_h / h as f32);
        let (dw, dh) = (w as f32 * s, h as f32 * s);
        self.pdf.image(idx, x, top, dw, dh);
        self.pdf.rect(x, top, dw, dh, None, Some((RULE, 0.6)));
        dh
    }
}

pub struct ReportInput<'a> {
    pub data: &'a RunData,
    pub run_dir: &'a Path,
    pub feature: Option<&'a str>,
}

fn matches_feature(feature: Option<&str>, f: &Option<String>, flow: &Option<String>) -> bool {
    match feature {
        None => true,
        Some(want) => {
            let w = want.to_lowercase();
            f.as_ref().is_some_and(|x| x.to_lowercase().contains(&w)) || flow.as_ref().is_some_and(|x| x.to_lowercase().contains(&w))
        }
    }
}

/// A document rendered in place of the configured test report: release notes, a QA sign-off, a test summary…
#[derive(Default)]
pub struct DocOptions<'a> {
    /// Markdown: an optional `# Title`, then `## Section` blocks (text before the first `##` becomes "Overview").
    pub markdown: Option<&'a str>,
    /// Overrides the Markdown title and `report.pdf.title`.
    pub title: Option<&'a str>,
    /// Report sections, in order. The document's own sections render at `custom`.
    pub sections: Option<Vec<String>>,
}

/// Sections shown with a document when none are given: the document, then the test status and known issues behind it.
const DOC_SECTIONS: &[&str] = &["cover", "custom", "summary", "findings"];

/// Split Markdown into a title and `(heading, body)` sections, with light cleanup for the PDF.
fn parse_doc(md: &str) -> (Option<String>, Vec<(String, String)>) {
    let mut title = None;
    let mut sections: Vec<(String, Vec<String>)> = vec![];
    for line in md.lines() {
        let trimmed = line.trim_end();
        if let Some(h) = trimmed.strip_prefix("# ") {
            if title.is_none() && sections.is_empty() {
                title = Some(h.trim().to_string());
                continue;
            }
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            sections.push((h.trim().to_string(), vec![]));
            continue;
        }
        let text = trimmed.trim_start_matches("### ").trim_start_matches("#### ").replace("**", "").replace('`', "");
        let indent = text.len() - text.trim_start().len();
        let text = match text.trim_start().strip_prefix("- ").or_else(|| text.trim_start().strip_prefix("* ")) {
            // Non-breaking spaces survive line wrapping; nested bullets get a dash.
            Some(rest) if indent > 0 => format!("{}– {rest}", "\u{a0}".repeat(indent * 2)),
            Some(rest) => format!("• {rest}"),
            None => text,
        };
        if sections.is_empty() {
            if text.trim().is_empty() {
                continue;
            }
            sections.push(("Overview".into(), vec![]));
        }
        sections.last_mut().unwrap().1.push(text);
    }
    let sections = sections
        .into_iter()
        .map(|(h, body)| (h, body.join("\n").trim_matches('\n').to_string()))
        .filter(|(h, body)| !(h == "Overview" && body.is_empty()))
        .collect();
    (title, sections)
}

/// A copy of `cfg` whose `report.pdf` renders `doc`.
pub fn with_doc(cfg: &Config, doc: &DocOptions) -> Config {
    let mut cfg = cfg.clone();
    let pc = &mut cfg.report.pdf;
    let mut title = doc.title.map(str::to_string);
    if let Some(md) = doc.markdown {
        let (md_title, sections) = parse_doc(md);
        title = title.or(md_title);
        pc.custom_sections = sections.into_iter().map(|(title, body)| crate::config::CustomSection { title, body }).collect();
        pc.sections = DOC_SECTIONS.iter().map(|s| s.to_string()).collect();
    }
    if let Some(s) = &doc.sections {
        pc.sections = s.clone();
    }
    if let Some(t) = title {
        pc.filename = format!("{t}.pdf");
        pc.title = t;
    }
    cfg
}

/// The newest run folder under the output directory, preferring the newest that recorded `feature`.
pub fn latest_run(cfg: &Config, feature: Option<&str>) -> Result<PathBuf> {
    let root = cfg.output_root();
    let mut runs: Vec<PathBuf> = std::fs::read_dir(&root)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.join("run.json").is_file()).collect())
        .unwrap_or_default();
    runs.sort();
    runs.reverse();
    if runs.is_empty() {
        bail!("no test runs in {}; run a test first (e.g. `graphene test \"…\"`)", root.display());
    }
    if let Some(want) = feature {
        for dir in &runs {
            let Ok(data) = RunData::load(dir) else { continue };
            let hit = data.steps.iter().any(|s| matches_feature(Some(want), &s.feature, &s.flow))
                || data.findings.iter().any(|f| matches_feature(Some(want), &f.feature, &f.flow));
            if hit {
                return Ok(dir.clone());
            }
        }
        bail!("no test run in {} recorded `{want}`; test it first (e.g. `graphene test \"…\" --feature \"{want}\"`)", root.display());
    }
    Ok(runs.remove(0))
}

/// Build the PDF and return its path.
pub fn build(cfg: &Config, input: ReportInput, out: Option<&Path>) -> Result<PathBuf> {
    let pc: &PdfConfig = &cfg.report.pdf;
    let data = input.data;
    let steps: Vec<&StepRecord> = data.steps.iter().filter(|s| matches_feature(input.feature, &s.feature, &s.flow)).collect();
    let findings: Vec<&Finding> = {
        let mut v: Vec<&Finding> = data.findings.iter().filter(|f| matches_feature(input.feature, &f.feature, &f.flow)).collect();
        v.sort_by_key(|f| (f.severity, f.id.clone()));
        v
    };
    if let Some(want) =
        input.feature.filter(|_| steps.is_empty() && findings.is_empty() && !(data.steps.is_empty() && data.findings.is_empty()))
    {
        let mut feats: Vec<String> = data.steps.iter().filter_map(|s| s.feature.clone().or(s.flow.clone())).collect();
        feats.sort();
        feats.dedup();
        bail!("nothing recorded for feature `{}`. Features/flows in this run: {}", want, feats.join(", "));
    }

    let feature = input.feature.map(str::to_string).or_else(|| data.meta.feature.clone()).unwrap_or_else(|| data.meta.name.clone());
    let date = data.meta.started_at.split('T').next().unwrap_or("").to_string();
    let vars = [
        ("feature", feature.as_str()),
        ("project", data.meta.project.as_str()),
        ("date", date.as_str()),
        ("platform", data.meta.platform.as_str()),
        ("app", data.meta.app_id.as_str()),
        ("company", pc.company.as_deref().unwrap_or("")),
        ("run", data.meta.run_id.as_str()),
    ];
    let t = |s: &str| util::template(s, &vars);

    let passed = steps.iter().filter(|s| s.status == StepStatus::Passed).count();
    let failed = steps.iter().filter(|s| s.status == StepStatus::Failed).count();
    let skipped = steps.iter().filter(|s| s.status == StepStatus::Skipped).count();
    let serious = findings.iter().any(|f| f.severity <= Severity::High);
    let status = if !data.meta.errors.is_empty() {
        "ERROR"
    } else if failed > 0 || serious {
        "FAILED"
    } else if findings.is_empty() {
        "PASSED"
    } else {
        "PASSED WITH ISSUES"
    };
    let status_color = if status == "FAILED" {
        RED
    } else if status == "PASSED" {
        GREEN
    } else {
        ORANGE
    };

    let mut l = Layout {
        pdf: Pdf::new(&pc.page_size),
        y: TOP,
        primary: parse_hex(&pc.primary_color),
        run_dir: input.run_dir,
        images: HashMap::new(),
    };

    for section in &pc.sections {
        match section.as_str() {
            "cover" => {
                l.new_page();
                let band = l.pdf.h * 0.36;
                l.pdf.rect(0.0, 0.0, l.pdf.w, band, Some(l.primary), None);
                if let Some(logo) = &pc.logo {
                    let p = cfg.resolve(logo);
                    if let Ok((jpeg, w, h)) = crate::evidence::to_jpeg(&p, 600, 90) {
                        let idx = l.pdf.add_jpeg(jpeg, w, h);
                        let s = (120.0 / w as f32).min(60.0 / h as f32);
                        l.pdf.image(idx, l.pdf.w - MARGIN - w as f32 * s, 36.0, w as f32 * s, h as f32 * s);
                    }
                }
                let white = (1.0, 1.0, 1.0);
                if let Some(c) = &pc.company {
                    l.pdf.text(MARGIN, 60.0, 11.0, Font::Bold, white, &c.to_uppercase());
                }
                let mut y = band - 110.0;
                for line in pdf::wrap(&t(&pc.title), 28.0, Font::Bold, l.pdf.w - 2.0 * MARGIN) {
                    l.pdf.text(MARGIN, y, 28.0, Font::Bold, white, &line);
                    y += 34.0;
                }
                if let Some(sub) = &pc.subtitle {
                    l.pdf.text(MARGIN, y + 2.0, 13.0, Font::Regular, white, &t(sub));
                }
                l.y = band + 36.0;
                let w = l.badge(MARGIN, l.y, status, status_color);
                let _ = w;
                l.y += 30.0;
                let mut rows = vec![
                    ("Project".to_string(), data.meta.project.clone()),
                    ("Feature".into(), feature.clone()),
                    ("Platform".into(), format!("{} · {}", data.meta.platform, data.meta.os_version)),
                    ("Device".into(), format!("{} ({})", data.meta.device, data.meta.device_id)),
                    (
                        "App".into(),
                        format!("{}{}", data.meta.app_id, data.meta.app_version.as_ref().map(|v| format!(" v{v}")).unwrap_or_default()),
                    ),
                    ("Date".into(), data.meta.started_at.clone()),
                    ("Run".into(), data.meta.run_id.clone()),
                ];
                if let Some(a) = &pc.author {
                    rows.push(("Prepared by".into(), t(a)));
                }
                l.kv(&rows);
                l.y += 18.0;
                stat_row(
                    &mut l,
                    &[
                        (format!("{passed}"), "steps passed", GREEN),
                        (format!("{failed}"), "steps failed", if failed > 0 { RED } else { MUTED }),
                        (format!("{}", findings.len()), "issues found", if findings.is_empty() { GREEN } else { ORANGE }),
                        (format!("{}", findings.iter().filter(|f| f.owner == Owner::Backend).count()), "backend issues", ORANGE),
                    ],
                );
            }
            "summary" => {
                l.heading("Summary");
                let mut text = format!(
                    "{} steps were executed for {}: {} passed, {} failed{}. ",
                    steps.len(),
                    feature,
                    passed,
                    failed,
                    if skipped > 0 { format!(", {skipped} skipped") } else { String::new() }
                );
                if findings.is_empty() {
                    text.push_str("No issues were detected.");
                } else {
                    let c = findings.iter().filter(|f| f.owner == Owner::Client).count();
                    let b = findings.iter().filter(|f| f.owner == Owner::Backend).count();
                    text.push_str(&format!("{} issues were found: {c} in the app (fix prompts included) and {b} on the backend (request/response logs attached).", findings.len()));
                }
                l.para(&text, 10.5, Font::Regular, INK);
                l.y += 10.0;
                let sev: Vec<(String, &str, Rgb)> = [Severity::Critical, Severity::High, Severity::Medium, Severity::Low]
                    .iter()
                    .map(|s| (findings.iter().filter(|f| f.severity == *s).count().to_string(), s.as_str(), sev_color(*s)))
                    .collect();
                stat_row(&mut l, &sev);
                if !findings.is_empty() {
                    l.y += 6.0;
                    table(
                        &mut l,
                        &["ID", "Severity", "Owner", "Issue"],
                        &[52.0, 62.0, 62.0, 0.0],
                        &findings
                            .iter()
                            .map(|f| vec![f.id.clone(), f.severity.as_str().into(), f.owner.as_str().into(), f.title.clone()])
                            .collect::<Vec<_>>(),
                    );
                }
                if let Some(c) = crate::compare::load(input.run_dir) {
                    l.heading("Changes since the last run");
                    l.para(&t(&c.headline()), 10.5, Font::Regular, INK);
                    let mut rows: Vec<Vec<String>> = vec![];
                    for s in &c.now_failing {
                        rows.push(vec![
                            "Broken".into(),
                            t(&format!("{}{}", s.action, s.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default())),
                        ]);
                    }
                    for f in &c.new_findings {
                        rows.push(vec!["New issue".into(), t(&format!("{} {}", f.id, f.title))]);
                    }
                    for f in &c.fixed_findings {
                        rows.push(vec!["Fixed".into(), t(&f.title)]);
                    }
                    for s in &c.now_passing {
                        rows.push(vec!["Passing again".into(), t(&s.action)]);
                    }
                    for s in &c.screens {
                        let mut d = format!("after {}", s.after_step);
                        if !s.added.is_empty() {
                            d.push_str(&format!("; new: {}", s.added.join(", ")));
                        }
                        if !s.removed.is_empty() {
                            d.push_str(&format!("; gone: {}", s.removed.join(", ")));
                        }
                        rows.push(vec!["Screen".into(), t(&d)]);
                    }
                    for a in &c.api {
                        rows.push(vec![format!("API {}", a.kind), t(&format!("{}: {}", a.endpoint, a.detail))]);
                    }
                    for s in &c.slower {
                        rows.push(vec!["Slower".into(), t(&format!("{}: {} ms -> {} ms", s.what, s.before_ms, s.after_ms))]);
                    }
                    if let Some((a, b)) = c.memory_mb {
                        rows.push(vec!["Memory".into(), format!("{a:.0} MB -> {b:.0} MB")]);
                    }
                    if !rows.is_empty() {
                        l.y += 6.0;
                        table(&mut l, &["Change", "Detail"], &[90.0, 0.0], &rows);
                    }
                }
            }
            "environment" => {
                l.heading("Test environment");
                let mut rows = vec![
                    ("Platform".to_string(), format!("{} ({})", data.meta.platform, data.meta.os_version)),
                    ("Device".into(), format!("{} — {}", data.meta.device, data.meta.device_id)),
                    ("Application".into(), data.meta.app_id.clone()),
                    ("Mode".into(), data.meta.mode.clone()),
                    ("Flows".into(), if data.meta.flows.is_empty() { "-".into() } else { data.meta.flows.join(", ") }),
                    ("API capture".into(), data.meta.network_capture.clone()),
                    ("Started".into(), data.meta.started_at.clone()),
                    ("Duration".into(), format!("{:.1} s", data.meta.duration_ms as f64 / 1000.0)),
                    ("Tool".into(), format!("graphene {}", data.meta.tool_version)),
                ];
                for n in &data.meta.notes {
                    rows.push(("Note".into(), n.clone()));
                }
                l.kv(&rows);
            }
            "custom" => {
                for cs in &pc.custom_sections {
                    l.heading(&t(&cs.title));
                    l.para(&t(&cs.body), 10.0, Font::Regular, INK);
                }
            }
            "test_steps" => {
                l.heading("Test steps");
                if pc.step_screenshots {
                    for s in &steps {
                        let has = s.screenshot.is_some();
                        l.ensure(if has { 250.0 } else { 40.0 });
                        let top = l.y;
                        let text_w = if has { l.width() * 0.6 } else { l.width() };
                        let (label, color) = step_status(s.status);
                        l.badge(MARGIN, l.y, label, color);
                        let meta = fit(
                            &format!(
                                "#{} · {} ms{}",
                                s.index,
                                s.duration_ms,
                                s.flow.as_ref().map(|f| format!(" · {f}")).unwrap_or_default()
                            ),
                            9.0,
                            Font::Regular,
                            text_w - 66.0,
                        );
                        l.pdf.text(MARGIN + 62.0, l.y + 10.0, 9.0, Font::Regular, MUTED, &meta);
                        l.y += 18.0;
                        l.para_at(MARGIN, text_w, &s.action, 10.5, Font::Bold, INK);
                        if let Some(e) = &s.error {
                            l.para_at(MARGIN, text_w, e, 9.0, Font::Regular, RED);
                        }
                        if !s.findings.is_empty() {
                            l.para_at(MARGIN, text_w, &format!("Findings: {}", s.findings.join(", ")), 9.0, Font::Regular, ORANGE);
                        }
                        let mut bottom = l.y;
                        if let Some(shot) = &s.screenshot {
                            let dh = l.place_image(shot, MARGIN + l.width() * 0.64, top, l.width() * 0.36, 230.0);
                            bottom = bottom.max(top + dh);
                        }
                        l.y = bottom + 10.0;
                        l.pdf.line(MARGIN, l.y, MARGIN + l.width(), l.y, RULE, 0.5);
                        l.y += 8.0;
                    }
                } else {
                    let rows: Vec<Vec<String>> = steps
                        .iter()
                        .map(|s| {
                            let mut a = s.action.clone();
                            if let Some(e) = &s.error {
                                a.push_str(&format!("\n{}", util::truncate(e, 200)));
                            }
                            vec![
                                s.index.to_string(),
                                a,
                                step_status(s.status).0.to_string(),
                                format!("{} ms", s.duration_ms),
                                s.findings.join(", "),
                            ]
                        })
                        .collect();
                    table(&mut l, &["#", "Step", "Result", "Time", "Findings"], &[28.0, 0.0, 56.0, 56.0, 70.0], &rows);
                }
            }
            "findings" => {
                l.heading("Findings");
                if findings.is_empty() {
                    l.para("No issues found.", 10.5, Font::Regular, GREEN);
                }
                for f in &findings {
                    render_finding(&mut l, f, pc);
                }
            }
            "backend_issues" => {
                let be: Vec<&&Finding> = findings.iter().filter(|f| f.owner == Owner::Backend).collect();
                if be.is_empty() {
                    continue;
                }
                l.heading("Backend issues — for the API team");
                l.para("These failures originate on the server side. Full request/response logs and a curl reproduction are saved in the run folder (sensitive headers redacted).", 9.5, Font::Regular, MUTED);
                l.y += 6.0;
                for f in be {
                    l.subheading(&format!("{} · {}", f.id, f.title), ORANGE);
                    if let Some(b) = &f.backend {
                        l.kv(&[
                            ("Endpoint".into(), format!("{} {}", b.method, b.url)),
                            ("Status".into(), if b.status == 0 { "no response".into() } else { b.status.to_string() }),
                            ("Duration".into(), format!("{} ms", b.duration_ms)),
                            ("Logs".into(), format!("{}  ·  {}  ·  {}", b.request_file, b.response_file, b.curl_file)),
                        ]);
                        l.para("Request", 9.0, Font::Bold, MUTED);
                        l.code(&b.request_excerpt, pc.max_log_chars);
                        l.para("Response", 9.0, Font::Bold, MUTED);
                        l.code(&b.response_excerpt, pc.max_log_chars);
                    } else {
                        l.para(&f.description, 9.5, Font::Regular, INK);
                    }
                    l.y += 8.0;
                }
            }
            "fix_prompts" => {
                let fp: Vec<&&Finding> = findings.iter().filter(|f| f.fix_prompt.is_some()).collect();
                if fp.is_empty() {
                    continue;
                }
                l.heading("Fix prompts (paste into your AI coding agent)");
                for f in fp {
                    l.subheading(&format!("{} · {}", f.id, f.title), INK);
                    l.code(f.fix_prompt.as_deref().unwrap_or(""), 6000);
                }
            }
            "screenshots" => {
                let shots: Vec<(String, String)> =
                    steps.iter().filter_map(|s| s.screenshot.clone().map(|p| (p, format!("#{} {}", s.index, s.action)))).collect();
                if shots.is_empty() {
                    continue;
                }
                l.heading("Screenshot evidence");
                let per = pc.screenshots_per_row.clamp(1, 6) as f32;
                let gap = 10.0;
                let cw = (l.width() - gap * (per - 1.0)) / per;
                let ch = cw * 2.0;
                for row in shots.chunks(per as usize) {
                    l.ensure(ch + 34.0);
                    let top = l.y;
                    let mut max_h: f32 = 0.0;
                    for (i, (p, cap)) in row.iter().enumerate() {
                        let x = MARGIN + i as f32 * (cw + gap);
                        let dh = l.place_image(p, x, top, cw, ch);
                        max_h = max_h.max(dh);
                        let lines = pdf::wrap(cap, 7.5, Font::Regular, cw);
                        for (j, line) in lines.iter().take(2).enumerate() {
                            l.pdf.text(x, top + dh + 10.0 + j as f32 * 9.0, 7.5, Font::Regular, MUTED, line);
                        }
                    }
                    l.y = top + max_h + 30.0;
                }
            }
            "sign_off" => {
                if pc.sign_off.is_empty() {
                    continue;
                }
                l.heading("Sign-off");
                for s in &pc.sign_off {
                    l.ensure(40.0);
                    l.y += 24.0;
                    l.pdf.text(MARGIN, l.y, 10.0, Font::Bold, MUTED, s);
                    l.pdf.line(MARGIN + 120.0, l.y + 2.0, MARGIN + 380.0, l.y + 2.0, MUTED, 0.6);
                    l.y += 10.0;
                }
            }
            other => eprintln!("graphene: unknown report section `{other}` ignored"),
        }
    }

    // Footer with page numbers.
    let n = l.pdf.page_count();
    let footer = t(&pc.footer);
    let (w, h) = (l.pdf.w, l.pdf.h);
    for i in 0..n {
        let mut p = l.pdf.select_page(i);
        p.text(MARGIN, h - 26.0, 8.0, Font::Regular, MUTED, &footer);
        let pg = format!("Page {} of {n}", i + 1);
        p.text(w - MARGIN - pdf::text_width(&pg, 8.0, Font::Regular), h - 26.0, 8.0, Font::Regular, MUTED, &pg);
    }

    let file = out.map(Path::to_path_buf).unwrap_or_else(|| {
        let name = t(&pc.filename);
        let stem = name.trim_end_matches(".pdf");
        input.run_dir.join(format!("{}.pdf", util::slug(stem)))
    });
    let bytes = l.pdf.finish(&t(&pc.title));
    std::fs::write(&file, bytes).with_context(|| format!("writing {}", file.display()))?;
    Ok(file)
}

/// Shorten text with an ellipsis so it fits `w`.
fn fit(s: &str, size: f32, font: Font, w: f32) -> String {
    if pdf::text_width(s, size, font) <= w {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while !chars.is_empty() && pdf::text_width(&format!("{}…", chars.iter().collect::<String>()), size, font) > w {
        chars.pop();
    }
    format!("{}…", chars.iter().collect::<String>().trim_end())
}

fn step_status(s: StepStatus) -> (&'static str, Rgb) {
    match s {
        StepStatus::Passed => ("PASSED", GREEN),
        StepStatus::Failed => ("FAILED", RED),
        StepStatus::Skipped => ("SKIPPED", MUTED),
    }
}

fn stat_row(l: &mut Layout, items: &[(String, &str, Rgb)]) {
    l.ensure(70.0);
    let n = items.len() as f32;
    let gap = 10.0;
    let w = (l.width() - gap * (n - 1.0)) / n;
    for (i, (num, label, color)) in items.iter().enumerate() {
        let x = MARGIN + i as f32 * (w + gap);
        l.pdf.rect(x, l.y, w, 58.0, Some((0.975, 0.977, 0.985)), Some((RULE, 0.6)));
        l.pdf.rect(x, l.y, 3.0, 58.0, Some(*color), None);
        l.pdf.text(x + 12.0, l.y + 30.0, 22.0, Font::Bold, *color, num);
        l.pdf.text(x + 12.0, l.y + 47.0, 8.5, Font::Regular, MUTED, label);
    }
    l.y += 70.0;
}

/// Simple table; a width of 0 means "take the remaining space".
fn table(l: &mut Layout, headers: &[&str], widths: &[f32], rows: &[Vec<String>]) {
    let total = l.width();
    let fixed: f32 = widths.iter().sum();
    let flex = widths.iter().filter(|w| **w == 0.0).count().max(1) as f32;
    let ws: Vec<f32> = widths.iter().map(|w| if *w == 0.0 { (total - fixed) / flex } else { *w }).collect();
    let header = |l: &mut Layout| {
        l.pdf.rect(MARGIN, l.y, total, 18.0, Some(l.primary), None);
        let mut x = MARGIN;
        for (h, w) in headers.iter().zip(&ws) {
            l.pdf.text(x + 5.0, l.y + 12.5, 8.5, Font::Bold, (1.0, 1.0, 1.0), h);
            x += w;
        }
        l.y += 18.0;
    };
    l.ensure(40.0);
    header(l);
    for (ri, r) in rows.iter().enumerate() {
        let cells: Vec<Vec<String>> = r.iter().zip(&ws).map(|(c, w)| pdf::wrap(c, 8.5, Font::Regular, w - 10.0)).collect();
        let lines = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let rh = lines as f32 * 11.0 + 8.0;
        if l.y + rh > l.pdf.h - BOTTOM {
            l.new_page();
            header(l);
        }
        if ri % 2 == 1 {
            l.pdf.rect(MARGIN, l.y, total, rh, Some((0.975, 0.977, 0.985)), None);
        }
        let mut x = MARGIN;
        for (ci, (cell, w)) in cells.iter().zip(&ws).enumerate() {
            let color = match r[ci].as_str() {
                "FAILED" | "critical" => RED,
                "PASSED" => GREEN,
                "high" | "backend" => ORANGE,
                _ => INK,
            };
            for (li, line) in cell.iter().enumerate() {
                l.pdf.text(x + 5.0, l.y + 13.0 + li as f32 * 11.0, 8.5, if ci == 0 { Font::Bold } else { Font::Regular }, color, line);
            }
            x += w;
        }
        l.y += rh;
        l.pdf.line(MARGIN, l.y, MARGIN + total, l.y, RULE, 0.4);
    }
    l.y += 8.0;
}

fn render_finding(l: &mut Layout, f: &Finding, pc: &PdfConfig) {
    l.ensure(90.0);
    let top = l.y;
    let start_page = l.pdf.page_count();
    let color = sev_color(f.severity);
    let mut x = MARGIN + 10.0;
    x += l.badge(x, l.y, &f.severity.as_str().to_uppercase(), color) + 4.0;
    x += l.badge(x, l.y, &f.category.as_str().to_uppercase(), MUTED) + 4.0;
    let owner_color = match f.owner {
        Owner::Backend => ORANGE,
        Owner::Client => l.primary,
        Owner::Unknown => MUTED,
    };
    l.badge(x, l.y, &format!("{} ISSUE", f.owner.as_str().to_uppercase()), owner_color);
    l.y += 18.0;
    for line in pdf::wrap(&format!("{} · {}", f.id, f.title), 11.5, Font::Bold, l.width() - 10.0) {
        l.ensure(15.0);
        l.pdf.text(MARGIN + 10.0, l.y + 11.5, 11.5, Font::Bold, INK, &line);
        l.y += 15.0;
    }
    l.y += 2.0;
    let indent = MARGIN + 10.0;
    let iw = l.width() - 10.0;
    for field in &pc.finding_fields {
        match field.as_str() {
            "description" => l.para_at(indent, iw, &f.description, 9.5, Font::Regular, INK),
            "steps" if !f.repro.is_empty() => {
                l.para_at(indent, iw, "Steps to reproduce", 9.0, Font::Bold, MUTED);
                for (i, s) in f.repro.iter().enumerate() {
                    l.para_at(indent + 8.0, iw - 8.0, &format!("{}. {s}", i + 1), 9.0, Font::Regular, INK);
                }
            }
            "screen" => {
                if let Some(s) = &f.screen {
                    l.para_at(indent, iw, &format!("Screen: {s}"), 9.0, Font::Regular, MUTED);
                }
                if let Some(e) = &f.element {
                    l.para_at(indent, iw, &format!("Element: {e}"), 9.0, Font::Regular, MUTED);
                }
            }
            "evidence" => {
                if let Some(shot) = f.evidence.iter().find(|e| e.ends_with(".jpg") || e.ends_with(".png")) {
                    l.ensure(230.0);
                    let dh = l.place_image(shot, indent, l.y + 4.0, 160.0, 220.0);
                    l.y += dh + 8.0;
                }
                let others: Vec<&String> = f.evidence.iter().filter(|e| !(e.ends_with(".jpg") || e.ends_with(".png"))).collect();
                if !others.is_empty() {
                    l.para_at(
                        indent,
                        iw,
                        &format!("Files: {}", others.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")),
                        8.5,
                        Font::Regular,
                        MUTED,
                    );
                }
            }
            "backend" => {
                if let Some(b) = &f.backend {
                    l.para_at(
                        indent,
                        iw,
                        &format!(
                            "API: {} {} -> {} ({} ms)",
                            b.method,
                            b.url,
                            if b.status == 0 { "no response".to_string() } else { b.status.to_string() },
                            b.duration_ms
                        ),
                        9.0,
                        Font::Bold,
                        ORANGE,
                    );
                    if f.owner == Owner::Backend {
                        l.para_at(
                            indent,
                            iw,
                            &format!("Request/response logs: {} · {}", b.request_file, b.response_file),
                            8.5,
                            Font::Regular,
                            MUTED,
                        );
                    }
                }
            }
            "stack_trace" => {
                if let Some(st) = &f.stack_trace {
                    l.code(st, pc.max_log_chars);
                }
            }
            "fix_prompt" => {
                if let Some(p) = &f.fix_prompt {
                    l.para_at(indent, iw, "Suggested fix prompt", 9.0, Font::Bold, l.primary);
                    l.code(p, pc.max_log_chars.max(1500));
                }
            }
            "id" | "severity" | "category" | "owner" | "title" | "steps" => {}
            other => eprintln!("graphene: unknown finding field `{other}`"),
        }
    }
    // Severity bar on the left (only on the starting page segment).
    let bar_top = if l.pdf.page_count() == start_page { top } else { TOP };
    let end = l.y.min(l.pdf.h - BOTTOM);
    if end > bar_top {
        l.pdf.rect(MARGIN, bar_top, 3.0, (end - bar_top).max(16.0), Some(color), None);
    }
    l.y += 12.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_doc() {
        let md = "# Checkout — Release Notes\n\nVersion 2.4 adds Apple Pay.\n\n## What's new\n- **Pay** with Apple Pay\n  - from the cart\n\n## Known issues\nNone.\n";
        let (title, sections) = parse_doc(md);
        assert_eq!(title.as_deref(), Some("Checkout — Release Notes"));
        let heads: Vec<&str> = sections.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(heads, ["Overview", "What's new", "Known issues"]);
        assert_eq!(sections[1].1, "• Pay with Apple Pay\n\u{a0}\u{a0}\u{a0}\u{a0}– from the cart");
    }

    #[test]
    fn doc_overrides_report_layout() {
        let cfg = Config::default();
        let doc = DocOptions { markdown: Some("# Release Notes\n## Highlights\nFaster."), ..Default::default() };
        let pc = with_doc(&cfg, &doc).report.pdf;
        assert_eq!(pc.title, "Release Notes");
        assert_eq!(pc.sections, DOC_SECTIONS);
        assert_eq!(pc.custom_sections[0].title, "Highlights");
        assert_eq!(pc.filename, "Release Notes.pdf");

        let pc = with_doc(&cfg, &DocOptions { sections: Some(vec!["cover".into()]), ..Default::default() }).report.pdf;
        assert_eq!(pc.sections, ["cover"]);
        assert_eq!(pc.title, cfg.report.pdf.title, "no doc keeps the configured report");
    }
}
