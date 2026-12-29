//! PDF report built from a run folder and `report.pdf` in the config.
//! Section order, fields, branding and text all come from config.

pub(crate) mod brand;
pub mod pdf;

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::{Config, PdfConfig};
use crate::findings::{Finding, Owner, Severity};
use crate::session::{FlowRun, RunData, StepRecord, StepStatus};
use crate::ui::plain_step;
use crate::util;
use brand::{INK, MUTED, PANEL, RULE, WHITE};
use pdf::{Font, Pdf, Place, Rgb};

pub use brand::BLACK;

const MARGIN: f32 = 44.0;
const TOP: f32 = 50.0;
const BOTTOM: f32 = 56.0;
/// The width of the page number in the list of tests.
const PAGE_W: f32 = 36.0;
const GREEN: Rgb = (0.09, 0.6, 0.33);
const RED: Rgb = (0.86, 0.15, 0.15);
const ORANGE: Rgb = (0.92, 0.45, 0.1);

fn sev_color(s: Severity) -> Rgb {
    match s {
        Severity::Critical => (0.75, 0.1, 0.1),
        Severity::High => ORANGE,
        Severity::Medium => (0.85, 0.62, 0.0),
        Severity::Low => MUTED,
        Severity::Info => (0.62, 0.62, 0.65),
    }
}

fn parse_hex(s: &str) -> Rgb {
    let h = s.trim_start_matches('#');
    if h.len() != 6 {
        return parse_hex(BLACK);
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
    /// Where each test's part starts, and each finding is described: what the tables in the summary lead to.
    tests: HashMap<usize, Place>,
    findings: HashMap<String, Place>,
    /// The places of the summary's tables that lead there.
    to_tests: Vec<(usize, RowAt)>,
    to_findings: Vec<(String, RowAt)>,
}

/// Where a row of a table is: page, top, height.
type RowAt = (usize, f32, f32);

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

    fn here(&self) -> Place {
        (self.pdf.page_count().saturating_sub(1), self.y)
    }

    fn heading(&mut self, s: &str) {
        self.ensure(100.0);
        if self.y > TOP {
            self.space(14.0);
        }
        self.pdf.bookmark(s, false, self.y);
        self.pdf.text(MARGIN, self.y + 16.0, 16.0, Font::Bold, self.primary, s);
        self.y += 24.0;
        self.pdf.line(MARGIN, self.y, MARGIN + self.width(), self.y, RULE, 1.0);
        self.pdf.rect(MARGIN, self.y - 1.0, 36.0, 2.0, Some(self.primary), None);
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
        self.pdf.text(x + 5.0, top + 9.5, 8.0, Font::Bold, brand::on(color), text);
        w
    }

    fn code(&mut self, text: &str, max_chars: usize) {
        self.code_at(MARGIN, self.width(), text, max_chars);
    }

    fn code_at(&mut self, x: f32, w: f32, text: &str, max_chars: usize) {
        let text = util::truncate(text, max_chars);
        let size = 7.5;
        let lh = 9.6;
        let lines = pdf::wrap(&text, size, Font::Mono, w - 16.0);
        let mut i = 0;
        while i < lines.len() {
            self.ensure(lh * 2.0 + 8.0);
            let room = ((self.pdf.h - BOTTOM - self.y - 8.0) / lh).floor().max(1.0) as usize;
            let chunk = &lines[i..(i + room).min(lines.len())];
            let h = chunk.len() as f32 * lh + 8.0;
            self.pdf.rect(x, self.y, w, h, Some(PANEL), Some((RULE, 0.5)));
            for (j, l) in chunk.iter().enumerate() {
                self.pdf.text(x + 8.0, self.y + 4.0 + size + j as f32 * lh, size, Font::Mono, INK, l);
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

    /// The size an image gets within a box.
    fn fitted(&mut self, rel: &str, max_w: f32, max_h: f32) -> (f32, f32) {
        let Some((_, w, h)) = self.image(rel) else { return (0.0, 0.0) };
        let s = (max_w / w as f32).min(max_h / h as f32);
        (w as f32 * s, h as f32 * s)
    }

    /// A framed remark with a title.
    fn note(&mut self, title: &str, text: &str, color: Rgb) {
        let lines = pdf::wrap(text, 9.0, Font::Regular, self.width() - 24.0);
        let h = 26.0 + lines.len() as f32 * 12.4;
        self.ensure(h + 10.0);
        self.y += 4.0;
        self.pdf.rect(MARGIN, self.y, self.width(), h, Some(brand::mix(WHITE, color, 0.06)), None);
        self.pdf.rect(MARGIN, self.y, 3.0, h, Some(color), None);
        self.pdf.text(MARGIN + 14.0, self.y + 15.0, 9.0, Font::Bold, color, title);
        for (i, line) in lines.iter().enumerate() {
            self.pdf.text(MARGIN + 14.0, self.y + 28.0 + i as f32 * 12.4, 9.0, Font::Regular, INK, line);
        }
        self.y += h + 8.0;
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
    // (A verification is about an issue of another run: that run, with its numbers, is the one people go on with.)
    let tests = runs.iter().position(|d| {
        let mode = std::fs::read(d.join("run.json")).ok().and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok());
        mode.is_some_and(|m| m["meta"]["mode"] != "verify")
    });
    Ok(runs.remove(tests.unwrap_or(0)))
}

/// One test of the run: a flow (one run of it), with what it did and found.
struct Part<'a> {
    name: String,
    feature: Option<String>,
    run: Option<&'a FlowRun>,
    steps: Vec<&'a StepRecord>,
    findings: Vec<&'a Finding>,
    /// Serious issues of this test that are described with another device's.
    elsewhere: Vec<String>,
    /// PASSED, FAILED, SKIPPED, or FLAKY for an attempt that failed before the flow passed.
    result: &'static str,
}

impl Part<'_> {
    /// A run step's number within this test.
    fn number(&self, step: usize) -> Option<usize> {
        self.steps.iter().position(|s| s.index == step).map(|i| i + 1)
    }

    fn duration_ms(&self) -> u64 {
        self.run.map(|r| r.duration_ms).unwrap_or_else(|| self.steps.iter().map(|s| s.duration_ms).sum())
    }

    /// The name, with the variant, device or attempt when there are several of it.
    fn title(&self, several_devices: bool) -> String {
        let mut t = self.name.clone();
        if let Some(r) = self.run {
            for extra in [(!r.variant.is_empty()).then_some(&r.variant), several_devices.then_some(&r.device)].into_iter().flatten() {
                if !extra.is_empty() && !t.contains(extra.as_str()) {
                    t.push_str(&format!(" · {extra}"));
                }
            }
            if r.attempt > 1 {
                t.push_str(" · run again");
            }
        }
        t
    }
}

/// The run's steps and findings by test, in the order they ran, and the findings that belong to none of them.
fn parts<'a>(data: &'a RunData, steps: &[&'a StepRecord], findings: &[&'a Finding]) -> (Vec<Part<'a>>, Vec<&'a Finding>) {
    let part = |name: String, run: Option<&'a FlowRun>, steps: Vec<&'a StepRecord>| {
        let failed = steps.iter().any(|s| s.status == StepStatus::Failed);
        let flaky = |r: &FlowRun| r.attempt <= 1 && data.meta.flaky.iter().any(|f| f.file == r.file && f.failed_on == r.device);
        let result = match run {
            Some(r) if !r.passed && !failed && flaky(r) => "FLAKY",
            Some(r) if !r.passed => "FAILED",
            None if failed => "FAILED",
            None if steps.iter().any(|s| data.serious_in(s.index, s.index) > 0) => "FAILED",
            _ if !steps.is_empty() && steps.iter().all(|s| s.status == StepStatus::Skipped) => "SKIPPED",
            _ => "PASSED",
        };
        Part { name, feature: steps.iter().find_map(|s| s.feature.clone()), run, steps, findings: vec![], elsewhere: vec![], result }
    };
    let mut out: Vec<Part> = vec![];
    let mut own: std::collections::HashSet<usize> = Default::default();
    for r in &data.meta.flow_runs {
        let of: Vec<&StepRecord> = steps.iter().filter(|s| (r.first_step..=r.last_step).contains(&s.index)).copied().collect();
        if of.is_empty() {
            continue;
        }
        own.extend(of.iter().map(|s| s.index));
        out.push(part(r.name.clone(), Some(r), of));
    }
    // Steps that are not from a flow file (a scenario, an exploration), or were recorded without their flow.
    let rest: Vec<&StepRecord> = steps.iter().filter(|s| !own.contains(&s.index)).copied().collect();
    for of in rest.chunk_by(|a, b| a.flow == b.flow) {
        let name = of[0].flow.clone().unwrap_or_else(|| data.meta.name.clone());
        out.push(part(name, None, of.to_vec()));
    }
    out.sort_by_key(|p| p.steps.first().map(|s| s.index));
    let mut other = vec![];
    // (What another device saw first is told in full there, and is why this one failed all the same.)
    for p in &mut out {
        let also = findings.iter().filter(|f| f.severity <= Severity::High && f.seen_at.iter().any(|s| p.number(*s).is_some()));
        p.elsewhere = also.map(|f| f.id.clone()).collect();
    }
    for f in findings {
        let at = f.step.and_then(|n| out.iter().position(|p| p.number(n).is_some()));
        match at.or_else(|| out.iter().position(|p| f.step.is_none() && f.flow.as_ref() == Some(&p.name))) {
            Some(i) => out[i].findings.push(f),
            None => other.push(*f),
        }
    }
    (out, other)
}

/// What the report is about: the feature asked for, the one test, what a set of tests has in common, or the project.
fn subject(data: &RunData, feature: Option<&str>, parts: &[Part]) -> String {
    if let Some(f) = feature.map(str::to_string).or_else(|| data.meta.feature.clone()) {
        return f;
    }
    let files: std::collections::HashSet<&str> = data.meta.flow_runs.iter().map(|r| r.file.as_str()).collect();
    if files.len() < 2 {
        // (One test: by the name written in it, unless the run was given a name of its own.)
        let file = data.meta.flow_runs.first().and_then(|r| Path::new(&r.file).file_stem()).map(|s| s.to_string_lossy().into_owned());
        let written = parts.first().filter(|_| file.as_deref() == Some(data.meta.name.as_str())).map(|p| p.name.clone());
        return written.unwrap_or_else(|| data.meta.name.clone());
    }
    let name = &data.meta.name;
    // (Runs of several flows were once named after the first one.)
    let first = data.meta.flow_runs.first().and_then(|r| Path::new(&r.file).file_stem()).is_some_and(|s| s.to_string_lossy() == *name);
    let counted = name.strip_suffix("-tests").is_some_and(|n| n.parse::<usize>().is_ok());
    if !first && !counted && name != crate::flow::ALL_TESTS {
        return name.clone();
    }
    let common = parts.first().and_then(|p| p.feature.clone());
    common.filter(|f| parts.iter().all(|p| p.feature.as_ref() == Some(f))).unwrap_or_else(|| data.meta.project.clone())
}

fn result_color(result: &str) -> Rgb {
    match result {
        "PASSED" => GREEN,
        "FAILED" => RED,
        "SKIPPED" => MUTED,
        _ => ORANGE,
    }
}

/// "29 Dec 2026, 15:02", where the run was.
fn when(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map_or(at.to_string(), |t| t.format("%-d %b %Y, %H:%M").to_string())
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn took(ms: u64) -> String {
    match ms {
        0..1000 => format!("{ms} ms"),
        1000..60_000 => format!("{:.1} s", ms as f64 / 1000.0),
        _ => format!("{} min {} s", ms / 60_000, ms % 60_000 / 1000),
    }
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

    let (parts, other) = parts(data, &steps, &findings);
    let several = parts.len() > 1;
    let several_devices = data.meta.flow_runs.iter().any(|r| r.device != data.meta.flow_runs[0].device);
    let feature = subject(data, input.feature, &parts);
    let date = data.meta.started_at.split('T').next().unwrap_or("").to_string();
    let started = when(&data.meta.started_at);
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
        tests: HashMap::new(),
        findings: HashMap::new(),
        to_tests: vec![],
        to_findings: vec![],
    };
    // (A flaky attempt is not a test more: the one that passed is counted.)
    let count = |result: &str| parts.iter().filter(|p| p.result == result).count();
    let total = parts.len() - count("FLAKY");
    let mut areas: Vec<&str> = parts.iter().filter_map(|p| p.feature.as_deref()).collect();
    areas.sort();
    areas.dedup();

    for section in &pc.sections {
        match section.as_str() {
            "cover" => {
                l.new_page();
                let band = l.pdf.h * 0.4;
                let (back, ink) = (l.primary, brand::on(l.primary));
                l.pdf.rect(0.0, 0.0, l.pdf.w, band, Some(back), None);
                let page_w = l.pdf.w;
                brand::lattice(&mut l.pdf, page_w, band, back);
                let own_logo = pc.logo.as_ref().and_then(|p| crate::evidence::to_jpeg(&cfg.resolve(p), 600, 90).ok());
                // graphene's logo, or the team's own.
                let mut y = 48.0;
                if let Some((jpeg, w, h)) = own_logo {
                    let idx = l.pdf.add_jpeg(jpeg, w, h);
                    let s = (150.0 / w as f32).min(56.0 / h as f32);
                    l.pdf.image(idx, MARGIN, y, w as f32 * s, h as f32 * s);
                    y += h as f32 * s + 22.0;
                } else if pc.company.is_none() {
                    brand::logo(&mut l.pdf, MARGIN, y, 40.0, ink, back);
                } else {
                    y += 12.0;
                }
                if let Some(c) = &pc.company {
                    l.pdf.text(MARGIN, y, 11.0, Font::Bold, ink, &c.to_uppercase());
                }
                let lines = pdf::wrap(&t(&pc.title), 30.0, Font::Bold, l.pdf.w - 2.0 * MARGIN);
                let mut y = band - 52.0 - 36.0 * (lines.len() - 1) as f32;
                for line in lines {
                    l.pdf.text(MARGIN, y, 30.0, Font::Bold, ink, &line);
                    y += 36.0;
                }
                let sub = pc.subtitle.as_deref().map(t).unwrap_or_else(|| {
                    let tests = if several { format!("{} · ", plural(total, "test")) } else { String::new() };
                    format!("{tests}{} · {} · {date}", data.meta.device, data.meta.os_version)
                });
                l.pdf.text(MARGIN, y - 10.0, 12.0, Font::Regular, brand::mix(back, ink, 0.72), &fit(&sub, 12.0, Font::Regular, l.width()));
                l.y = band + 36.0;
                l.badge(MARGIN, l.y, status, status_color);
                l.y += 30.0;
                let unable: Vec<String> = data.meta.not_started.iter().map(|t| t.name.clone()).collect();
                let unable = (!unable.is_empty()).then(|| format!("Could not be run: {}.", unable.join(", ")));
                for line in data.why().into_iter().chain(unable) {
                    l.para(&line, 10.0, Font::Regular, INK);
                    l.y += 6.0;
                }
                let mut rows = vec![
                    ("Project".to_string(), data.meta.project.clone()),
                    if several {
                        let areas = if areas.len() > 1 { format!(" of {}", plural(areas.len(), "feature")) } else { String::new() };
                        ("Tested".into(), format!("{}{areas}", plural(total, "test")))
                    } else {
                        ("Feature".into(), parts.first().and_then(|p| p.feature.clone()).unwrap_or_else(|| feature.clone()))
                    },
                    ("Platform".into(), format!("{} · {}", data.meta.platform, data.meta.os_version)),
                    ("Device".into(), format!("{} ({})", data.meta.device, data.meta.device_id)),
                    (
                        "App".into(),
                        format!("{}{}", data.meta.app_id, data.meta.app_version.as_ref().map(|v| format!(" v{v}")).unwrap_or_default()),
                    ),
                    ("Date".into(), started.clone()),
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
                        if several {
                            (count("PASSED").to_string(), "tests passed", GREEN)
                        } else {
                            (format!("{passed}"), "steps passed", GREEN)
                        },
                        if several {
                            (count("FAILED").to_string(), "tests failed", if count("FAILED") > 0 { RED } else { MUTED })
                        } else {
                            (format!("{failed}"), "steps failed", if failed > 0 { RED } else { MUTED })
                        },
                        (format!("{}", findings.len()), "issues found", if findings.is_empty() { GREEN } else { ORANGE }),
                        (format!("{}", findings.iter().filter(|f| f.owner == Owner::Backend).count()), "server issues", INK),
                    ],
                );
            }
            "summary" => {
                l.heading("Summary");
                let mut text = String::new();
                if several {
                    let skipped = count("SKIPPED");
                    text = format!(
                        "{} were run: {} passed, {} failed{}. ",
                        plural(total, "test"),
                        count("PASSED"),
                        count("FAILED"),
                        if skipped > 0 { format!(", {skipped} skipped") } else { String::new() }
                    );
                    if count("FLAKY") > 0 {
                        text.push_str(&format!("{} failed once and passed when run again. ", count("FLAKY")));
                    }
                }
                text.push_str(&format!(
                    "{} steps were executed for {}: {} passed, {} failed{}. ",
                    steps.len(),
                    feature,
                    passed,
                    failed,
                    if skipped > 0 { format!(", {skipped} skipped") } else { String::new() }
                ));
                if findings.is_empty() {
                    text.push_str("No issues were detected.");
                } else {
                    let c = findings.iter().filter(|f| f.owner == Owner::Client).count();
                    let b = findings.iter().filter(|f| f.owner == Owner::Backend).count();
                    let unclear = findings.len() - c - b;
                    let mut of = vec![];
                    if c > 0 {
                        of.push(format!("{c} in the app (with fix prompts)"));
                    }
                    if b > 0 {
                        of.push(format!("{b} on the server (request and response attached)"));
                    }
                    if unclear > 0 {
                        of.push(format!("{unclear} unclear (the test or the app: check the test first)"));
                    }
                    let were = if findings.len() == 1 { "was" } else { "were" };
                    text.push_str(&format!("{} {were} found: {}.", plural(findings.len(), "issue"), of.join(", ")));
                }
                l.para(&text, 10.5, Font::Regular, INK);
                l.y += 10.0;
                let sev: Vec<(String, &str, Rgb)> = [Severity::Critical, Severity::High, Severity::Medium, Severity::Low]
                    .iter()
                    .map(|s| (findings.iter().filter(|f| f.severity == *s).count().to_string(), s.as_str(), sev_color(*s)))
                    .collect();
                stat_row(&mut l, &sev);
                if several {
                    l.y += 6.0;
                    l.subheading("Tests", INK);
                    let rows: Vec<Vec<String>> = parts
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            vec![
                                (i + 1).to_string(),
                                p.title(several_devices),
                                p.feature.clone().unwrap_or_default(),
                                p.result.into(),
                                if p.findings.is_empty() { "-".into() } else { p.findings.len().to_string() },
                                took(p.duration_ms()),
                                String::new(),
                            ]
                        })
                        .collect();
                    // (The page is known when the tests have been laid out.)
                    let paged = if pc.sections.iter().any(|s| s == "flows") { "Page" } else { "" };
                    let at = table(
                        &mut l,
                        &["#", "Test", "Feature", "Result", "Issues", "Time", paged],
                        &[26.0, 0.0, 88.0, 54.0, 42.0, 62.0, PAGE_W],
                        &rows,
                    );
                    l.to_tests = at.into_iter().enumerate().collect();
                }
                if !findings.is_empty() {
                    l.y += 6.0;
                    if several {
                        l.subheading("Issues", INK);
                    }
                    let of = |f: &Finding| parts.iter().position(|p| p.findings.iter().any(|x| x.id == f.id));
                    let mut heads = vec!["ID", "Severity", "Owner", "Issue"];
                    let mut widths = vec![52.0, 56.0, 56.0, 0.0];
                    if several {
                        heads.push("Test");
                        widths.push(34.0);
                    }
                    let rows: Vec<Vec<String>> = findings
                        .iter()
                        .map(|f| {
                            let mut row = vec![f.id.clone(), f.severity.as_str().into(), f.owner.who().into(), plain_step(&f.title)];
                            if several {
                                row.push(of(f).map(|i| (i + 1).to_string()).unwrap_or_default());
                            }
                            row
                        })
                        .collect();
                    let at = table(&mut l, &heads, &widths, &rows);
                    l.to_findings = findings.iter().map(|f| f.id.clone()).zip(at).collect();
                }
                if let Some(open) = crate::rules::details(data) {
                    l.heading("Not confirmed");
                    for (i, line) in open.lines().enumerate() {
                        let (size, ink) = if i == 0 { (10.5, INK) } else { (10.0, MUTED) };
                        l.para(&t(line.trim()), size, Font::Regular, ink);
                    }
                }
                if let Some(c) = crate::coverage::load(input.run_dir) {
                    l.heading(&t(&c.feature.as_ref().map_or("Every flow of the app".into(), |f| format!("Every flow of {f}"))));
                    l.para(&t(&format!("{}.", c.headline())), 10.5, Font::Regular, INK);
                    let rows: Vec<Vec<String>> = c.table().iter().map(|r| r.iter().map(|x| t(x)).collect()).collect();
                    table(&mut l, &["Flow", "Result", "Why"], &[0.0, 60.0, 170.0], &rows);
                    let gaps = c.other_gaps();
                    if !gaps.is_empty() {
                        l.heading("Not tested");
                    }
                    for g in &gaps {
                        l.para(&t(&format!("- {g}")), 10.0, Font::Regular, MUTED);
                    }
                }
                if let Some(c) = crate::compare::load(input.run_dir) {
                    l.heading("Changes since the last run");
                    l.para(&t(&c.headline()), 10.5, Font::Regular, INK);
                    let mut rows: Vec<Vec<String>> = vec![];
                    for s in &c.now_failing {
                        rows.push(vec![
                            "Broken".into(),
                            t(&format!("{}{}", plain_step(&s.action), s.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default())),
                        ]);
                    }
                    for f in &c.new_findings {
                        rows.push(vec!["New issue".into(), t(&format!("{} {}", f.id, plain_step(&f.title)))]);
                    }
                    for f in &c.fixed_findings {
                        rows.push(vec!["Fixed".into(), t(&plain_step(&f.title))]);
                    }
                    for s in &c.now_passing {
                        rows.push(vec!["Passing again".into(), t(&plain_step(&s.action))]);
                    }
                    for s in &c.screens {
                        let mut d = format!("after {}", plain_step(&s.after_step));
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
                l.ensure(240.0);
                l.heading("Test environment");
                let mut rows = vec![
                    ("Platform".to_string(), format!("{} ({})", data.meta.platform, data.meta.os_version)),
                    ("Device".into(), format!("{} — {}", data.meta.device, data.meta.device_id)),
                    ("Application".into(), data.meta.app_id.clone()),
                    ("Mode".into(), data.meta.mode.clone()),
                    (
                        "Flows".into(),
                        match data.meta.flows.len() {
                            0 => "-".into(),
                            n if several && n > 3 => format!("{n} (listed under Tests)"),
                            _ => data.meta.flows.join(", "),
                        },
                    ),
                    ("API capture".into(), data.meta.network_capture.clone()),
                    ("Started".into(), started.clone()),
                    ("Duration".into(), took(data.meta.duration_ms)),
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
            "flows" => {
                if parts.is_empty() {
                    l.heading("Tests");
                    l.para("No steps were run.", 10.5, Font::Regular, MUTED);
                }
                for (i, p) in parts.iter().enumerate() {
                    // A page of its own for each, so that one can be handed to whoever fixes it.
                    if several {
                        l.new_page();
                        if i == 0 {
                            l.pdf.bookmark("Tests", false, l.y);
                        }
                    }
                    render_part(&mut l, p, i, several.then_some(several_devices), pc);
                }
                if !other.is_empty() {
                    l.heading("Other issues");
                    for f in &other {
                        render_finding(&mut l, f, pc, None, &mut HashMap::new());
                    }
                }
            }
            "test_steps" => {
                l.heading("Test steps");
                if pc.step_screenshots {
                    for s in &steps {
                        step_with_shot(&mut l, s, s.index, s.flow.as_deref());
                    }
                } else {
                    // Test by test, as a list of every step of every test says little.
                    for p in &parts {
                        if several {
                            l.subheading(&p.title(several_devices), INK);
                        }
                        step_table(&mut l, p.steps.iter().map(|s| (s.index, *s)));
                    }
                }
            }
            "findings" => {
                l.heading("Findings");
                if findings.is_empty() {
                    l.para("No issues found.", 10.5, Font::Regular, GREEN);
                }
                for f in &findings {
                    render_finding(&mut l, f, pc, None, &mut HashMap::new());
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
                let shots: Vec<(String, String)> = steps
                    .iter()
                    .filter_map(|s| s.screenshot.clone().map(|p| (p, format!("#{} {}", s.index, plain_step(&s.action)))))
                    .collect();
                if shots.is_empty() {
                    continue;
                }
                l.heading("Screenshot evidence");
                gallery(&mut l, &shots, pc.screenshots_per_row, f32::MAX);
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

    // The tables in the summary lead to what they list, with the page number of each test.
    for (i, (page, top, h)) in std::mem::take(&mut l.to_tests) {
        let Some(to) = l.tests.get(&i).copied() else { continue };
        let text = (to.0 + 1).to_string();
        let x = MARGIN + l.width() - PAGE_W + 5.0;
        l.pdf.select_page(page).text(x, top + 13.0, 8.5, Font::Bold, INK, &text);
        l.pdf.link(page, (MARGIN, top, l.width(), h), to);
    }
    for (id, (page, top, h)) in std::mem::take(&mut l.to_findings) {
        if let Some(to) = l.findings.get(&id).copied() {
            l.pdf.link(page, (MARGIN, top, l.width(), h), to);
        }
    }

    // The report's name at the top of each page after the cover, and the page number at the bottom.
    let n = l.pdf.page_count();
    let footer = t(&pc.footer);
    let title = t(&pc.title);
    let (w, h) = (l.pdf.w, l.pdf.h);
    let cover = pc.sections.iter().position(|s| s == "cover") == Some(0);
    for i in 0..n {
        let mut p = l.pdf.select_page(i);
        if i > 0 || !cover {
            let mut x = MARGIN;
            if pc.logo.is_none() && pc.company.is_none() {
                x += brand::mark(&mut p, x, 19.0, 13.0, INK, WHITE) + 6.0;
            }
            p.text(x, 29.0, 8.0, Font::Bold, INK, &fit(&title, 8.0, Font::Bold, w - MARGIN - x));
        }
        p.text(MARGIN, h - 26.0, 8.0, Font::Regular, MUTED, &footer);
        let pg = format!("Page {} of {n}", i + 1);
        p.text(w - MARGIN - pdf::text_width(&pg, 8.0, Font::Regular), h - 26.0, 8.0, Font::Regular, MUTED, &pg);
    }

    let file = out.map(Path::to_path_buf).unwrap_or_else(|| {
        let name = t(&pc.filename);
        let stem = name.trim_end_matches(".pdf");
        input.run_dir.join(format!("{}.pdf", util::slug(stem)))
    });
    let bytes = l.pdf.finish(&title);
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

/// A step with its screenshot beside it.
fn step_with_shot(l: &mut Layout, s: &StepRecord, number: usize, flow: Option<&str>) {
    let has = s.screenshot.is_some();
    l.ensure(if has { 250.0 } else { 40.0 });
    let top = l.y;
    let text_w = if has { l.width() * 0.6 } else { l.width() };
    let (label, color) = step_status(s.status);
    l.badge(MARGIN, l.y, label, color);
    let meta = fit(
        &format!("#{} · {} ms{}", number, s.duration_ms, flow.map(|f| format!(" · {f}")).unwrap_or_default()),
        9.0,
        Font::Regular,
        text_w - 66.0,
    );
    l.pdf.text(MARGIN + 62.0, l.y + 10.0, 9.0, Font::Regular, MUTED, &meta);
    l.y += 18.0;
    l.para_at(MARGIN, text_w, &plain_step(&s.action), 10.5, Font::Bold, INK);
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

fn step_table<'s>(l: &mut Layout, steps: impl Iterator<Item = (usize, &'s StepRecord)>) {
    let rows: Vec<Vec<String>> = steps
        .map(|(n, s)| {
            let mut a = plain_step(&s.action);
            if let Some(e) = &s.error {
                a.push_str(&format!("\n{}", util::truncate(&plain_step(e), 200)));
            }
            vec![n.to_string(), a, step_status(s.status).0.to_string(), took(s.duration_ms), s.findings.join(", ")]
        })
        .collect();
    table(l, &["#", "Step", "Result", "Time", "Issues"], &[28.0, 0.0, 56.0, 56.0, 70.0], &rows);
}

/// Screenshots side by side, each with a caption.
fn gallery(l: &mut Layout, shots: &[(String, String)], per: usize, max_h: f32) {
    let per = per.clamp(1, 6) as f32;
    let gap = 10.0;
    let cw = (l.width() - gap * (per - 1.0)) / per;
    let ch = max_h.min(cw * 2.0);
    for row in shots.chunks(per as usize) {
        let heights: Vec<f32> = row.iter().map(|(p, _)| l.fitted(p, cw, ch).1).collect();
        l.ensure(heights.iter().copied().fold(0.0, f32::max) + 30.0);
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

/// One test: what it is and how it went, its steps, the issues it found and its screenshots. `several`: it is one of
/// several, and whether those ran on several devices.
fn render_part(l: &mut Layout, p: &Part, i: usize, several: Option<bool>, pc: &PdfConfig) {
    let title = p.title(several.unwrap_or(false));
    let color = result_color(p.result);
    if several.is_some() {
        l.tests.insert(i, l.here());
        l.pdf.bookmark(
            &format!("{}. {title}{}", i + 1, if p.result == "PASSED" { String::new() } else { format!(" ({})", p.result.to_lowercase()) }),
            true,
            l.y,
        );
        let (back, ink) = (l.primary, brand::on(l.primary));
        let number = format!("TEST {}", i + 1);
        let lines = pdf::wrap(&title, 15.0, Font::Bold, l.width() - 110.0);
        let h = 37.0 + 18.0 * lines.len() as f32;
        l.pdf.rect(MARGIN, l.y, l.width(), h, Some(back), None);
        l.pdf.text(MARGIN + 14.0, l.y + 19.0, 8.0, Font::Bold, brand::mix(back, ink, 0.65), &number);
        for (j, line) in lines.iter().enumerate() {
            l.pdf.text(MARGIN + 14.0, l.y + 37.0 + j as f32 * 18.0, 15.0, Font::Bold, ink, line);
        }
        let w = pdf::text_width(p.result, 8.0, Font::Bold) + 10.0;
        l.badge(MARGIN + l.width() - 14.0 - w, l.y + 12.0, p.result, color);
        l.y += h + 12.0;
    } else {
        l.heading(&title);
        l.badge(MARGIN, l.y, p.result, color);
        l.y += 22.0;
    }

    let case = p.run.map(|r| r.case.clone()).unwrap_or_default();
    let passed = p.steps.iter().filter(|s| s.status == StepStatus::Passed).count();
    let mut rows: Vec<(String, String)> = vec![];
    let mut row = |k: &str, v: Option<String>| rows.extend(v.filter(|v| !v.trim().is_empty()).map(|v| (k.to_string(), v)));
    row("Test case", case.id);
    row("Feature", p.feature.clone());
    row("Priority", case.priority);
    row("Checks", case.scenario.filter(|s| *s != p.name));
    row("Precondition", case.precondition);
    row("Expected result", case.expected);
    row("Rules", case.basis.filter(|b| b.ruled()).map(|b| b.text()));
    row("Device", p.run.map(|r| r.device.clone()));
    row("Steps", Some(format!("{passed} of {} passed in {}", p.steps.len(), took(p.duration_ms()))));
    l.kv(&rows);
    if let Some((n, s)) = p.steps.iter().enumerate().find(|(_, s)| s.error.is_some() && p.result != "PASSED") {
        let why =
            format!("Step {}: {}\n{}", n + 1, plain_step(&s.action), util::truncate(&plain_step(s.error.as_deref().unwrap_or("")), 320));
        l.note(if p.result == "FLAKY" { "Failed once, then passed" } else { "Why it failed" }, &why, color);
    } else if p.result == "FAILED" {
        let serious: Vec<String> = p
            .findings
            .iter()
            .filter(|f| f.severity <= Severity::High)
            .map(|f| format!("{} {}", f.id, util::truncate(&plain_step(&f.title), 120)))
            .chain(p.elsewhere.iter().map(|id| format!("{id} (described with the first device that saw it)")))
            .collect();
        l.note("Why it failed", &format!("Every step passed, but this was found on the way:\n{}", serious.join("\n")), color);
    }

    l.y += 10.0;
    // (Not the title and one row at the end of a page: with the first few steps.)
    l.ensure(150.0);
    l.subheading("Steps", INK);
    if pc.step_screenshots {
        for (n, s) in p.steps.iter().enumerate() {
            step_with_shot(l, s, n + 1, None);
        }
    } else {
        step_table(l, p.steps.iter().enumerate().map(|(n, s)| (n + 1, *s)));
    }

    // A picture is shown once: with the first issue seen on it, or at the end.
    let mut shown: HashMap<String, String> = HashMap::new();
    if !p.findings.is_empty() {
        l.y += 10.0;
        // (The title goes with the first issue and its picture.)
        l.ensure(shot_box(p.findings[0].severity >= Severity::Low).1 + 40.0);
        l.subheading(&format!("Issues ({})", p.findings.len()), INK);
        l.y += 4.0;
        for f in &p.findings {
            render_finding(l, f, pc, Some(p), &mut shown);
        }
    }
    let shots: Vec<(String, String)> = p
        .steps
        .iter()
        .enumerate()
        .filter_map(|(n, s)| s.screenshot.clone().map(|f| (f, format!("Step {} · {}", n + 1, plain_step(&s.action)))))
        .filter(|(f, _)| !pc.step_screenshots && !shown.contains_key(f))
        .collect();
    if !shots.is_empty() {
        l.y += 4.0;
        // (The title goes with the first row of pictures, which are made smaller to fit on the page when they can be.)
        let per = pc.screenshots_per_row.clamp(1, 6);
        let cw = (l.width() - 10.0 * (per - 1) as f32) / per as f32;
        let wanted = shots.iter().take(per).map(|(f, _)| l.fitted(f, cw, cw * 2.0).1).fold(0.0, f32::max);
        let room = l.pdf.h - BOTTOM - l.y - 50.0;
        let max_h = if shots.len() <= per && room >= 105.0 { wanted.min(room) } else { cw * 2.0 };
        l.ensure(wanted.min(max_h) + 50.0);
        l.subheading("Screenshots", INK);
        gallery(l, &shots, per, max_h);
    }
}

fn stat_row(l: &mut Layout, items: &[(String, &str, Rgb)]) {
    l.ensure(70.0);
    let n = items.len() as f32;
    let gap = 10.0;
    let w = (l.width() - gap * (n - 1.0)) / n;
    for (i, (num, label, color)) in items.iter().enumerate() {
        let x = MARGIN + i as f32 * (w + gap);
        l.pdf.rect(x, l.y, w, 58.0, Some(PANEL), Some((RULE, 0.6)));
        l.pdf.rect(x, l.y, 3.0, 58.0, Some(*color), None);
        l.pdf.text(x + 12.0, l.y + 30.0, 22.0, Font::Bold, *color, num);
        l.pdf.text(x + 12.0, l.y + 47.0, 8.5, Font::Regular, MUTED, label);
    }
    l.y += 70.0;
}

/// Simple table; a width of 0 means "take the remaining space". Returns where its rows are.
fn table(l: &mut Layout, headers: &[&str], widths: &[f32], rows: &[Vec<String>]) -> Vec<RowAt> {
    let mut at = vec![];
    let total = l.width();
    let fixed: f32 = widths.iter().sum();
    let flex = widths.iter().filter(|w| **w == 0.0).count().max(1) as f32;
    let ws: Vec<f32> = widths.iter().map(|w| if *w == 0.0 { (total - fixed) / flex } else { *w }).collect();
    let header = |l: &mut Layout| {
        l.pdf.rect(MARGIN, l.y, total, 18.0, Some(l.primary), None);
        let mut x = MARGIN;
        for (h, w) in headers.iter().zip(&ws) {
            l.pdf.text(x + 5.0, l.y + 12.5, 8.5, Font::Bold, brand::on(l.primary), h);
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
            l.pdf.rect(MARGIN, l.y, total, rh, Some(PANEL), None);
        }
        at.push((l.pdf.page_count() - 1, l.y, rh));
        let mut x = MARGIN;
        for (ci, (cell, w)) in cells.iter().zip(&ws).enumerate() {
            let color = match r[ci].as_str() {
                "FAILED" | "critical" => RED,
                "PASSED" => GREEN,
                "high" | "FLAKY" => ORANGE,
                "SKIPPED" => MUTED,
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
    at
}

/// The space for a finding's screenshot.
fn shot_box(minor: bool) -> (f32, f32) {
    if minor { (90.0, 140.0) } else { (130.0, 230.0) }
}

/// One finding. Within a test's part (`of`) its steps are the ones listed there. `shown`: the screenshots already shown,
/// and with which finding.
fn render_finding(l: &mut Layout, f: &Finding, pc: &PdfConfig, of: Option<&Part>, shown: &mut HashMap<String, String>) {
    // The screenshot goes on the right, with the text beside it.
    let minor = of.is_some() && f.severity >= Severity::Low;
    let size = shot_box(minor);
    let wanted = pc.finding_fields.iter().any(|x| x == "evidence");
    let shot = f.evidence.iter().find(|e| wanted && (e.ends_with(".jpg") || e.ends_with(".png")));
    let seen_with = shot.and_then(|s| shown.get(s).cloned());
    let shot = shot.filter(|_| seen_with.is_none() && !(pc.step_screenshots && of.is_some()));
    let (shot_w, shot_h) = shot.map(|s| l.fitted(s, size.0, size.1)).unwrap_or_default();
    l.ensure((shot_h + 8.0).max(90.0));
    l.findings.insert(f.id.clone(), l.here());
    let mut beside = None;
    if let (Some(s), true) = (shot, shot_h > 0.0) {
        l.place_image(s, MARGIN + l.width() - shot_w, l.y, size.0, size.1);
        shown.insert(s.clone(), f.id.clone());
        beside = Some((l.pdf.page_count(), l.y + shot_h + 8.0));
    }
    let iw = l.width() - 10.0 - if beside.is_some() { shot_w + 14.0 } else { 0.0 };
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
    l.badge(
        x,
        l.y,
        if f.owner == Owner::Unknown {
            "TEST OR APP?"
        } else if f.owner == Owner::Backend {
            "SERVER ISSUE"
        } else {
            "APP ISSUE"
        },
        owner_color,
    );
    l.y += 18.0;
    for line in pdf::wrap(&format!("{} · {}", f.id, plain_step(&f.title)), 11.5, Font::Bold, iw) {
        l.ensure(15.0);
        l.pdf.text(MARGIN + 10.0, l.y + 11.5, 11.5, Font::Bold, INK, &line);
        l.y += 15.0;
    }
    l.y += 2.0;
    let indent = MARGIN + 10.0;
    if let Some((n, s)) = of.and_then(|p| f.step.and_then(|s| p.number(s)).map(|n| (n, p.steps[n - 1]))) {
        l.para_at(indent, iw, &format!("At step {n}: {}", plain_step(&s.action)), 9.0, Font::Regular, MUTED);
        l.y += 2.0;
    }
    for field in &pc.finding_fields {
        match field.as_str() {
            "description" => l.para_at(indent, iw, &plain_step(&f.description), 9.5, Font::Regular, INK),
            // (Listed in full just above.)
            "steps" if of.is_some() => {}
            "steps" if !f.repro.is_empty() => {
                l.para_at(indent, iw, "Steps to reproduce", 9.0, Font::Bold, MUTED);
                for (i, s) in f.repro.iter().enumerate() {
                    l.para_at(indent + 8.0, iw - 8.0, &format!("{}. {}", i + 1, plain_step(s)), 9.0, Font::Regular, INK);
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
                if let Some(id) = &seen_with {
                    l.para_at(indent, iw, &format!("Screenshot: see {id}"), 8.5, Font::Regular, MUTED);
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
                    l.code_at(indent, iw, st, pc.max_log_chars);
                }
            }
            "fix_prompt" => {
                // (Half a page for each small thing would bury the rest of the test.)
                if let (Some(_), true) = (&f.fix_prompt, minor) {
                    l.para_at(indent, iw, &format!("Fix prompt: graphene results {}", f.id), 8.5, Font::Regular, MUTED);
                } else if let Some(p) = &f.fix_prompt {
                    l.y += 4.0;
                    l.ensure(60.0);
                    l.para_at(indent, iw, "Suggested fix prompt", 9.0, Font::Bold, INK);
                    l.y += 2.0;
                    // (Whole: half a prompt is of no use to whoever pastes it.)
                    l.code_at(indent, iw, p, pc.max_log_chars.max(12_000));
                }
            }
            "id" | "severity" | "category" | "owner" | "title" | "steps" => {}
            other => eprintln!("graphene: unknown finding field `{other}`"),
        }
    }
    // Below the picture, where the text beside it is shorter.
    if let Some((page, end)) = beside {
        if l.pdf.page_count() == page {
            l.y = l.y.max(end);
        }
    }
    // Severity bar on the left, on each page the finding is on.
    let (bottom, last) = (l.pdf.h - BOTTOM, l.pdf.page_count());
    for page in start_page..=last {
        let from = if page == start_page { top } else { TOP };
        let to = if page == last { l.y.min(bottom) } else { bottom };
        if to > from {
            l.pdf.select_page(page - 1).rect(MARGIN, from, 3.0, (to - from).max(16.0), Some(color), None);
        }
    }
    l.y += 16.0;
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

    fn step(index: usize, flow: &str, feature: &str, status: StepStatus) -> StepRecord {
        StepRecord {
            index,
            flow: Some(flow.into()),
            feature: Some(feature.into()),
            action: format!("Tap \"{index}\""),
            status,
            duration_ms: 10,
            screenshot: None,
            screen: None,
            error: (status == StepStatus::Failed).then(|| "not found".into()),
            findings: vec![],
            started_ms: 0,
            controls: vec![],
            touched: vec![],
        }
    }

    fn flow_run(name: &str, file: &str, steps: (usize, usize), passed: bool) -> FlowRun {
        FlowRun {
            name: name.into(),
            file: format!("/t/{file}.yaml"),
            attempt: 1,
            passed,
            first_step: steps.0,
            last_step: steps.1,
            ..Default::default()
        }
    }

    /// Two tests of two features, the second one failing, as runs were recorded when named after the first file.
    fn two_tests() -> RunData {
        let mut finding = Finding::new("Cannot pay", Severity::High, crate::findings::Category::Functional, Owner::Client, "why");
        finding.id = "GF-001".into();
        finding.step = Some(3);
        let meta = crate::session::RunMeta {
            name: "sign-in".into(),
            project: "Shop".into(),
            started_at: "2026-01-02T03:04:05Z".into(),
            flow_runs: vec![flow_run("Sign in", "sign-in", (1, 1), true), flow_run("Pay ₹10", "pay", (2, 3), false)],
            ..Default::default()
        };
        let steps = vec![
            step(1, "Sign in", "Login", StepStatus::Passed),
            step(2, "Pay ₹10", "Checkout", StepStatus::Passed),
            step(3, "Pay ₹10", "Checkout", StepStatus::Failed),
        ];
        RunData { meta, steps, findings: vec![finding] }
    }

    fn split(data: &RunData) -> (Vec<Part<'_>>, Vec<&Finding>) {
        parts(data, &data.steps.iter().collect::<Vec<_>>(), &data.findings.iter().collect::<Vec<_>>())
    }

    #[test]
    fn a_run_of_several_tests_is_titled_after_what_they_are_together() {
        let mut data = two_tests();
        let about = |d: &RunData| subject(d, None, &split(d).0);
        assert_eq!(about(&data), "Shop", "not the first test");
        data.meta.name = crate::flow::ALL_TESTS.into();
        assert_eq!(about(&data), "Shop");
        data.meta.name = "nightly".into();
        assert_eq!(about(&data), "nightly", "a name that was given");
        data.meta.name = "2-tests".into();
        data.steps.iter_mut().for_each(|s| s.feature = Some("Checkout".into()));
        assert_eq!(about(&data), "Checkout", "the feature they share");
        assert_eq!(subject(&data, Some("Login"), &split(&data).0), "Login");
        data.meta.flow_runs.truncate(1);
        data.meta.name = "sign-in".into();
        assert_eq!(about(&data), "Sign in", "one test, by its written name and not its file's");
        data.meta.name = "nightly".into();
        assert_eq!(about(&data), "nightly");
    }

    #[test]
    fn each_test_has_its_own_steps_and_findings() {
        let mut data = two_tests();
        let (tests, other) = split(&data);
        assert_eq!(
            tests.iter().map(|p| (p.name.as_str(), p.result, p.steps.len())).collect::<Vec<_>>(),
            [("Sign in", "PASSED", 1), ("Pay ₹10", "FAILED", 2)]
        );
        assert_eq!((tests[0].findings.len(), tests[1].findings.len(), other.len()), (0, 1, 0));
        assert_eq!(tests[1].number(3), Some(2), "numbered within the test");

        // Without the flows' records (an exploration, an older run), by the flow named on each step.
        data.meta.flow_runs.clear();
        data.findings[0].step = Some(99);
        let (tests, other) = split(&data);
        assert_eq!((tests.len(), tests[1].result, other.len()), (2, "FAILED", 1));
    }

    #[test]
    fn the_report_lists_the_tests_and_leads_to_them() {
        let dir = std::env::temp_dir().join(format!("graphene-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = two_tests();
        let file = build(&Config::default(), ReportInput { data: &data, run_dir: &dir, feature: None }, None).unwrap();
        assert_eq!(file.file_name().unwrap(), "report-shop.pdf");
        let pdf = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).to_string();
        let text = |s: &str| pdf::encode(s).iter().map(|b| format!("{b:02X}")).collect::<String>();
        assert!(pdf.contains(&text("Shop — Test Report")) && !pdf.contains(&text("sign-in")));
        assert!(pdf.contains(&text("TEST 1")) && pdf.contains(&text("TEST 2")) && pdf.contains(&text("Why it failed")));
        // Both tests and the finding.
        assert_eq!(pdf.matches("/Subtype /Link").count(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
