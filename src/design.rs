//! Compare a screen with its design: a frame in Figma.
//!
//! `match_design: <link to a Figma frame>` reads the frame's layers (texts, their boxes, colours and fonts, and the
//! controls they sit in) through Figma's REST API, and the screen's elements (and, for colours, a screenshot, or on
//! the web the computed styles). Texts are matched by what they say, and every difference that can be measured is
//! named with the design's value and the app's: a text that differs or is missing, alignment, margins, the gap to
//! the next element, the size of a control, colours, and on the web the font. No AI is involved.
//!
//! Sizes are compared in points (dp on Android, CSS pixels on the web), not scaled to the screen's width: a design
//! drawn 375 wide keeps its margins and heights on a phone 420 wide. Gaps are measured between neighbours only,
//! since a layout spreads its parts over a taller screen.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

/// Where graphene looks for the Figma token: the environment, or on macOS the Keychain (service `graphene`).
pub const TOKEN_VAR: &str = "FIGMA_TOKEN";
/// Another address for Figma's API (tests, a proxy).
pub const API_VAR: &str = "GRAPHENE_FIGMA_API";
const API: &str = "https://api.figma.com";
/// A design read this recently is not read again: a run of many flows asks Figma once.
const FRESH_SECS: u64 = 600;
/// A gap larger than this is the layout's, not the design's spacing between two neighbours.
const NEIGHBOURS: f32 = 100.0;
/// How far apart two colours may be and still look the same: CIE76 ΔE, where about 2 is the least an eye sees.
pub const SAME_COLOUR: f32 = 8.0;
/// Where the designs the graphene Figma plugin sends are kept (`graphene figma`).
pub const SENT: &str = ".graphene/figma";

/// A `match_design` step.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Link to the frame or a section of frames (Figma: Copy link to selection), or a design file. Empty: every design
    /// the graphene Figma plugin sent, the closest frame of them.
    pub figma: String,
    /// The frame for dark mode, used when the device is in dark mode.
    pub dark: Option<String>,
    /// Texts that are sample data in the design or real data in the app: exact (case and spaces aside), or `/regex/`.
    pub ignore: Vec<String>,
    /// Layers of the design left out with all they hold, by name.
    pub ignore_layers: Vec<String>,
    /// Points a size, margin or gap may differ by.
    pub tolerance: f32,
    /// Fail the step on a difference, instead of reporting it as an issue.
    pub strict: bool,
    /// How far apart colours may be (ΔE): [`SAME_COLOUR`] unless said.
    pub colours: f32,
    /// The Figma token from the flow's `env` or `-e`, when given there.
    pub token: Option<Token>,
}

/// A Figma token: never printed.
#[derive(Clone, PartialEq)]
pub struct Token(pub String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(…)")
    }
}

impl Step {
    /// The variables the token is looked up in: the flow's own first, then the environment and the Keychain.
    pub fn vars(&self) -> std::collections::HashMap<String, String> {
        self.token.iter().map(|t| (TOKEN_VAR.to_string(), t.0.clone())).collect()
    }
}

impl Step {
    pub fn from_yaml(v: &serde_yaml::Value) -> Result<Step> {
        let s = |k: &str| v.get(k).and_then(serde_yaml::Value::as_str).map(str::to_string);
        let list = |k: &str| -> Vec<String> {
            match v.get(k) {
                Some(serde_yaml::Value::Sequence(l)) => l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                Some(serde_yaml::Value::String(x)) => vec![x.clone()],
                _ => vec![],
            }
        };
        // (Nothing: the designs sent from Figma with the graphene plugin.)
        let figma = v.as_str().map(str::to_string).or_else(|| s("figma")).or_else(|| s("light")).unwrap_or_default().trim().to_string();
        if !figma.is_empty() {
            check_source(&figma)?;
        }
        let dark = s("dark");
        if let Some(d) = &dark {
            check_source(d)?;
        }
        Ok(Step {
            figma,
            dark,
            ignore: list("ignore"),
            ignore_layers: list("ignore_layers"),
            tolerance: v.get("tolerance").and_then(serde_yaml::Value::as_f64).unwrap_or(4.0) as f32,
            strict: v.get("strict").and_then(serde_yaml::Value::as_bool).unwrap_or(false),
            colours: v.get("colour_tolerance").and_then(serde_yaml::Value::as_f64).map_or(SAME_COLOUR, |c| c as f32),
            token: None,
        })
    }
}

/// A design in a file of the project (an SVG export, or Figma's answer saved as JSON) rather than a link to Figma.
pub fn is_file(source: &str) -> bool {
    let s = source.trim().to_lowercase();
    !s.starts_with("http://") && !s.starts_with("https://") && (s.ends_with(".svg") || s.ends_with(".json"))
}

fn check_source(source: &str) -> Result<()> {
    if is_file(source) {
        return Ok(());
    }
    if !source.trim().starts_with("http") {
        bail!("`{source}` is neither a link to a Figma frame nor a design file (.svg exported from Figma, or .json)");
    }
    Link::parse(source).map(|_| ())
}

/// A design from a file: an SVG exported from Figma (free on every plan, no token), or Figma's answer kept as JSON.
pub fn from_file(path: &Path, ignore_layers: &[String]) -> Result<(Value, Link)> {
    let text = std::fs::read_to_string(path).with_context(|| format!("no design file {}", path.display()))?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        let link = Link { file: "file".into(), node: name.clone() };
        return Ok((crate::design_svg::read(&text, &name, &link.node, ignore_layers)?, link));
    }
    let v: Value = serde_json::from_str(&text).with_context(|| format!("{} is not JSON", path.display()))?;
    let node =
        v["nodes"].as_object().and_then(|m| m.keys().next().cloned()).context("the JSON is not Figma's answer for a frame (no `nodes`)")?;
    Ok((v, Link { file: "file".into(), node }))
}

/// A frame in a Figma file.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub file: String,
    /// `12:34`.
    pub node: String,
}

impl Link {
    /// `https://www.figma.com/design/<file>/<name>?node-id=12-34` (also `file/`, `proto/`, and a branch's
    /// `design/<file>/branch/<branch>/…`).
    pub fn parse(url: &str) -> Result<Link> {
        let url = url.trim();
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let parts: Vec<&str> = path.split('/').collect();
        let at = parts.iter().position(|p| matches!(*p, "design" | "file" | "proto" | "board"));
        let file = at.and_then(|i| if parts.get(i + 2) == Some(&"branch") { parts.get(i + 3) } else { parts.get(i + 1) });
        let node = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("node-id="))
            .map(|n| n.replace("%3A", ":").replace("%3a", ":").replace("%3B", ";").replace("%3b", ";").replace('-', ":"));
        match (file, node) {
            (Some(f), Some(n))
                if !f.is_empty()
                    && !n.is_empty()
                    && f.chars().all(|c| c.is_ascii_alphanumeric())
                    && n.chars().all(|c| c.is_ascii_digit() || matches!(c, ':' | ';' | 'I')) =>
            {
                Ok(Link { file: f.to_string(), node: n })
            }
            (Some(_), Some(_)) => bail!("{url} is not a link to a Figma frame: its file or node-id is not one Figma makes"),
            (Some(_), _) => bail!("{url} links to a file, not a frame: in Figma select the frame, then Copy link to selection"),
            _ => bail!("{url} is not a link to a Figma frame (https://www.figma.com/design/<file>/…?node-id=…)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
    /// How different two colours look: CIE76 ΔE in CIELAB (D65).
    /// Dark enough to be a dark mode's background.
    pub fn is_dark(&self) -> bool {
        self.lab()[0] < 50.0
    }

    pub fn delta_e(&self, o: &Rgb) -> f32 {
        let (a, b) = (self.lab(), o.lab());
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }
    fn lab(&self) -> [f32; 3] {
        let lin = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        let (r, g, b) = (lin(self.0), lin(self.1), lin(self.2));
        let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
        let f = |t: f32| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
        let (fx, fy, fz) = (f(x), f(y), f(z));
        [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
    }
    fn dist(&self, o: &Rgb) -> f32 {
        let d = |a: u8, b: u8| (a as f32 - b as f32).powi(2);
        (d(self.0, o.0) + d(self.1, o.1) + d(self.2, o.2)).sqrt()
    }
    /// `rgb(1, 2, 3)` or `rgba(1, 2, 3, 0.5)`; nothing for a transparent one.
    pub fn css(s: &str) -> Option<Rgb> {
        let inner = s.trim().strip_prefix("rgba(").or_else(|| s.trim().strip_prefix("rgb("))?.strip_suffix(')')?;
        // (An alpha may be a share, 0.5, or a percentage, 50%.)
        let n: Vec<f32> = inner
            .split([',', ' ', '/'])
            .filter(|x| !x.is_empty())
            .filter_map(|x| match x.strip_suffix('%') {
                Some(p) => p.parse::<f32>().ok().map(|p| p / 100.0),
                None => x.parse().ok(),
            })
            .collect();
        if n.len() < 3 || n.get(3).is_some_and(|a| *a < 0.05) {
            return None;
        }
        Some(Rgb(n[0] as u8, n[1] as u8, n[2] as u8))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn holds(&self, o: &Rect) -> bool {
        o.x >= self.x - 0.5 && o.y >= self.y - 0.5 && o.right() <= self.right() + 0.5 && o.bottom() <= self.bottom() + 0.5
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Centre,
    Right,
}

impl Align {
    fn name(&self) -> &'static str {
        match self {
            Align::Left => "left-aligned",
            Align::Centre => "centred",
            Align::Right => "right-aligned",
        }
    }
    pub fn from_css(s: &str) -> Option<Align> {
        match s {
            "center" | "-webkit-center" => Some(Align::Centre),
            "right" | "end" | "-webkit-right" => Some(Align::Right),
            "left" | "start" | "justify" | "-webkit-left" => Some(Align::Left),
            _ => None,
        }
    }
}

/// The box a text sits in when it is the label of something drawn (a button, a field, a chip).
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub rect: Rect,
    pub fill: Option<Rgb>,
    /// Corner radius, when drawn round.
    pub radius: Option<f32>,
    /// Colour of its border.
    pub border: Option<Rgb>,
}

/// A text of the design.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub text: String,
    pub rect: Rect,
    pub size: Option<f32>,
    pub weight: Option<u32>,
    pub family: Option<String>,
    pub color: Option<Rgb>,
    /// How the text is aligned in its box (Figma's `textAlignHorizontal`).
    pub align: Option<Align>,
    pub control: Option<Control>,
}

/// A frame of the design: positions relative to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The layer's id in Figma (`12:34`).
    pub id: String,
    pub name: String,
    /// The section, group or page it is in, when it came with others: designs name many frames alike ("Frame 12").
    pub place: String,
    pub width: f32,
    pub height: f32,
    pub background: Option<Rgb>,
    pub texts: Vec<Text>,
}

impl Frame {
    /// From Figma's answer to `GET /v1/files/:file/nodes?ids=:node`.
    #[cfg(test)]
    pub fn from_nodes(answer: &Value, link: &Link, ignore_layers: &[String]) -> Result<Frame> {
        let doc = answer["nodes"][&link.node]["document"].as_object().map(|_| &answer["nodes"][&link.node]["document"]);
        let Some(doc) = doc else {
            bail!("the Figma file has no layer {} (was the frame deleted, or the link copied from another file?)", link.node)
        };
        Frame::from_doc(doc, ignore_layers)
    }

    /// One frame of the design (a screen): a layer as Figma's REST API or the graphene plugin gives it.
    pub fn from_doc(doc: &Value, ignore_layers: &[String]) -> Result<Frame> {
        let b = rect(doc).context("the frame has no position")?;
        let mut texts = vec![];
        let skip: Vec<String> = ignore_layers.iter().map(|n| n.trim().to_lowercase()).collect();
        for c in doc["children"].as_array().into_iter().flatten() {
            collect(c, (b.x, b.y), &b, &[], &skip, &mut texts);
        }
        let inside = |t: &Text| t.rect.bottom() > 0.0 && t.rect.y < b.h && t.rect.right() > 0.0 && t.rect.x < b.w;
        texts.retain(inside);
        // A box around another text's control is not a control but what holds them: the bar of tabs around a tab
        // that has no box of its own.
        let boxes: Vec<Rect> = texts.iter().filter_map(|t| t.control.as_ref().map(|c| c.rect)).collect();
        // So is a box around two texts side by side, when neither tab has a box of its own.
        let side_by_side: Vec<bool> = texts
            .iter()
            .map(|t| {
                t.control.as_ref().is_some_and(|c| {
                    let line: Vec<&Text> = texts
                        .iter()
                        .filter(|o| {
                            o.control.as_ref().is_some_and(|oc| oc.rect == c.rect)
                                && o.rect.y < t.rect.bottom()
                                && t.rect.y < o.rect.bottom()
                        })
                        .collect();
                    // (Tabs share the box out evenly: each in the middle of its part. A field and its "Verify" do not.)
                    let part = c.rect.w / line.len() as f32;
                    let mut centres: Vec<f32> = line.iter().map(|o| o.rect.cx()).collect();
                    centres.sort_by(f32::total_cmp);
                    line.len() >= 2
                        && centres.iter().enumerate().all(|(k, x)| (x - (c.rect.x + (k as f32 + 0.5) * part)).abs() <= part * 0.15)
                })
            })
            .collect();
        for (t, beside) in texts.iter_mut().zip(side_by_side) {
            if beside || t.control.as_ref().is_some_and(|c| boxes.iter().any(|o| *o != c.rect && c.rect.holds(o))) {
                t.control = None;
            }
        }
        texts.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y).then(a.rect.x.total_cmp(&b.rect.x)));
        Ok(Frame {
            id: doc["id"].as_str().unwrap_or_default().to_string(),
            name: doc["name"].as_str().unwrap_or("frame").to_string(),
            place: String::new(),
            width: b.w,
            height: b.h,
            background: fill(doc),
            texts,
        })
    }
}

impl Frame {
    /// How a run names it: `"Frame 12" in Checkout`, with the place it was in when that says more than its name.
    pub fn label(&self) -> String {
        let place = self.place.trim();
        if place.is_empty() || place.eq_ignore_ascii_case(self.name.trim()) {
            format!("\"{}\"", self.name)
        } else {
            format!("\"{}\" in {place}", self.name)
        }
    }
}

/// Every screen in a design: the frame itself, or the frames of a section, page or group of them (what the graphene
/// Figma plugin sends for a selection, or Figma's answer for a link to a section). Layers named in `ignore_layers` are
/// left out, frames included.
pub fn frames(answer: &Value, ignore_layers: &[String]) -> Result<Vec<Frame>> {
    let skip: Vec<String> = ignore_layers.iter().map(|n| n.trim().to_lowercase()).collect();
    let mut docs = vec![];
    for n in answer["nodes"].as_object().into_iter().flat_map(|m| m.values()) {
        screens(&n["document"], "", &skip, &mut docs);
    }
    let several = docs.len() > 1;
    let mut out = vec![];
    for (d, place) in docs {
        let mut f = Frame::from_doc(d, ignore_layers)?;
        f.place = place.to_string();
        // (Of several, a frame without texts can be no screen to tell apart: a picture, an icon.)
        if !several || !f.texts.is_empty() {
            out.push(f);
        }
    }
    if out.is_empty() {
        bail!("the design holds no frame with texts: in Figma select the screens' frames, or the section around them")
    }
    Ok(out)
}

/// The screens in `n`, each with the name of the holder nearest it (`in`: the one `n` is in).
fn screens<'a>(n: &'a Value, within: &'a str, skip: &[String], out: &mut Vec<(&'a Value, &'a str)>) {
    let name = n["name"].as_str().unwrap_or_default().trim().to_lowercase();
    if n["visible"] == false || skip.contains(&name) {
        return;
    }
    let kind = n["type"].as_str().unwrap_or_default();
    let holder = matches!(kind, "DOCUMENT" | "CANVAS" | "SECTION" | "GROUP" | "COMPONENT_SET") || (kind == "FRAME" && holds_screens(n));
    if holder {
        let here = if kind == "DOCUMENT" { within } else { n["name"].as_str().map_or(within, str::trim) };
        for c in n["children"].as_array().into_iter().flatten() {
            screens(c, here, skip, out);
        }
    } else if matches!(kind, "FRAME" | "COMPONENT" | "INSTANCE") && rect(n).is_some() {
        out.push((n, within));
    }
}

/// A frame used as a board for screens rather than one: it holds two or more frames a screen's size, apart.
fn holds_screens(n: &Value) -> bool {
    let big: Vec<Rect> = n["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| matches!(c["type"].as_str(), Some("FRAME" | "COMPONENT" | "INSTANCE" | "SECTION")) && c["visible"] != false)
        .filter_map(rect)
        .filter(|r| r.w >= 240.0 && r.h >= 400.0)
        .collect();
    let apart = |a: &Rect, b: &Rect| a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y;
    big.len() >= 2 && big.iter().enumerate().all(|(i, a)| big[i + 1..].iter().all(|b| apart(a, b)))
}

/// Of several frames, the one the screen is: most alike in texts (the most of the frame's on the screen, and of the
/// screen's in the frame), then in the device's mode when it is known (a dark background for dark mode), then the one
/// in a section named like what the test is `about` (its feature: "Returns" for "Easy Returns", of two screens
/// drawn alike in two features), then the one it differs from least. Its index and the comparison.
pub fn pick(
    frames: &[Frame],
    seen: &Seen,
    ignore: &[String],
    tolerance: f32,
    colours: f32,
    dark: Option<bool>,
    about: &str,
) -> Option<(usize, Report)> {
    let shown = seen.items.iter().filter(|i| !i.icon && worded(&i.label) && !ignored(&i.label, ignore)).count();
    let alike = |r: &Report| ((r.matched * 2) as f32 / (r.texts + shown).max(1) as f32 * 100.0).round() as i32;
    let mode = |f: &Frame| match (dark, f.background) {
        (Some(d), Some(bg)) => i32::from(bg.is_dark() == d),
        _ => 0,
    };
    let about = words(about);
    let named = |f: &Frame| {
        let here = words(&format!("{} {}", f.place, f.name));
        about.iter().filter(|w| here.contains(w)).count()
    };
    frames.iter().map(|f| compare_with(f, seen, ignore, tolerance, colours)).enumerate().max_by(|(i, a), (j, b)| {
        let key = |k: usize, r: &Report| {
            (r.fits(frames.len()), alike(r), mode(&frames[k]), named(&frames[k]), std::cmp::Reverse(r.diffs.len()), std::cmp::Reverse(k))
        };
        key(*i, a).cmp(&key(*j, b))
    })
}

/// The words of a name that can say what it is about: three letters or more, in lower case ("Easy Returns" → easy,
/// returns).
fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3) {
        let w = w.to_lowercase();
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The design files the graphene Figma plugin sent, newest first.
pub fn sent(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    files.into_iter().map(|(_, p)| p).collect()
}

fn rect(n: &Value) -> Option<Rect> {
    let b = &n["absoluteBoundingBox"];
    Some(Rect { x: b["x"].as_f64()? as f32, y: b["y"].as_f64()? as f32, w: b["width"].as_f64()? as f32, h: b["height"].as_f64()? as f32 })
}

/// The first visible solid paint of `fills`.
fn fill(n: &Value) -> Option<Rgb> {
    paint(&n["fills"])
}

fn paint(paints: &Value) -> Option<Rgb> {
    paints.as_array()?.iter().rev().find_map(|p| {
        let solid = p["type"].as_str() == Some("SOLID") && p["visible"].as_bool() != Some(false);
        let opaque = p["opacity"].as_f64().unwrap_or(1.0) * p["color"]["a"].as_f64().unwrap_or(1.0) > 0.05;
        (solid && opaque).then(|| {
            let c = |k: &str| (p["color"][k].as_f64().unwrap_or(0.0) * 255.0).round() as u8;
            Rgb(c("r"), c("g"), c("b"))
        })
    })
}

/// The status bar of a phone mock-up ("9:41", battery) is the device's, not the app's.
fn is_status_bar(name: &str) -> bool {
    let n: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    n.contains("statusbar")
}

fn collect(n: &Value, origin: (f32, f32), frame: &Rect, boxes: &[Control], skip: &[String], out: &mut Vec<Text>) {
    let name = n["name"].as_str().unwrap_or_default();
    if n["visible"].as_bool() == Some(false)
        || n["opacity"].as_f64() == Some(0.0)
        || is_status_bar(name)
        || skip.contains(&name.trim().to_lowercase())
    {
        return;
    }
    let Some(abs) = rect(n) else { return };
    let r = Rect { x: abs.x - origin.0, y: abs.y - origin.1, ..abs };
    if n["type"].as_str() == Some("TEXT") {
        let text = n["characters"].as_str().unwrap_or_default().trim().to_string();
        if text.is_empty() {
            return;
        }
        let st = &n["style"];
        let control = boxes.iter().rev().find(|b| b.rect.holds(&r)).cloned();
        out.push(Text {
            text,
            rect: r,
            size: st["fontSize"].as_f64().map(|v| v as f32),
            weight: st["fontWeight"].as_f64().map(|v| v as u32),
            family: st["fontFamily"].as_str().map(str::to_string),
            color: fill(n),
            align: match st["textAlignHorizontal"].as_str() {
                Some("CENTER") => Some(Align::Centre),
                Some("RIGHT") => Some(Align::Right),
                Some("LEFT" | "JUSTIFIED") => Some(Align::Left),
                _ => None,
            },
            control,
        });
        return;
    }
    // Something drawn around what it holds, and small enough to be a control rather than a card or the page.
    let drawn = fill(n).is_some() || paint(&n["strokes"]).is_some();
    let small = r.h <= 120.0 && r.w * r.h < frame.w * frame.h * 0.4;
    let mut inner = boxes.to_vec();
    if drawn && small && matches!(n["type"].as_str(), Some("FRAME" | "INSTANCE" | "COMPONENT" | "RECTANGLE" | "GROUP")) {
        // (Corners rounded alike or not, a tab rounded on one side: its roundest corner. A border on some sides only,
        // a line under a field: drawn when any side has one.)
        let corners = n["rectangleCornerRadii"].as_array().map(|c| c.iter().filter_map(Value::as_f64).fold(0.0, f64::max));
        let radius = n["cornerRadius"].as_f64().or(corners).map(|v| v as f32);
        let sides = n["individualStrokeWeights"].as_object().map(|w| w.values().filter_map(Value::as_f64).fold(0.0, f64::max));
        let weight = sides.or(n["strokeWeight"].as_f64());
        let border = paint(&n["strokes"]).filter(|_| weight.is_none_or(|w| w > 0.0));
        inner.push(Control { rect: r, fill: fill(n), radius, border });
    }
    for c in n["children"].as_array().into_iter().flatten() {
        collect(c, origin, frame, &inner, skip, out);
    }
}

/// An element of the screen, in points.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub label: String,
    pub rect: Rect,
    /// Can be touched or typed into: its box is the control's, not its text's.
    pub control: bool,
    /// Typed into: the text it shows may be a placeholder or what was typed, not a label.
    pub editable: bool,
    /// A picture or an icon: no text to compare.
    pub icon: bool,
    pub color: Option<Rgb>,
    /// The control's colour.
    pub fill: Option<Rgb>,
    /// The control's corner radius and border colour (from the web page's styles).
    pub radius: Option<f32>,
    pub border: Option<Rgb>,
    pub size: Option<f32>,
    pub weight: Option<u32>,
    pub family: Option<String>,
    /// How its text is aligned in its box (web).
    pub align: Option<Align>,
}

/// The screen, in points.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub width: f32,
    pub height: f32,
    pub background: Option<Rgb>,
    pub items: Vec<Item>,
}

/// A difference between the screen and its design.
#[derive(Debug, Clone, PartialEq)]
pub enum Diff {
    Text { design: String, app: String },
    Missing(String),
    Extra(String),
    Align { text: String, design: Align, app: Align },
    Margin { text: String, design: f32, app: f32 },
    Size { text: String, what: &'static str, design: f32, app: f32 },
    Gap { from: String, to: String, design: f32, app: f32 },
    Order { first: String, then: String },
    Colour { text: String, what: &'static str, design: Rgb, app: Rgb },
    Background { design: Rgb, app: Rgb },
    Radius { text: String, design: f32, app: f32 },
    FontSize { text: String, design: f32, app: f32 },
    Weight { text: String, design: u32, app: u32 },
    Family { text: String, design: String, app: String },
}

fn short(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 40 { format!("{}…", one.chars().take(39).collect::<String>()) } else { one }
}

impl std::fmt::Display for Diff {
    /// One pattern for all: what differs, then the app's and the design's: `Height of "Pay": app 48 pt, design 40 pt`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = |v: &f32| format!("{}", (v * 10.0).round() / 10.0);
        let what = |w: &str| {
            let mut c = w.chars();
            c.next().map(|h| h.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        };
        match self {
            Diff::Text { design, app } => write!(f, "Text: app \"{}\", design \"{}\"", short(app), short(design)),
            Diff::Missing(t) => write!(f, "Missing from the app: \"{}\"", short(t)),
            Diff::Extra(t) => write!(f, "Not in the design: \"{}\"", short(t)),
            Diff::Align { text, design, app } => {
                write!(f, "Alignment of \"{}\": app {}, design {}", short(text), app.name(), design.name())
            }
            Diff::Margin { text, design, app } => {
                write!(f, "Left margin of \"{}\": app {} pt, design {} pt", short(text), n(app), n(design))
            }
            Diff::Size { text, what: w, design, app } => {
                write!(f, "{} of \"{}\": app {} pt, design {} pt", what(w), short(text), n(app), n(design))
            }
            Diff::Gap { from, to, design, app } => {
                write!(f, "Space between \"{}\" and \"{}\": app {} pt, design {} pt", short(from), short(to), n(app), n(design))
            }
            Diff::Order { first, then } => {
                write!(f, "Order: the design has \"{}\" before \"{}\", the app after it", short(first), short(then))
            }
            Diff::Colour { text, what: w, design, app } => {
                write!(f, "{} of \"{}\": app {}, design {}", what(w), short(text), app.hex(), design.hex())
            }
            Diff::Background { design, app } => write!(f, "Background: app {}, design {}", app.hex(), design.hex()),
            Diff::Radius { text, design, app } => {
                write!(f, "Corner radius of \"{}\": app {} pt, design {} pt", short(text), n(app), n(design))
            }
            Diff::FontSize { text, design, app } => {
                write!(f, "Font size of \"{}\": app {}, design {}", short(text), n(app), n(design))
            }
            Diff::Weight { text, design, app } => write!(f, "Font weight of \"{}\": app {app}, design {design}", short(text)),
            Diff::Family { text, design, app } => write!(f, "Font of \"{}\": app {app}, design {design}", short(text)),
        }
    }
}

/// What a comparison found.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Texts of the design (after `ignore`) with a letter or digit: the ones that tell screens apart.
    pub texts: usize,
    /// Of them, on the screen.
    pub matched: usize,
    /// The screen's texts with a letter or digit, but for icons, sample data and the further rows of a list.
    pub shown: usize,
    /// Of them, in the design.
    pub found: usize,
    pub diffs: Vec<Diff>,
}

impl Report {
    /// Does the screen look like the frame at all? Otherwise the step is on another screen, or links another frame.
    pub fn is_this_screen(&self) -> bool {
        self.texts < 3 || self.matched * 3 >= self.texts
    }

    /// Of several frames, is the screen this one? Also most of the screen is in it: a card or a sheet of another
    /// screen that shares two of its words is not it.
    pub fn is_this_one_of_several(&self) -> bool {
        self.is_this_screen() && (self.shown < 3 || self.found * 3 >= self.shown)
    }

    /// [`Self::is_this_one_of_several`] when the screen was told among `frames`, else [`Self::is_this_screen`].
    pub fn fits(&self, frames: usize) -> bool {
        if frames > 1 { self.is_this_one_of_several() } else { self.is_this_screen() }
    }
}

/// Two texts that share most of their words: one with another name in it.
fn same_words(a: &str, b: &str) -> bool {
    let words = |s: &str| s.split_whitespace().map(|w| w.to_lowercase()).collect::<Vec<_>>();
    let (a, b) = (words(a), words(b));
    let shared = a.iter().filter(|w| b.contains(w)).count();
    shared >= 2 && shared * 3 >= a.len().max(b.len()) * 2
}

/// A text worth naming when it is not in the design: two characters or more, or a number (a count on a badge). A
/// letter alone is mostly an avatar's initial, or a symbol drawn as text.
fn worded(label: &str) -> bool {
    let t = label.trim();
    t.chars().count() >= 2 || t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty()
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn ignored(text: &str, ignore: &[String]) -> bool {
    ignore.iter().any(|i| match i.strip_prefix('/').and_then(|r| r.strip_suffix('/')) {
        Some(re) => regex_lite::Regex::new(re).is_ok_and(|re| re.is_match(text.trim())),
        None => norm(i) == norm(text),
    })
}

/// Where a box sits across the screen: its position when it is narrow, else how its text is aligned in it.
fn align_of(r: &Rect, width: f32, text_align: Option<Align>) -> Option<Align> {
    if r.w >= width * 0.8 {
        return text_align;
    }
    if (r.cx() - width / 2.0).abs() <= (width * 0.03).max(4.0) {
        Some(Align::Centre)
    } else if r.cx() < width / 2.0 {
        Some(Align::Left)
    } else {
        Some(Align::Right)
    }
}

/// Compare the screen with the frame, colours with [`SAME_COLOUR`].
#[cfg(test)]
pub fn compare(frame: &Frame, seen: &Seen, ignore: &[String], tolerance: f32) -> Report {
    compare_with(frame, seen, ignore, tolerance, SAME_COLOUR)
}

/// Compare the screen with the frame: places and sizes within `tolerance` points, colours within `colours` (ΔE).
pub fn compare_with(frame: &Frame, seen: &Seen, ignore: &[String], tolerance: f32, colours: f32) -> Report {
    let texts: Vec<&Text> = frame.texts.iter().filter(|t| !ignored(&t.text, ignore)).collect();
    let items: Vec<&Item> = seen.items.iter().filter(|i| !i.label.trim().is_empty() && !ignored(&i.label, ignore)).collect();
    let rel = |y: f32, h: f32| if h > 0.0 { y / h } else { 0.0 };
    // 1. The same text, nearest in height on the screen.
    let mut used = vec![false; items.len()];
    let mut pairs: Vec<(usize, usize)> = vec![];
    let mut shared: Vec<usize> = vec![];
    let mut diffs = vec![];
    for (ti, t) in texts.iter().enumerate() {
        let want = norm(&t.text);
        let best = items
            .iter()
            .enumerate()
            .filter(|(i, it)| !used[*i] && !it.icon && norm(&it.label) == want)
            .min_by(|a, b| {
                let d = |it: &Item| (rel(it.rect.cy(), seen.height) - rel(t.rect.cy(), frame.height)).abs();
                d(a.1).total_cmp(&d(b.1))
            })
            .map(|(i, _)| i);
        if let Some(i) = best {
            used[i] = true;
            pairs.push((ti, i));
            let shown = items[i].label.split_whitespace().collect::<Vec<_>>().join(" ");
            let drawn = t.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if shown != drawn {
                diffs.push(Diff::Text { design: t.text.clone(), app: items[i].label.clone() });
            }
        }
    }
    // 2. A text that is a part of an element's label ("Anna, 555 0100" for a row read as one).
    let paired: Vec<usize> = pairs.iter().map(|p| p.0).collect();
    for (ti, t) in texts.iter().enumerate().filter(|(ti, _)| !paired.contains(ti)) {
        let want = norm(&t.text);
        // (Not an element matched whole already; one row may hold several texts of the design.)
        let part_of = |(i, it): &(usize, &&Item)| {
            !pairs.iter().any(|p| p.1 == *i) && !it.icon && it.label.split([',', '\n']).any(|p| norm(p) == want)
        };
        if let Some((i, _)) = items.iter().enumerate().find(part_of) {
            used[i] = true;
            shared.push(ti);
        }
    }
    // (The screen's texts that are not the design's: in the place of one of its texts, or not in it.)
    let mut elsewise: Vec<usize> = vec![];
    // 3. What is left: a text in the place of another differs; the rest is missing, or not in the design.
    // (A row whose label holds sample data, "Anna, 555 0100" when numbers are ignored, is neither paired nor extra.)
    let sample = |it: &Item| it.label.split([',', '\n']).any(|p| !p.trim().is_empty() && ignored(p, ignore));
    let mut left: Vec<usize> =
        (0..items.len()).filter(|i| !used[*i] && !items[*i].icon && worded(&items[*i].label) && !sample(items[*i])).collect();
    for (ti, t) in texts.iter().enumerate() {
        if pairs.iter().any(|p| p.0 == ti) || shared.contains(&ti) {
            continue;
        }
        // (Most of its words, wherever it is: "Call Anna now" for "Call Sam now". Else in its place: as far
        // from the top, or from the bottom, or as far down the screen, on a screen of another height.)
        let alike = left.iter().copied().find(|i| same_words(&items[*i].label, &t.text));
        let far = |i: usize| {
            let (r, d) = (items[i].rect, t.rect);
            let down = (rel(r.cy(), seen.height) - rel(d.cy(), frame.height)).abs() * frame.height;
            let at = rel(d.cy(), frame.height);
            let top = if at < 0.5 { (r.cy() - d.cy()).abs() } else { f32::MAX };
            let bottom = if at > 0.5 { ((seen.height - r.cy()) - (frame.height - d.cy())).abs() } else { f32::MAX };
            top.min(bottom).min(down)
        };
        let near = alike.or_else(|| {
            left.iter()
                .copied()
                // (Not a small control: an icon such as Back is no text in another's place.)
                .filter(|i| !(items[*i].control && items[*i].rect.w <= 44.0 && items[*i].rect.h <= 44.0))
                .filter(|i| far(*i) <= 40.0 && (rel(items[*i].rect.cx(), seen.width) - rel(t.rect.cx(), frame.width)).abs() <= 0.25)
                .min_by(|a, b| far(*a).total_cmp(&far(*b)))
        });
        match near {
            Some(i) => {
                left.retain(|x| *x != i);
                elsewise.push(i);
                diffs.push(Diff::Text { design: t.text.clone(), app: items[i].label.clone() });
            }
            None => diffs.push(Diff::Missing(t.text.clone())),
        }
    }
    // (A text the design has, again in the same column further down, is a row of a list. In the same place, it is
    // drawn twice.)
    let row_of_list = |it: &Item| {
        pairs.iter().any(|&(_, j)| {
            let o = items[j];
            norm(&o.label) == norm(&it.label)
                && (o.rect.x - it.rect.x).abs() <= tolerance * 2.0
                && (o.rect.cy() - it.rect.cy()).abs() > it.rect.h / 2.0
        })
    };
    for i in left {
        // (A small control without a text of the design is an icon: Back, Search, Close. A text the design has once
        // and the screen more often is a list, whose design shows one row.)
        let it = items[i];
        if !(it.control && it.rect.w <= 44.0 && it.rect.h <= 44.0) && !row_of_list(it) {
            elsewise.push(i);
            diffs.push(Diff::Extra(it.label.clone()));
        }
    }
    // 4. How each matched text sits, and what it looks like.
    for &(ti, i) in &pairs {
        let (t, it) = (texts[ti], items[i]);
        let control = t.control.as_ref().filter(|_| it.control);
        let design_box = control.map_or(t.rect, |c| c.rect);
        // (In a wide control, where its text sits in it. A phone does not say how a field aligns its text.)
        let inside = control.map(|c| {
            if (t.rect.cx() - c.rect.cx()).abs() <= c.rect.w * 0.1 {
                Align::Centre
            } else if t.rect.cx() < c.rect.cx() {
                Align::Left
            } else {
                Align::Right
            }
        });
        let design_align = align_of(&design_box, frame.width, inside.or(t.align));
        let app_align = align_of(&it.rect, seen.width, if it.control && !it.editable { Some(Align::Centre) } else { it.align });
        if let (Some(d), Some(a)) = (design_align, app_align) {
            if d != a {
                diffs.push(Diff::Align { text: t.text.clone(), design: d, app: a });
            } else if d == Align::Left
                && (control.is_some() || !it.control)
                && design_box.w < frame.width * 0.8
                && it.rect.w < seen.width * 0.8
                && (design_box.x - it.rect.x).abs() > tolerance
            {
                diffs.push(Diff::Margin { text: t.text.clone(), design: design_box.x, app: it.rect.x });
            }
        }
        // (A phone gives a field's line of text, not the box drawn around it: its size is not known.)
        let text_only = it.editable && it.rect.h <= 30.0 && control.is_some_and(|c| c.rect.h > it.rect.h);
        // (A box around several texts is the field's, not the "Verify" link's in it.)
        let in_it = control.is_some_and(|c| {
            texts.iter().filter(|o| o.control.as_ref().is_some_and(|oc| oc.rect == c.rect)).count() > 1
                && !it.editable
                && (c.rect.h - it.rect.h).abs() > tolerance
        });
        if let Some(c) = control.filter(|_| !in_it) {
            if !text_only && (c.rect.h - it.rect.h).abs() > tolerance {
                diffs.push(Diff::Size { text: t.text.clone(), what: "height", design: c.rect.h, app: it.rect.h });
            }
            // (On a wider or narrower screen than the design's, a control may stretch with it, by as much at most.)
            let stretch = seen.width - frame.width;
            let (least, most) = (c.rect.w + stretch.min(0.0), c.rect.w + stretch.max(0.0));
            if !text_only && c.rect.w <= frame.width * 0.85 && (it.rect.w < least - tolerance || it.rect.w > most + tolerance) {
                diffs.push(Diff::Size { text: t.text.clone(), what: "width", design: c.rect.w, app: it.rect.w });
            }
            if let (Some(d), Some(a)) = (c.fill, it.fill) {
                if d.delta_e(&a) > colours {
                    diffs.push(Diff::Colour { text: t.text.clone(), what: "colour", design: d, app: a });
                }
            }
            if let (Some(d), Some(a)) = (c.border, it.border) {
                if d.delta_e(&a) > colours {
                    diffs.push(Diff::Colour { text: t.text.clone(), what: "border", design: d, app: a });
                }
            }
            if let (Some(d), Some(a)) = (c.radius, it.radius) {
                // (A radius past half the height draws the same pill.)
                let pill = |r: f32| r.min(c.rect.h.min(it.rect.h) / 2.0);
                if (pill(d) - pill(a)).abs() > 2.0 {
                    diffs.push(Diff::Radius { text: t.text.clone(), design: d, app: a });
                }
            }
        }
        if let (Some(d), Some(a), false) = (t.color, it.color, it.editable) {
            if d.delta_e(&a) > colours {
                diffs.push(Diff::Colour { text: t.text.clone(), what: "text colour", design: d, app: a });
            }
        }
        if let (Some(d), Some(a)) = (t.size, it.size) {
            if (d - a).abs() >= 1.0 {
                diffs.push(Diff::FontSize { text: t.text.clone(), design: d, app: a });
            }
        }
        if let (Some(d), Some(a)) = (t.weight, it.weight) {
            if d.abs_diff(a) >= 100 {
                diffs.push(Diff::Weight { text: t.text.clone(), design: d, app: a });
            }
        }
        if let (Some(d), Some(a)) = (&t.family, &it.family) {
            let families: Vec<String> = a.split(',').map(|f| f.trim().trim_matches(['"', '\'']).to_string()).collect();
            let first = families.first().cloned().unwrap_or_default();
            // (The design's font anywhere in the list: the first ones may be what a computer without it falls back
            // from. The system font has many names.)
            let system = |f: &str| {
                let f = f.to_lowercase();
                ["system-ui", "-apple-system", "blinkmacsystemfont", "sf pro", "san francisco", ".sf ns"].iter().any(|s| f.starts_with(s))
            };
            let same = families.iter().any(|f| f.eq_ignore_ascii_case(d.trim()) || (system(f) && system(d)));
            if !same {
                diffs.push(Diff::Family { text: t.text.clone(), design: d.clone(), app: first });
            }
        }
    }
    // 5. Neighbours: in the same order, as far apart (centre to centre).
    let mut order: Vec<(usize, usize)> = pairs.clone();
    order.sort_by(|a, b| texts[a.0].rect.cy().total_cmp(&texts[b.0].rect.cy()));
    let centre = |ti: usize, i: usize| -> (f32, f32) {
        let (t, it) = (texts[ti], items[i]);
        let d = t.control.as_ref().filter(|_| it.control).map_or(t.rect.cy(), |c| c.rect.cy());
        (d, it.rect.cy())
    };
    for w in order.windows(2) {
        let ((d1, a1), (d2, a2)) = (centre(w[0].0, w[0].1), centre(w[1].0, w[1].1));
        let (dd, da) = (d2 - d1, a2 - a1);
        if dd > 2.0 && da < -2.0 {
            diffs.push(Diff::Order { first: texts[w[0].0].text.clone(), then: texts[w[1].0].text.clone() });
        } else if dd > 2.0 && dd < NEIGHBOURS && (dd - da).abs() > tolerance {
            diffs.push(Diff::Gap { from: texts[w[0].0].text.clone(), to: texts[w[1].0].text.clone(), design: dd, app: da });
        }
    }
    if let (Some(d), Some(a)) = (frame.background, seen.background) {
        if d.delta_e(&a) > colours {
            diffs.insert(0, Diff::Background { design: d, app: a });
        }
    }
    // (Only texts with a letter or digit tell screens apart: a "*" or "•" of a masked number or a code's boxes is on
    // many screens, and as a part of a label, "Member card, *, *, *, 4821", one row would match every one of them.)
    let telling = |ti: &usize| texts[*ti].text.chars().any(char::is_alphanumeric);
    let matched = pairs.iter().map(|p| p.0).chain(shared.iter().copied()).filter(telling).count();
    // (And the other way: of the screen's texts, the ones of the design. Icons, sample data and the further rows of a
    // list are neither.)
    let telling_item = |i: &usize| items[*i].label.chars().any(char::is_alphanumeric);
    let found = (0..items.len()).filter(|i| used[*i]).filter(telling_item).count();
    let shown = found + elsewise.iter().filter(|i| telling_item(i)).count();
    Report { texts: (0..texts.len()).filter(telling).count(), matched, shown, found, diffs }
}

/// The colour most of a part of a picture has.
pub fn main_colour(img: &image::RgbImage, x: u32, y: u32, w: u32, h: u32) -> Option<Rgb> {
    let mut counts: std::collections::HashMap<(u8, u8, u8), (u32, [u64; 3])> = std::collections::HashMap::new();
    for py in y..(y + h).min(img.height()) {
        for px in x..(x + w).min(img.width()) {
            let p = img.get_pixel(px, py).0;
            let e = counts.entry((p[0] >> 4, p[1] >> 4, p[2] >> 4)).or_default();
            e.0 += 1;
            for (sum, v) in e.1.iter_mut().zip(p) {
                *sum += v as u64;
            }
        }
    }
    let (_, (n, sum)) = counts.into_iter().max_by_key(|(_, (n, _))| *n)?;
    Some(Rgb((sum[0] / n as u64) as u8, (sum[1] / n as u64) as u8, (sum[2] / n as u64) as u8))
}

/// The colour of a text drawn in a part of a picture: of the pixels far from its background, the commonest. (Not the
/// farthest: a border or a shadow at the edge is often farther than the text, and its smoothed edges are many.)
pub fn ink_colour(img: &image::RgbImage, x: u32, y: u32, w: u32, h: u32) -> Option<Rgb> {
    // (Inside the edge, where a border of the element would be.)
    let edge = (w.min(h) / 10).clamp(1, 3);
    let (x, y, w, h) = (x + edge, y + edge, w.saturating_sub(2 * edge).max(1), h.saturating_sub(2 * edge).max(1));
    let bg = main_colour(img, x, y, w, h)?;
    let mut px: Vec<(f32, [u8; 3])> = vec![];
    for py in y..(y + h).min(img.height()) {
        for pxx in x..(x + w).min(img.width()) {
            let p = img.get_pixel(pxx, py).0;
            px.push((Rgb(p[0], p[1], p[2]).dist(&bg), p));
        }
    }
    let far = px.iter().map(|p| p.0).fold(0.0, f32::max);
    if far < 60.0 {
        return None;
    }
    let mut counts: std::collections::HashMap<(u8, u8, u8), (u32, [u64; 3])> = std::collections::HashMap::new();
    for (_, p) in px.iter().filter(|(d, _)| *d >= far * 0.6) {
        let e = counts.entry((p[0] >> 4, p[1] >> 4, p[2] >> 4)).or_default();
        e.0 += 1;
        for (sum, v) in e.1.iter_mut().zip(p) {
            *sum += *v as u64;
        }
    }
    let (_, (n, sum)) = counts.into_iter().max_by_key(|(_, (n, _))| *n)?;
    Some(Rgb((sum[0] / n as u64) as u8, (sum[1] / n as u64) as u8, (sum[2] / n as u64) as u8))
}

fn api() -> String {
    std::env::var(API_VAR).unwrap_or_else(|_| API.to_string()).trim_end_matches('/').to_string()
}

/// Where the design of a frame is kept: `<file>_<node>` and an extension.
fn kept(workspace: &Path, link: &Link, ext: &str) -> std::path::PathBuf {
    workspace.join("designs").join(format!("{}_{}.{ext}", link.file, link.node.replace([':', ';'], "-")))
}

/// The version of the Figma file, when the token may read it (scope `file_metadata:read`). Figma allows many more
/// of these than reads of a frame, of which a View or Collab seat gets only a few.
/// An error only when Figma said to wait: then the frame is not asked for either.
fn version(link: &Link, vars: &std::collections::HashMap<String, String>) -> Result<Option<String>> {
    match fetch(&format!("{}/v1/files/{}/meta", api(), link.file), vars) {
        Ok(v) => Ok(v["file"]["version"].as_str().or_else(|| v["file"]["last_touched_at"].as_str()).map(str::to_string)),
        Err(e) if e.downcast_ref::<Busy>().is_some() => Err(e),
        Err(_) => Ok(None),
    }
}

/// Figma said to wait (429): for how long, and whether the token is of a seat with few reads.
#[derive(Debug)]
struct Busy {
    secs: Option<u64>,
    few: bool,
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let when = self.secs.map_or("for now".to_string(), |s| format!("for {}", wait_words(s)));
        let why = if self.few {
            ": the token is of a View or Collab seat, which Figma allows only a few reads of a design (a Dev or Full \
             seat's token has many more; adding the scope File metadata: read-only saves reads)"
        } else {
            ""
        };
        write!(f, "Figma allows no more reads with this token {when} (429: too many requests){why}")
    }
}

impl std::error::Error for Busy {}

/// Which token Figma said to wait to, without keeping the token: a hash of it.
fn token_key(vars: &std::collections::HashMap<String, String>) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::util::lookup_var(TOKEN_VAR, vars).unwrap_or_default().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Until when Figma said to wait to this token (`designs/figma-wait`): no request is sent before then.
fn waiting(workspace: &Path, key: &str) -> Option<Busy> {
    let kept = std::fs::read_to_string(workspace.join("designs").join("figma-wait")).ok()?;
    let mut w = kept.split_whitespace();
    let (until, who, few) = (w.next()?.parse::<u64>().ok()?, w.next()?, w.next() == Some("few"));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    (who == key && until > now).then(|| Busy { secs: Some(until - now), few })
}

fn remember_wait(workspace: &Path, key: &str, e: &anyhow::Error) {
    let Some(b) = e.downcast_ref::<Busy>() else { return };
    let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else { return };
    // (Without a time from Figma, a minute.)
    let until = now.as_secs() + b.secs.unwrap_or(60);
    crate::config::ensure_workspace_dir(workspace);
    let _ = std::fs::create_dir_all(workspace.join("designs"));
    let _ = std::fs::write(workspace.join("designs").join("figma-wait"), format!("{until} {key} {}", if b.few { "few" } else { "-" }));
}

/// The design's frame: Figma's answer, read again after [`FRESH_SECS`] only when the file changed (or its version
/// can't be read), and from the cache when Figma can't be reached. The note says when a cached one was used.
pub fn load(workspace: &Path, link: &Link, vars: &std::collections::HashMap<String, String>) -> Result<(Value, Option<String>)> {
    let file = kept(workspace, link, "json");
    let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    let cached = || -> Option<Value> { serde_json::from_slice(&std::fs::read(&file).ok()?).ok() };
    if age.is_some_and(|a| a.as_secs() < FRESH_SECS) {
        if let Some(v) = cached() {
            return Ok((v, None));
        }
    }
    let unread = |e: anyhow::Error| match cached() {
        Some(v) => Ok((v, Some(format!("Figma could not be read ({e:#}): the design of {} saved earlier was used.", link.node)))),
        None => Err(e),
    };
    // (While Figma said to wait, it is not asked: each request would only be refused, and may lengthen the wait.)
    let key = token_key(vars);
    if let Some(b) = waiting(workspace, &key) {
        return unread(b.into());
    }
    let seen_version = std::fs::read_to_string(kept(workspace, link, "version")).ok();
    let now = match version(link, vars) {
        Ok(v) => v,
        Err(e) => {
            remember_wait(workspace, &key, &e);
            return unread(e);
        }
    };
    if let (Some(was), Some(is), Some(v)) = (&seen_version, &now, cached()) {
        if was == is {
            // (Unchanged: fresh again for a while.)
            let _ = std::fs::File::options().append(true).open(&file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            return Ok((v, None));
        }
    }
    let url = format!("{}/v1/files/{}/nodes?ids={}", api(), link.file, link.node);
    match fetch(&url, vars) {
        Ok(v) => {
            crate::config::ensure_workspace_dir(workspace);
            let _ = std::fs::create_dir_all(workspace.join("designs"));
            let _ = std::fs::write(&file, serde_json::to_vec(&v).unwrap_or_default());
            let _ = std::fs::remove_file(kept(workspace, link, "png"));
            match &now {
                Some(n) => drop(std::fs::write(kept(workspace, link, "version"), n)),
                None => drop(std::fs::remove_file(kept(workspace, link, "version"))),
            }
            Ok((v, None))
        }
        Err(e) => {
            remember_wait(workspace, &key, &e);
            unread(e)
        }
    }
}

/// A picture of the frame (PNG), for the report: kept until the design changes. Best effort: none when Figma does
/// not give one.
pub fn picture(workspace: &Path, link: &Link, vars: &std::collections::HashMap<String, String>) -> Option<Vec<u8>> {
    let file = kept(workspace, link, "png");
    if let Ok(p) = std::fs::read(&file) {
        return Some(p);
    }
    let url = format!("{}/v1/images/{}?ids={}&format=png&scale=2", api(), link.file, link.node);
    let v = fetch(&url, vars).ok()?;
    let at = v["images"][&link.node].as_str()?.to_string();
    let p = get_bytes(&at).ok()?;
    let _ = std::fs::write(&file, &p);
    Some(p)
}

/// How long Figma asks to wait, in words.
fn wait_words(secs: u64) -> String {
    match secs {
        0..=90 => format!("{secs} s"),
        91..=5400 => format!("{} min", secs.div_ceil(60)),
        5401..=172_800 => format!("{} h", secs.div_ceil(3600)),
        _ => format!("{} days", secs.div_ceil(86_400)),
    }
}

#[cfg(feature = "design")]
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(std::time::Duration::from_secs(60))).build().into()
}

#[cfg(feature = "design")]
fn fetch(url: &str, vars: &std::collections::HashMap<String, String>) -> Result<Value> {
    let token = crate::util::lookup_var(TOKEN_VAR, vars).with_context(|| crate::util::missing_var_help(TOKEN_VAR))?;
    let mut resp = agent().get(url).header("X-Figma-Token", &token).call().context("Figma did not answer")?;
    let status = resp.status().as_u16();
    let header = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    let (wait, seat) = (header("retry-after").and_then(|v| v.trim().parse::<u64>().ok()), header("x-figma-rate-limit-type"));
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    match status {
        200 => serde_json::from_str(&body).context("Figma's answer is not JSON"),
        403 => bail!("Figma refused the token (403): it needs the scope File content: read-only, and access to this file"),
        404 => bail!("Figma has no such file (404): check the link"),
        429 => Err(Busy { secs: wait, few: seat.as_deref() == Some("low") }.into()),
        s => bail!("Figma answered {s}: {}", crate::util::truncate(&body, 200)),
    }
}

#[cfg(feature = "design")]
fn get_bytes(url: &str) -> Result<Vec<u8>> {
    let mut resp = agent().get(url).call()?;
    if resp.status().as_u16() != 200 {
        bail!("{}", resp.status());
    }
    Ok(resp.body_mut().with_config().limit(50 << 20).read_to_vec()?)
}

#[cfg(not(feature = "design"))]
fn fetch(_url: &str, _vars: &std::collections::HashMap<String, String>) -> Result<Value> {
    bail!("this graphene was built without the `design` feature, which reads Figma")
}

#[cfg(not(feature = "design"))]
fn get_bytes(_url: &str) -> Result<Vec<u8>> {
    bail!("built without the `design` feature")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[allow(clippy::too_many_arguments)]
    fn text(id: &str, s: &str, x: f32, y: f32, w: f32, h: f32, color: [f64; 3], size: f64, weight: f64, align: &str) -> Value {
        json!({"id": id, "type": "TEXT", "name": s, "characters": s,
            "absoluteBoundingBox": {"x": 1000.0 + x, "y": 2000.0 + y, "width": w, "height": h},
            "fills": [{"type": "SOLID", "color": {"r": color[0], "g": color[1], "b": color[2], "a": 1.0}}],
            "style": {"fontFamily": "Inter", "fontSize": size, "fontWeight": weight, "textAlignHorizontal": align}})
    }

    /// A made-up sign-in screen, 375 × 812, at (1000, 2000) on its canvas.
    fn sign_in() -> Value {
        let dark = [0.1, 0.1, 0.1];
        json!({"nodes": {"1:2": {"document": {
        "id": "1:2", "type": "FRAME", "name": "Sign in",
        "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 812.0},
        "fills": [{"type": "SOLID", "color": {"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0}}],
        "children": [
            {"id": "1:3", "type": "FRAME", "name": "Status Bar", "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 44.0},
             "children": [text("1:4", "9:41", 20.0, 14.0, 30.0, 16.0, dark, 15.0, 500.0, "LEFT")]},
            text("1:5", "Welcome back", 16.0, 100.0, 140.0, 24.0, dark, 20.0, 600.0, "LEFT"),
            text("1:6", "Sign in to continue", 16.0, 128.0, 150.0, 20.0, [0.4, 0.4, 0.4], 14.0, 400.0, "LEFT"),
            {"id": "1:7", "type": "INSTANCE", "name": "Button", "absoluteBoundingBox": {"x": 1016.0, "y": 2400.0, "width": 343.0, "height": 48.0},
             "fills": [{"type": "SOLID", "color": {"r": 0.2, "g": 0.4, "b": 1.0, "a": 1.0}}], "cornerRadius": 24.0,
             "children": [text("1:8", "Sign in", 160.0, 414.0, 55.0, 20.0, [1.0, 1.0, 1.0], 16.0, 600.0, "CENTER")]},
            text("1:9", "Jane Doe", 16.0, 200.0, 80.0, 20.0, dark, 14.0, 400.0, "LEFT"),
            {"id": "1:10", "type": "TEXT", "name": "hidden", "visible": false, "characters": "Secret",
             "absoluteBoundingBox": {"x": 1016.0, "y": 2300.0, "width": 50.0, "height": 20.0}}
        ]}}}})
    }

    fn frame() -> Frame {
        Frame::from_nodes(&sign_in(), &Link { file: "F".into(), node: "1:2".into() }, &[]).unwrap()
    }

    fn item(label: &str, x: f32, y: f32, w: f32, h: f32) -> Item {
        Item { label: label.into(), rect: Rect { x, y, w, h }, ..Default::default() }
    }

    /// The screen as the design has it, 420 wide (and taller): no differences.
    fn as_designed() -> Seen {
        Seen {
            width: 420.0,
            height: 912.0,
            background: Some(Rgb(255, 255, 255)),
            items: vec![
                item("Welcome back", 16.0, 120.0, 140.0, 24.0),
                item("Sign in to continue", 16.0, 148.0, 150.0, 20.0),
                item("Jane Doe", 16.0, 220.0, 80.0, 20.0),
                Item { control: true, fill: Some(Rgb(51, 102, 255)), ..item("Sign in", 16.0, 420.0, 388.0, 48.0) },
                Item { control: true, ..item("Back", 16.0, 60.0, 24.0, 24.0) },
            ],
        }
    }

    /// A copy of a layer `dx` to the right, its ids marked, and dark: a black background and white texts.
    fn moved(n: &Value, dx: f64, mark: &str, dark: bool) -> Value {
        let mut n = n.clone();
        if let Some(x) = n["absoluteBoundingBox"]["x"].as_f64() {
            n["absoluteBoundingBox"]["x"] = json!(x + dx);
        }
        if let Some(id) = n["id"].as_str() {
            n["id"] = json!(format!("{mark}{id}"));
        }
        if dark && n["fills"].is_array() {
            let c = if n["type"] == "TEXT" { 1.0 } else { 0.05 };
            n["fills"] = json!([{"type": "SOLID", "color": {"r": c, "g": c, "b": c, "a": 1.0}}]);
        }
        if let Some(kids) = n["children"].as_array() {
            n["children"] = Value::Array(kids.iter().map(|k| moved(k, dx, mark, dark)).collect());
        }
        n
    }

    /// A section as the graphene plugin sends it: the sign-in screen light and dark, an orders screen, a chip that
    /// says "Sign in", and a hidden old frame.
    fn section() -> Value {
        let light = sign_in()["nodes"]["1:2"]["document"].clone();
        let dark = moved(&light, 400.0, "d", true);
        let orders = json!({"id": "5:1", "type": "FRAME", "name": "Orders",
            "absoluteBoundingBox": {"x": 1800.0, "y": 2000.0, "width": 375.0, "height": 812.0},
            "children": [moved(&text("5:2", "Your orders", 16.0, 100.0, 140.0, 24.0, [0.1, 0.1, 0.1], 20.0, 600.0, "LEFT"), 800.0, "", false),
                         moved(&text("5:3", "Welcome back", 16.0, 300.0, 140.0, 24.0, [0.1, 0.1, 0.1], 20.0, 600.0, "LEFT"), 800.0, "", false)]});
        let chip = json!({"id": "6:1", "type": "COMPONENT", "name": "Chip",
            "absoluteBoundingBox": {"x": 2200.0, "y": 2000.0, "width": 80.0, "height": 32.0},
            "children": [moved(&text("6:2", "Sign in", 10.0, 6.0, 55.0, 20.0, [0.1, 0.1, 0.1], 14.0, 400.0, "LEFT"), 1200.0, "", false)]});
        let old = json!({"id": "7:1", "type": "FRAME", "name": "Old", "visible": false,
            "absoluteBoundingBox": {"x": 2400.0, "y": 2000.0, "width": 375.0, "height": 812.0},
            "children": [moved(&text("7:2", "Welcome back", 16.0, 100.0, 140.0, 24.0, [0.1, 0.1, 0.1], 20.0, 600.0, "LEFT"), 1400.0, "", false)]});
        json!({"nodes": {"0:1": {"document": {"id": "0:1", "type": "SECTION", "name": "Screens",
            "children": [light, dark, orders, chip, old]}}}})
    }

    #[test]
    fn a_section_holds_its_screens_and_the_screen_finds_its_own() {
        let frames = frames(&section(), &[]).unwrap();
        let names: Vec<&str> = frames.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Sign in", "Sign in", "Orders", "Chip"]);
        assert_eq!(frames[1].id, "d1:2");
        assert!(frames[1].background.unwrap().is_dark() && !frames[0].background.unwrap().is_dark());
        // A light screen: the light frame, also when the device's mode is not known (its colours tell).
        let mut seen = as_designed();
        for it in &mut seen.items {
            it.color = Some(Rgb(26, 26, 26));
        }
        for mode in [Some(false), None] {
            let (k, r) = pick(&frames, &seen, &[], 4.0, SAME_COLOUR, mode, "").unwrap();
            assert_eq!((frames[k].id.as_str(), r.is_this_screen()), ("1:2", true), "{mode:?}");
        }
        // In dark mode the dark one, though the texts are the same.
        let (k, _) = pick(&frames, &seen, &[], 4.0, SAME_COLOUR, Some(true), "").unwrap();
        assert_eq!(frames[k].id, "d1:2");
        // A screen with another's texts: the frame that has them, not the chip that shares one.
        seen.items = vec![item("Your orders", 16.0, 120.0, 140.0, 24.0), item("Welcome back", 16.0, 320.0, 140.0, 24.0)];
        let (k, _) = pick(&frames, &seen, &[], 4.0, SAME_COLOUR, None, "").unwrap();
        assert_eq!(frames[k].name, "Orders");
        // Layers left out by name: frames too.
        let fewer = super::frames(&section(), &["orders".into()]).unwrap();
        assert!(fewer.iter().all(|f| f.name != "Orders"));
    }

    #[test]
    fn a_board_of_screens_is_not_a_screen_but_a_screen_of_frames_is() {
        let light = sign_in()["nodes"]["1:2"]["document"].clone();
        let board = json!({"nodes": {"9:1": {"document": {"id": "9:1", "type": "FRAME", "name": "Board",
            "absoluteBoundingBox": {"x": 900.0, "y": 1900.0, "width": 1000.0, "height": 1000.0},
            "children": [light.clone(), moved(&light, 400.0, "b", false)]}}}});
        assert_eq!(frames(&board, &[]).unwrap().len(), 2);
        // (A screen whose header and list are frames of their own is one screen.)
        assert_eq!(frames(&sign_in(), &[]).unwrap().len(), 1);
        assert!(frames(&json!({"nodes": {}}), &[]).is_err());
    }

    #[test]
    fn links_to_a_frame_are_read() {
        let l = Link::parse("https://www.figma.com/design/AbC123/My-App?node-id=12-345&t=x").unwrap();
        assert_eq!(l, Link { file: "AbC123".into(), node: "12:345".into() });
        assert_eq!(Link::parse("https://www.figma.com/file/K/Name?node-id=1%3A2").unwrap().node, "1:2");
        assert_eq!(Link::parse("https://www.figma.com/design/K/branch/B7/Name?node-id=3-4").unwrap().file, "B7");
        assert!(Link::parse("https://www.figma.com/design/K/Name").unwrap_err().to_string().contains("Copy link to selection"));
        assert!(Link::parse("https://example.com/x").is_err());
        assert!(Link::parse("https://www.figma.com/design/K/Name?node-id=1/../2").is_err());
    }

    #[test]
    fn a_frame_is_read_without_its_status_bar_and_hidden_layers() {
        let f = frame();
        assert_eq!((f.width, f.height, f.name.as_str()), (375.0, 812.0, "Sign in"));
        assert_eq!(f.background, Some(Rgb(255, 255, 255)));
        let names: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(names, vec!["Welcome back", "Sign in to continue", "Jane Doe", "Sign in"]);
        let button = f.texts.iter().find(|t| t.text == "Sign in").unwrap();
        assert_eq!(button.rect.x, 160.0, "relative to the frame");
        assert_eq!(button.control.as_ref().map(|c| (c.rect.h, c.fill)), Some((48.0, Some(Rgb(51, 102, 255)))));
        let skipped = Frame::from_nodes(&sign_in(), &Link { file: "F".into(), node: "1:2".into() }, &["Button".into()]).unwrap();
        assert!(!skipped.texts.iter().any(|t| t.text == "Sign in"), "ignore_layers leaves out what the layer holds");
    }

    /// Two tabs in a bar: the chosen one has a box, the other only its text. The bar is no control of either.
    #[test]
    fn the_bar_around_two_tabs_is_not_a_tab() {
        let ink = [0.1, 0.1, 0.1];
        let answer = json!({"nodes": {"1:2": {"document": {
        "id": "1:2", "type": "FRAME", "name": "Tabs",
        "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 812.0},
        "children": [
            {"id": "1:3", "type": "FRAME", "name": "Tab bar", "absoluteBoundingBox": {"x": 1016.0, "y": 2100.0, "width": 343.0, "height": 44.0},
             "fills": [{"type": "SOLID", "color": {"r": 0.9, "g": 0.9, "b": 0.9, "a": 1.0}}],
             "children": [
                {"id": "1:4", "type": "FRAME", "name": "Chosen", "absoluteBoundingBox": {"x": 1020.0, "y": 2104.0, "width": 167.0, "height": 36.0},
                 "fills": [{"type": "SOLID", "color": {"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0}}],
                 "children": [text("1:5", "Mine", 80.0, 112.0, 40.0, 20.0, ink, 14.0, 500.0, "CENTER")]},
                text("1:6", "Shared", 250.0, 112.0, 50.0, 20.0, ink, 14.0, 500.0, "CENTER")
             ]}
        ]}}}});
        let f = Frame::from_nodes(&answer, &Link { file: "F".into(), node: "1:2".into() }, &[]).unwrap();
        let tab = |s: &str| f.texts.iter().find(|t| t.text == s).unwrap().control.as_ref().map(|c| c.rect.w);
        assert_eq!((tab("Mine"), tab("Shared")), (Some(167.0), None));
        // Without a box for the chosen tab either, the bar is neither tab's.
        let mut bare = answer.clone();
        let bar = &mut bare["nodes"]["1:2"]["document"]["children"][0]["children"];
        bar[0] = bar[0]["children"][0].clone();
        let f2 = Frame::from_nodes(&bare, &Link { file: "F".into(), node: "1:2".into() }, &[]).unwrap();
        assert!(f2.texts.iter().all(|t| t.control.is_none()), "{:?}", f2.texts);
        // On a screen 420 wide the tabs are wider, and the second one sits on the right as in the design.
        let seen = Seen {
            width: 420.0,
            height: 912.0,
            background: None,
            items: vec![
                Item { control: true, ..item("Mine", 20.0, 104.0, 190.0, 36.0) },
                Item { control: true, ..item("Shared", 210.0, 104.0, 190.0, 36.0) },
            ],
        };
        let r = compare(&f, &seen, &[], 4.0);
        assert_eq!(r.diffs, vec![], "{:?}", r.diffs.iter().map(ToString::to_string).collect::<Vec<_>>());
        // Narrower than the design's, on a wider screen, is still a difference.
        let mut narrow = seen.clone();
        narrow.items[0].rect.w = 150.0;
        let r = compare(&f, &narrow, &[], 4.0);
        assert_eq!(r.diffs.iter().map(ToString::to_string).collect::<Vec<_>>(), vec!["Width of \"Mine\": app 150 pt, design 167 pt"]);
    }

    #[test]
    fn a_screen_as_designed_has_no_differences() {
        let r = compare(&frame(), &as_designed(), &[], 4.0);
        assert_eq!(r.diffs, vec![], "{:?}", r.diffs.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!((r.matched, r.texts), (4, 4));
        assert!(r.is_this_screen());
    }

    #[test]
    fn each_difference_is_named_with_both_values() {
        let mut s = as_designed();
        s.background = Some(Rgb(230, 230, 240)); // (#FAFAFA would be within the colour tolerance)
        s.items[0] = item("Welcome back", 140.0, 120.0, 140.0, 24.0); // centred
        s.items[1] = Item { color: Some(Rgb(200, 200, 200)), ..item("Sign in to continue", 16.0, 160.0, 150.0, 20.0) };
        s.items[2] = item("Anna Smith", 16.0, 220.0, 80.0, 20.0);
        s.items[3] = Item { control: true, fill: Some(Rgb(0, 0, 0)), ..item("Sign in", 16.0, 420.0, 388.0, 56.0) };
        s.items.push(item("Forgot password?", 16.0, 500.0, 150.0, 20.0));
        s.items.push(Item { control: true, ..item("Sign in", 16.0, 600.0, 388.0, 48.0) }); // a list's next row
        let r = compare(&frame(), &s, &[], 4.0);
        let lines: Vec<String> = r.diffs.iter().map(ToString::to_string).collect();
        let has = |want: &str| assert!(lines.iter().any(|l| l.contains(want)), "no {want:?} in {lines:#?}");
        has("Alignment of \"Welcome back\": app centred, design left-aligned");
        has("Space between \"Welcome back\" and \"Sign in to continue\": app 38 pt, design 26 pt");
        has("Text colour of \"Sign in to continue\": app #C8C8C8, design #666666");
        has("Text: app \"Anna Smith\", design \"Jane Doe\"");
        has("Height of \"Sign in\": app 56 pt, design 48 pt");
        has("Colour of \"Sign in\": app #000000, design #3366FF");
        has("Not in the design: \"Forgot password?\"");
        has("Background: app #E6E6F0, design #FFFFFF");
        assert!(!lines.iter().any(|l| l.contains("\"Back\"")), "a small icon control is no extra text: {lines:#?}");
        assert!(!lines.iter().any(|l| l == "Not in the design: \"Sign in\""), "a repeated text of the design is a list: {lines:#?}");
    }

    #[test]
    fn sample_data_and_small_differences_are_left_alone() {
        let mut s = as_designed();
        s.items[2] = item("Anna Smith", 16.0, 220.0, 80.0, 20.0);
        s.items[1] = item("Sign in to continue", 18.0, 150.0, 150.0, 20.0); // 2 pt: within the tolerance
        let r = compare(&frame(), &s, &["Jane Doe".into(), "Anna Smith".into()], 4.0);
        assert_eq!(r.diffs, vec![], "{:?}", r.diffs);
        assert!(ignored("555 0100", &["/^\\d{3} \\d{4}$/".into()]));
    }

    #[test]
    fn a_row_read_as_one_element_still_holds_its_texts() {
        let mut s = as_designed();
        s.items.remove(2);
        s.items.remove(1);
        s.items.push(Item { control: true, ..item("JD, Jane Doe, Sign in to continue", 16.0, 215.0, 388.0, 56.0) });
        let r = compare(&frame(), &s, &[], 4.0);
        assert!(!r.diffs.iter().any(|d| matches!(d, Diff::Missing(_) | Diff::Extra(_))), "{:?}", r.diffs);
        assert_eq!(r.matched, 4, "two texts of the design in one row");
        // An icon named like a text is not that text, whole or in part.
        let mut s = as_designed();
        s.items[0] = Item { icon: true, ..item("Welcome back, user", 16.0, 120.0, 24.0, 24.0) };
        let lines: Vec<String> = compare(&frame(), &s, &[], 4.0).diffs.iter().map(ToString::to_string).collect();
        assert!(lines.contains(&"Missing from the app: \"Welcome back\"".to_string()), "{lines:?}");
    }

    /// What a phone or a real account shows differently from a design, without the screen being wrong.
    #[test]
    fn what_a_phone_shows_differently_is_not_a_difference() {
        let mut s = as_designed();
        // Rows of real data, whose numbers are ignored as sample data.
        s.items.push(item("Bob, 555 0199", 16.0, 260.0, 388.0, 56.0));
        // A field whose box the phone does not give, only its line of text; a field without text.
        s.items[3] = Item { editable: true, ..s.items[3].clone() };
        s.items[3].rect.h = 22.0;
        s.items.push(Item { control: true, editable: true, ..item("", 16.0, 300.0, 388.0, 22.0) });
        // A text the design draws alone, in a box on the screen: its box starts further left than its text.
        s.items[2] = Item { control: true, ..item("Jane Doe", 0.0, 215.0, 200.0, 30.0) };
        let r = compare(&frame(), &s, &["/^\\d{3} \\d{4}$/".into()], 4.0);
        assert_eq!(r.diffs, vec![], "{:?}", r.diffs.iter().map(ToString::to_string).collect::<Vec<_>>());
    }

    /// A field with its "Verify" inside is still a field: its box is theirs, and its text left in it as designed.
    #[test]
    fn a_field_with_a_link_in_it_keeps_its_box() {
        let ink = [0.1, 0.1, 0.1];
        let answer = json!({"nodes": {"1:2": {"document": {
        "id": "1:2", "type": "FRAME", "name": "Field",
        "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 812.0},
        "children": [
            {"id": "1:3", "type": "FRAME", "name": "Input", "absoluteBoundingBox": {"x": 1016.0, "y": 2300.0, "width": 343.0, "height": 48.0},
             "strokes": [{"type": "SOLID", "color": {"r": 0.3, "g": 0.3, "b": 0.3, "a": 1.0}}],
             "children": [
                text("1:4", "Enter your code", 32.0, 314.0, 110.0, 20.0, ink, 14.0, 400.0, "LEFT"),
                text("1:5", "Verify", 300.0, 314.0, 44.0, 20.0, ink, 14.0, 500.0, "LEFT")
             ]}
        ]}}}});
        let f = Frame::from_nodes(&answer, &Link { file: "F".into(), node: "1:2".into() }, &[]).unwrap();
        assert!(f.texts.iter().all(|t| t.control.as_ref().is_some_and(|c| c.rect.h == 48.0)), "{:?}", f.texts);
        let seen = Seen {
            width: 420.0,
            height: 912.0,
            background: None,
            items: vec![
                Item { control: true, editable: true, ..item("Enter your code", 32.0, 306.0, 356.0, 22.0) },
                Item { control: true, ..item("Verify", 340.0, 314.0, 44.0, 20.0) },
                item("Anna, 555 0100", 16.0, 120.0, 388.0, 56.0),
            ],
        };
        let r = compare(&f, &seen, &["/^\\d{3} \\d{4}$/".into()], 4.0);
        assert_eq!(r.diffs, vec![], "{:?}", r.diffs.iter().map(ToString::to_string).collect::<Vec<_>>());
    }

    /// A changed text is named as one, also far from its place on a taller screen.
    #[test]
    fn a_changed_text_is_paired_with_the_design_s() {
        let mut s = as_designed();
        s.height = 1100.0;
        s.items[3] = Item { label: "Sign in now".into(), ..s.items[3].clone() };
        s.items[3].rect.y = 700.0;
        let lines: Vec<String> = compare(&frame(), &s, &[], 4.0).diffs.iter().map(ToString::to_string).collect();
        assert!(lines.contains(&"Text: app \"Sign in now\", design \"Sign in\"".to_string()), "{lines:#?}");
        assert!(!lines.iter().any(|l| l.starts_with("Missing from the app") || l.starts_with("Not in the design")), "{lines:#?}");
    }

    #[test]
    fn colours_are_compared_as_an_eye_sees_them() {
        assert!(Rgb(250, 250, 250).delta_e(&Rgb(255, 255, 255)) < SAME_COLOUR, "near-white is white");
        assert!(Rgb(28, 28, 30).delta_e(&Rgb(0, 0, 0)) > SAME_COLOUR, "dark grey is not black");
        // (The same RGB distance looks larger in some colours than others.)
        assert!(Rgb(0, 0, 255).delta_e(&Rgb(0, 0, 225)) < Rgb(0, 120, 0).delta_e(&Rgb(0, 150, 0)));
        let mut s = as_designed();
        s.items[0].color = Some(Rgb(70, 70, 70));
        assert_eq!(compare_with(&frame(), &s, &[], 4.0, SAME_COLOUR).diffs.len(), 1);
        assert_eq!(compare_with(&frame(), &s, &[], 4.0, 30.0).diffs.len(), 0, "colour_tolerance");
    }

    #[test]
    fn a_font_list_that_holds_the_design_s_font_is_the_same() {
        let mut s = as_designed();
        s.items[0] = Item { family: Some("system-ui, \"Inter\", sans-serif".into()), ..s.items[0].clone() };
        assert_eq!(compare(&frame(), &s, &[], 4.0).diffs, vec![]);
        s.items[0].family = Some("Georgia, serif".into());
        assert_eq!(compare(&frame(), &s, &[], 4.0).diffs.len(), 1);
    }

    #[test]
    fn corners_and_borders_of_a_control_are_compared() {
        let mut answer = sign_in();
        answer["nodes"]["1:2"]["document"]["children"][3]["strokes"] =
            json!([{"type": "SOLID", "color": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0}}]);
        let f = Frame::from_nodes(&answer, &Link { file: "F".into(), node: "1:2".into() }, &[]).unwrap();
        let mut s = as_designed();
        s.items[3] = Item { radius: Some(400.0), border: Some(Rgb(0, 0, 0)), ..s.items[3].clone() };
        assert_eq!(compare(&f, &s, &[], 4.0).diffs, vec![], "a radius past half the height is the same pill");
        s.items[3] = Item { radius: Some(4.0), border: Some(Rgb(200, 0, 0)), ..s.items[3].clone() };
        let lines: Vec<String> = compare(&f, &s, &[], 4.0).diffs.iter().map(ToString::to_string).collect();
        assert_eq!(lines, ["Border of \"Sign in\": app #C80000, design #000000", "Corner radius of \"Sign in\": app 4 pt, design 24 pt"]);
    }

    /// A line under a field is a border; a tab rounded on one side has its roundest corner; no stroke, no border.
    #[test]
    fn borders_and_corners_on_some_sides_only() {
        let box_of = |extra: Value| {
            let mut answer = sign_in();
            let button = &mut answer["nodes"]["1:2"]["document"]["children"][3];
            for (k, v) in extra.as_object().unwrap() {
                button[k] = v.clone();
            }
            button.as_object_mut().unwrap().remove("cornerRadius");
            let f = Frame::from_nodes(&answer, &Link { file: "F".into(), node: "1:2".into() }, &[]).unwrap();
            let c = f.texts.iter().find(|t| t.text == "Sign in").unwrap().control.clone().unwrap();
            (c.border, c.radius)
        };
        let black = json!([{"type": "SOLID", "color": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0}}]);
        let under = json!({"strokes": black, "individualStrokeWeights": {"top": 0, "right": 0, "bottom": 2, "left": 0},
            "rectangleCornerRadii": [0, 12, 12, 0]});
        assert_eq!(box_of(under), (Some(Rgb(0, 0, 0)), Some(12.0)));
        let none = json!({"strokes": black, "individualStrokeWeights": {"top": 0, "right": 0, "bottom": 0, "left": 0}});
        assert_eq!(box_of(none), (None, None));
    }

    #[test]
    fn a_text_drawn_twice_in_one_place_is_not_a_list() {
        let mut s = as_designed();
        s.items.push(item("Welcome back", 16.0, 121.0, 140.0, 24.0));
        let lines: Vec<String> = compare(&frame(), &s, &[], 4.0).diffs.iter().map(ToString::to_string).collect();
        assert_eq!(lines, ["Not in the design: \"Welcome back\""]);
        s.items.pop();
        s.items.push(item("Welcome back", 16.0, 400.0, 140.0, 24.0));
        assert_eq!(compare(&frame(), &s, &[], 4.0).diffs, vec![], "again further down: a row of a list");
    }

    #[test]
    fn a_token_is_never_printed() {
        let step = Step {
            token: Some(Token("figd_secret".into())),
            ..Step::from_yaml(&serde_yaml::Value::String("https://www.figma.com/design/K/N?node-id=1-2".into())).unwrap()
        };
        assert!(!format!("{step:?}").contains("figd_secret"));
        assert_eq!(step.vars().get(TOKEN_VAR).map(String::as_str), Some("figd_secret"));
    }

    #[test]
    fn a_count_alone_is_named_and_an_initial_alone_is_not() {
        let mut s = as_designed();
        s.items.push(item("3", 300.0, 300.0, 16.0, 16.0));
        s.items.push(item("J", 300.0, 500.0, 16.0, 16.0));
        let lines: Vec<String> = compare(&frame(), &s, &[], 4.0).diffs.iter().map(ToString::to_string).collect();
        assert_eq!(lines, ["Not in the design: \"3\""]);
    }

    #[test]
    fn masked_digits_do_not_make_another_screen_this_one() {
        // A code screen: its words, and six boxes that each show "*".
        let dark = [0.1, 0.1, 0.1];
        let mut children = vec![
            text("9:2", "Enter the code", 16.0, 100.0, 200.0, 24.0, dark, 20.0, 600.0, "LEFT"),
            text("9:3", "Resend", 16.0, 300.0, 80.0, 20.0, dark, 14.0, 400.0, "LEFT"),
            text("9:4", "Submit", 160.0, 414.0, 55.0, 20.0, dark, 16.0, 600.0, "CENTER"),
        ];
        for k in 0..6 {
            children.push(text(&format!("9:{}", 10 + k), "*", 40.0 + 50.0 * k as f32, 200.0, 10.0, 20.0, dark, 20.0, 400.0, "CENTER"));
        }
        let design = json!({"nodes": {"9:1": {"document": {
            "id": "9:1", "type": "FRAME", "name": "Code",
            "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 812.0},
            "children": children}}}});
        let code = Frame::from_nodes(&design, &Link { file: "F".into(), node: "9:1".into() }, &[]).unwrap();
        // Another screen, with a masked address read as one row: its six "*" are no sign it is the code screen.
        let home = Seen {
            width: 420.0,
            height: 912.0,
            items: vec![
                item("Payments", 16.0, 100.0, 120.0, 24.0),
                Item { control: true, ..item("Member card, *, *, *, *, *, *, 4821", 16.0, 300.0, 388.0, 60.0) },
                item("History", 16.0, 500.0, 120.0, 24.0),
            ],
            ..Default::default()
        };
        let r = compare(&code, &home, &[], 4.0);
        assert_eq!((r.matched, r.texts), (0, 3));
        assert!(!r.is_this_screen());
        assert_eq!(pick(&[frame(), code.clone()], &home, &[], 4.0, SAME_COLOUR, None, "").map(|(_, r)| r.is_this_screen()), Some(false));
        // The code screen itself still is.
        let mut items: Vec<Item> = ["Enter the code", "Resend", "Submit"].iter().map(|t| item(t, 16.0, 100.0, 200.0, 24.0)).collect();
        items.extend((0..6).map(|k| item("*", 40.0 + 50.0 * k as f32, 220.0, 10.0, 20.0)));
        let r = compare(&code, &Seen { width: 420.0, height: 912.0, items, ..Default::default() }, &[], 4.0);
        assert_eq!((r.matched, r.texts), (3, 3));
        assert!(r.is_this_screen());
    }

    #[test]
    fn a_card_that_shares_two_words_is_not_the_screen_of_several() {
        // The cart sheet of another screen, 296 high: two of its six texts are on the screen too.
        let dark = [0.1, 0.1, 0.1];
        let words = ["Cart", "Wool blanket", "1 item", "Checkout", "Add a coupon", "Total $15.20"];
        let children: Vec<Value> = words
            .iter()
            .enumerate()
            .map(|(k, w)| text(&format!("8:{}", 2 + k), w, 16.0, 20.0 + 40.0 * k as f32, 200.0, 20.0, dark, 14.0, 400.0, "LEFT"))
            .collect();
        let design = json!({"nodes": {"8:1": {"document": {
            "id": "8:1", "type": "FRAME", "name": "Cart sheet",
            "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 296.0},
            "children": children}}}});
        let card = Frame::from_nodes(&design, &Link { file: "F".into(), node: "8:1".into() }, &[]).unwrap();
        // A shop's home screen of twelve texts, two of them the sheet's.
        let labels = [
            "Cart",
            "Search",
            "Deals",
            "Categories",
            "Account",
            "Orders",
            "Checkout",
            "Wishlist",
            "Help",
            "Gift cards",
            "Stores",
            "Settings",
        ];
        let items = labels.iter().enumerate().map(|(k, l)| item(l, 16.0, 100.0 + 60.0 * k as f32, 160.0, 24.0)).collect();
        let home = Seen { width: 420.0, height: 912.0, items, ..Default::default() };
        let r = compare(&card, &home, &[], 4.0);
        assert_eq!((r.matched, r.texts, r.found, r.shown), (2, 6, 2, 12));
        assert!(r.fits(1), "the one frame a step was given: a third of its texts are on the screen");
        assert!(!r.fits(2), "of several, the screen is not the card: two of its twelve texts are in it");
        let (k, r) = pick(&[frame(), card], &home, &[], 4.0, SAME_COLOUR, None, "").unwrap();
        assert_eq!((k, r.fits(2)), (1, false), "the closest is named, and is not taken for the screen");
        // The screen the design has is still taken, of several.
        let (k, r) = pick(&[frame(), frame_of_card()], &as_designed(), &[], 4.0, SAME_COLOUR, None, "").unwrap();
        assert_eq!((k, r.fits(2)), (0, true));
    }

    fn frame_of_card() -> Frame {
        let design = json!({"nodes": {"8:1": {"document": {
            "id": "8:1", "type": "FRAME", "name": "Card",
            "absoluteBoundingBox": {"x": 1000.0, "y": 2000.0, "width": 375.0, "height": 296.0},
            "children": [text("8:2", "Cart", 16.0, 20.0, 200.0, 20.0, [0.1, 0.1, 0.1], 14.0, 400.0, "LEFT")]}}}});
        Frame::from_nodes(&design, &Link { file: "F".into(), node: "8:1".into() }, &[]).unwrap()
    }

    #[test]
    fn a_frame_is_named_with_the_section_it_is_in() {
        let dark = [0.1, 0.1, 0.1];
        let screen = |id: &str, name: &str, x: f64| {
            json!({"id": id, "type": "FRAME", "name": name,
                "absoluteBoundingBox": {"x": 1000.0 + x, "y": 2000.0, "width": 375.0, "height": 812.0},
                "children": [text(&format!("{id}t"), "Pay now", 16.0 + x as f32, 100.0, 120.0, 24.0, dark, 16.0, 400.0, "LEFT")]})
        };
        let sent = json!({"nodes": {"1:1": {"document": {"id": "1:1", "type": "SECTION", "name": "Final", "children": [
            {"id": "2:1", "type": "SECTION", "name": " Checkout ", "children": [screen("3:1", "Frame 7", 0.0)]},
            screen("3:2", "Frame 8", 500.0),
            {"id": "2:2", "type": "SECTION", "name": "Receipt", "children": [screen("3:3", "Receipt", 1000.0)]},
        ]}}}});
        let labels: Vec<String> = frames(&sent, &[]).unwrap().iter().map(Frame::label).collect();
        assert_eq!(labels, ["\"Frame 7\" in Checkout", "\"Frame 8\" in Final", "\"Receipt\""]);
        // One frame, sent alone: its name.
        assert_eq!(frame().label(), "\"Sign in\"");
    }

    #[test]
    fn of_frames_alike_the_one_of_the_tests_feature_is_taken() {
        let dark = [0.1, 0.1, 0.1];
        // One item picker drawn twice, in two sections, titled after each; then a frame like it with more of the
        // screen's texts.
        let picker = |id: &str, title: &str, x: f64, extra: &[&str]| {
            let mut texts = vec![
                text(&format!("{id}a"), title, 16.0 + x as f32, 60.0, 200.0, 24.0, dark, 18.0, 600.0, "LEFT"),
                text(&format!("{id}b"), "Search your orders", 16.0 + x as f32, 110.0, 200.0, 20.0, dark, 14.0, 400.0, "LEFT"),
                text(&format!("{id}c"), "All items", 16.0 + x as f32, 160.0, 200.0, 20.0, dark, 16.0, 600.0, "LEFT"),
                text(&format!("{id}d"), "Last month", 16.0 + x as f32, 200.0, 200.0, 20.0, dark, 16.0, 600.0, "LEFT"),
            ];
            for (k, e) in extra.iter().enumerate() {
                texts.push(text(&format!("{id}e{k}"), e, 16.0 + x as f32, 240.0 + 40.0 * k as f32, 200.0, 20.0, dark, 14.0, 400.0, "LEFT"));
            }
            json!({"id": id, "type": "FRAME", "name": "Frame 12",
                "absoluteBoundingBox": {"x": 1000.0 + x, "y": 2000.0, "width": 375.0, "height": 812.0}, "children": texts})
        };
        let sent = |third: bool| {
            let mut sections = vec![
                json!({"id": "2:1", "type": "SECTION", "name": "Orders", "children": [picker("3:1", "Track an item", 0.0, &[])]}),
                json!({"id": "2:2", "type": "SECTION", "name": "Returns", "children": [picker("3:2", "Return an item", 500.0, &[])]}),
            ];
            if third {
                let more = picker("3:3", "Track an item", 1000.0, &["Reorder"]);
                sections.push(json!({"id": "2:3", "type": "SECTION", "name": "Orders 2", "children": [more]}));
            }
            json!({"nodes": {"1:1": {"document": {"id": "1:1", "type": "SECTION", "name": "Final", "children": sections}}}})
        };
        // The screen: titled neither way, with the list both frames have.
        let mut items = vec![item("Choose an item", 16.0, 60.0, 200.0, 24.0)];
        items.extend(
            ["Search your orders", "All items", "Last month"]
                .iter()
                .enumerate()
                .map(|(k, t)| item(t, 16.0, 110.0 + 50.0 * k as f32, 200.0, 20.0)),
        );
        let screen = Seen { width: 420.0, height: 912.0, items: items.clone(), ..Default::default() };
        let kept = frames(&sent(false), &[]).unwrap();
        let chosen = |about: &str| kept[pick(&kept, &screen, &[], 4.0, SAME_COLOUR, None, about).unwrap().0].label();
        assert_eq!(chosen("Easy Returns"), "\"Frame 12\" in Returns");
        assert_eq!(chosen("Orders"), "\"Frame 12\" in Orders");
        assert_eq!(chosen(""), "\"Frame 12\" in Orders", "nothing to go by: the first, as before");
        // A frame more like the screen is taken whatever the test is about.
        items.push(item("Reorder", 16.0, 300.0, 200.0, 20.0));
        let screen = Seen { width: 420.0, height: 912.0, items, ..Default::default() };
        let kept = frames(&sent(true), &[]).unwrap();
        let (k, _) = pick(&kept, &screen, &[], 4.0, SAME_COLOUR, None, "Easy Returns").unwrap();
        assert_eq!(kept[k].label(), "\"Frame 12\" in Orders 2");
    }

    #[test]
    fn another_screen_is_not_compared_text_by_text() {
        let s = Seen { width: 420.0, height: 912.0, items: vec![item("Settings", 16.0, 100.0, 80.0, 20.0)], ..Default::default() };
        assert!(!compare(&frame(), &s, &[], 4.0).is_this_screen());
    }

    #[test]
    fn on_the_web_fonts_are_compared_too() {
        let mut s = as_designed();
        s.items[0] = Item { size: Some(24.0), weight: Some(700), family: Some("\"Helvetica Neue\", Arial".into()), ..s.items[0].clone() };
        let lines: Vec<String> = compare(&frame(), &s, &[], 4.0).diffs.iter().map(ToString::to_string).collect();
        assert!(lines.contains(&"Font size of \"Welcome back\": app 24, design 20".to_string()), "{lines:#?}");
        assert!(lines.contains(&"Font weight of \"Welcome back\": app 700, design 600".to_string()), "{lines:#?}");
        assert!(lines.contains(&"Font of \"Welcome back\": app Helvetica Neue, design Inter".to_string()), "{lines:#?}");
    }

    #[test]
    fn colours_are_read_from_a_picture() {
        let mut img = image::RgbImage::from_pixel(40, 20, image::Rgb([255, 255, 255]));
        for x in 10..30 {
            for y in 8..12 {
                img.put_pixel(x, y, image::Rgb([20, 30, 200]));
            }
        }
        assert_eq!(main_colour(&img, 0, 0, 40, 20), Some(Rgb(255, 255, 255)));
        assert_eq!(ink_colour(&img, 0, 0, 40, 20), Some(Rgb(20, 30, 200)));
        assert_eq!(ink_colour(&image::RgbImage::from_pixel(5, 5, image::Rgb([9, 9, 9])), 0, 0, 5, 5), None, "no text: no colour");
        assert_eq!(Rgb::css("rgba(1, 2, 3, 0)"), None);
        assert_eq!(Rgb::css("rgb(10, 20, 30)"), Some(Rgb(10, 20, 30)));
        assert_eq!(Rgb::css("rgba(0, 0, 0, 0.0)"), None);
        assert_eq!(Rgb::css("rgb(0 0 0 / 0)"), None);
        assert_eq!(Rgb::css("rgb(1 2 3 / 50%)"), Some(Rgb(1, 2, 3)));
        assert_eq!(Rgb::css("rgb(0 0 0 / 0%)"), None);
        assert_eq!(Rgb::css("rgba(0, 0, 0, 2%)"), None);
    }

    /// A border around the text, darker than the text, is not taken for its colour.
    #[test]
    fn a_text_s_colour_is_not_its_border_s() {
        let mut img = image::RgbImage::from_pixel(60, 24, image::Rgb([255, 255, 255]));
        for x in 0..60 {
            for y in [0, 23] {
                img.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        for y in 0..24 {
            img.put_pixel(0, y, image::Rgb([0, 0, 0]));
            img.put_pixel(59, y, image::Rgb([0, 0, 0]));
        }
        for x in 10..50 {
            for y in 9..15 {
                img.put_pixel(x, y, image::Rgb([200, 30, 30]));
            }
        }
        assert_eq!(ink_colour(&img, 0, 0, 60, 24), Some(Rgb(200, 30, 30)));
    }
}
