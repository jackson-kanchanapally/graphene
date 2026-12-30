//! Tiny PDF 1.4 writer: standard Type1 fonts (no embedding), JPEG images, shapes,
//! links and bookmarks. Coordinates passed in are measured from the *top*
//! of the page; conversion to PDF space happens here.

use std::fmt::Write as _;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Regular,
    Bold,
    Mono,
}

impl Font {
    fn name(self) -> &'static str {
        match self {
            Font::Regular => "F1",
            Font::Bold => "F2",
            Font::Mono => "F3",
        }
    }
}

pub type Rgb = (f32, f32, f32);

pub struct Pdf {
    pub w: f32,
    pub h: f32,
    pages: Vec<String>,
    images: Vec<(Vec<u8>, u32, u32)>,
    links: Vec<Link>,
    marks: Vec<Bookmark>,
}

/// A place on a page: the page's index and the distance from its top.
pub type Place = (usize, f32);

struct Link {
    page: usize,
    /// x, top, width, height
    area: (f32, f32, f32, f32),
    to: Place,
}

struct Bookmark {
    title: String,
    /// Listed under the last bookmark that is not.
    sub: bool,
    to: Place,
}

// Helvetica advance widths (1/1000 em) for ASCII 32..=126.
const HELV: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278,
    278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722,
    667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556,
    556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
// Helvetica-Bold.
const HELV_B: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333,
    333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722,
    667, 944, 667, 667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611, 611,
    611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

/// The rupee sign in encoded text (a code WinAnsiEncoding leaves free). The standard fonts predate the sign, so it is
/// drawn by a small font of our own: see [`rupee`].
const RUPEE: u8 = 0x7F;

/// Map a char to WinAnsiEncoding (None = not representable).
fn win_ansi(c: char) -> Option<u8> {
    let u = c as u32;
    match c {
        ' '..='~' => Some(u as u8),
        '\u{a0}'..='\u{ff}' => Some(u as u8),
        '€' => Some(0x80),
        '‚' => Some(0x82),
        '„' => Some(0x84),
        '…' => Some(0x85),
        '•' | '●' => Some(0x95),
        '–' => Some(0x96),
        '—' => Some(0x97),
        '‘' => Some(0x91),
        '’' => Some(0x92),
        '“' => Some(0x93),
        '”' => Some(0x94),
        '™' => Some(0x99),
        '→' => Some(b'>'),
        '←' => Some(b'<'),
        '✓' | '✔' | '✅' => Some(b'v'),
        '✗' | '✘' | '❌' => Some(b'x'),
        '\t' | '\u{2009}' | '\u{202f}' => Some(b' '),
        '₹' => Some(RUPEE),
        '−' => Some(b'-'),
        _ => None,
    }
}

pub fn encode(s: &str) -> Vec<u8> {
    let mut out = vec![];
    for c in s.chars() {
        match c {
            '→' => out.extend_from_slice(b"->"),
            '⚠' | '⚑' => out.push(b'!'),
            '≥' => out.extend_from_slice(b">="),
            '≤' => out.extend_from_slice(b"<="),
            // Currencies the standard fonts have no sign for, by their code: an amount must not lose its currency.
            '₩' => out.extend_from_slice(b"KRW "),
            '₽' => out.extend_from_slice(b"RUB "),
            '₺' => out.extend_from_slice(b"TRY "),
            '₫' => out.extend_from_slice(b"VND "),
            '₦' => out.extend_from_slice(b"NGN "),
            '₱' => out.extend_from_slice(b"PHP "),
            '₪' => out.extend_from_slice(b"ILS "),
            '₴' => out.extend_from_slice(b"UAH "),
            '₿' => out.extend_from_slice(b"BTC "),
            _ => {
                if let Some(b) = win_ansi(c) {
                    out.push(b);
                } else if !c.is_control() && (c as u32) > 0x2000 && (c as u32) < 0x1F000 {
                    // Symbols/emoji: drop silently.
                } else if !c.is_control() {
                    out.push(b'?');
                }
            }
        }
    }
    out
}

pub fn text_width(s: &str, size: f32, font: Font) -> f32 {
    let units: u32 = encode(s)
        .iter()
        .map(|&b| match font {
            Font::Mono => 600,
            Font::Regular | Font::Bold => {
                let t = if font == Font::Bold { &HELV_B } else { &HELV };
                if (32..=126).contains(&b) { t[(b - 32) as usize] as u32 } else { 556 }
            }
        })
        .sum();
    units as f32 * size / 1000.0
}

/// Greedy word wrap; long words are hard-broken.
pub fn wrap(s: &str, size: f32, font: Font, max_w: f32) -> Vec<String> {
    let mut lines = vec![];
    for para in s.split('\n') {
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if text_width(&cand, size, font) <= max_w {
                cur = cand;
                continue;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            // Hard-break words longer than a line.
            let mut piece = String::new();
            for ch in word.chars() {
                let next = format!("{piece}{ch}");
                if text_width(&next, size, font) > max_w && !piece.is_empty() {
                    lines.push(std::mem::take(&mut piece));
                }
                piece.push(ch);
            }
            cur = piece;
        }
        lines.push(cur);
    }
    lines
}

/// The rupee sign as a glyph of `width` (1/1000 em), its strokes `t` thick: two bars, a bowl and a leg.
fn rupee(width: f32, t: f32) -> String {
    let top = 700.0;
    let (l, r) = (width * 0.09, width * 0.91);
    let (mid, low) = (top - 185.0, top - 400.0);
    let (bend, out) = (width * 0.36, width * 0.74);
    let inn = out - t * 1.1;
    let bar = |y: f32| format!("{l} {} {} {t} re f\n", y - t, r - l);
    let k = 0.55;
    let (ro, ri) = ((top - low) / 2.0, (top - low) / 2.0 - t);
    let c = (top + low) / 2.0;
    format!(
        "{width} 0 0 0 {width} {top} d1\n{}{}\
         {bend} {top} m {} {top} {out} {} {out} {c} c {out} {} {} {low} {bend} {low} c {l} {low} l {l} {} l {bend} {} l \
         {} {} {inn} {} {inn} {c} c {inn} {} {} {} {bend} {} c h f\n\
         {l} {} m {} {} l {} 0 l {} 0 l h f\n",
        bar(top),
        bar(mid),
        bend + (out - bend) * k,
        c + ro * k,
        c - ro * k,
        bend + (out - bend) * k,
        low + t,
        low + t,
        bend + (inn - bend) * k,
        low + t,
        c - ri * k,
        c + ri * k,
        bend + (inn - bend) * k,
        top - t,
        top - t,
        low + t * 0.6,
        l + t * 1.4,
        low + t * 0.6,
        out,
        out - t * 1.4,
    )
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2 + 2);
    s.push('<');
    for b in bytes {
        let _ = write!(s, "{b:02X}");
    }
    s.push('>');
    s
}

impl Pdf {
    pub fn new(page_size: &str) -> Pdf {
        let (w, h) = match page_size.to_ascii_lowercase().as_str() {
            "letter" => (612.0, 792.0),
            "legal" => (612.0, 1008.0),
            "a3" => (842.0, 1191.0),
            _ => (595.0, 842.0),
        };
        Pdf { w, h, pages: vec![], images: vec![], links: vec![], marks: vec![] }
    }

    pub fn add_page(&mut self) -> usize {
        self.pages.push(String::new());
        self.pages.len() - 1
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn cur(&mut self) -> &mut String {
        if self.pages.is_empty() {
            self.add_page();
        }
        self.pages.last_mut().unwrap()
    }

    pub fn select_page(&mut self, i: usize) -> PageRef<'_> {
        PageRef { ops: &mut self.pages[i], h: self.h }
    }

    pub fn text(&mut self, x: f32, baseline_from_top: f32, size: f32, font: Font, color: Rgb, s: &str) {
        let h = self.h;
        PageRef { ops: self.cur(), h }.text(x, baseline_from_top, size, font, color, s);
    }

    pub fn rect(&mut self, x: f32, top: f32, w: f32, h_: f32, fill: Option<Rgb>, stroke: Option<(Rgb, f32)>) {
        let h = self.h;
        PageRef { ops: self.cur(), h }.rect(x, top, w, h_, fill, stroke);
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, color: Rgb, width: f32) {
        let h = self.h;
        let _ = writeln!(self.cur(), "q {} {} {} RG {width} w {x1} {} m {x2} {} l S Q", color.0, color.1, color.2, h - y1, h - y2);
    }

    pub fn add_jpeg(&mut self, data: Vec<u8>, w: u32, h: u32) -> usize {
        self.images.push((data, w, h));
        self.images.len() - 1
    }

    pub fn image(&mut self, idx: usize, x: f32, top: f32, w: f32, h_: f32) {
        let h = self.h;
        let _ = writeln!(self.cur(), "q {w} 0 0 {h_} {x} {} cm /Im{idx} Do Q", h - top - h_);
    }

    /// Make an area (x, top, width, height) of a page open another place when clicked.
    pub fn link(&mut self, page: usize, area: (f32, f32, f32, f32), to: Place) {
        self.links.push(Link { page, area, to });
    }

    /// List a place of the current page in the reader's table of contents.
    pub fn bookmark(&mut self, title: &str, sub: bool, top: f32) {
        let to = (self.pages.len().saturating_sub(1), top);
        self.marks.push(Bookmark { title: title.into(), sub: sub && !self.marks.is_empty(), to });
    }

    pub fn finish(self, title: &str) -> Vec<u8> {
        let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets: Vec<usize> = vec![];
        let obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        };
        let stream = |text: &str| format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len());
        // The objects, in order: catalog, page tree, 3 fonts, info, the rupee font (6), images, pages with their
        // contents, links, bookmarks.
        const FIRST_IMAGE: usize = 13;
        let first_page = FIRST_IMAGE + self.images.len();
        let first_link = first_page + self.pages.len() * 2;
        let outlines = first_link + self.links.len();
        let page_id = |i: usize| first_page + i * 2;
        let dest = |(page, top): Place| format!("[{} 0 R /XYZ 0 {} 0]", page_id(page), self.h - top);

        let contents = if self.marks.is_empty() { String::new() } else { format!(" /Outlines {outlines} 0 R /PageMode /UseOutlines") };
        obj(&mut out, &mut offsets, format!("<< /Type /Catalog /Pages 2 0 R{contents} >>").as_bytes());
        let kids: Vec<String> = (0..self.pages.len()).map(|i| format!("{} 0 R", page_id(i))).collect();
        obj(&mut out, &mut offsets, format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), self.pages.len()).as_bytes());
        for base in ["Helvetica", "Helvetica-Bold", "Courier"] {
            obj(
                &mut out,
                &mut offsets,
                format!("<< /Type /Font /Subtype /Type1 /BaseFont /{base} /Encoding /WinAnsiEncoding >>").as_bytes(),
            );
        }
        obj(
            &mut out,
            &mut offsets,
            format!("<< /Title {} /Producer (graphene) /Creator (graphene {}) >>", utf16_hex(title), env!("CARGO_PKG_VERSION")).as_bytes(),
        );
        obj(
            &mut out,
            &mut offsets,
            b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 600 720] /FontMatrix [0.001 0 0 0.001 0 0] /Resources << >> \
              /CharProcs << /uni20B9 8 0 R /uni20B9.bold 9 0 R /uni20B9.mono 10 0 R >> /FirstChar 1 /LastChar 3 /Widths [556 556 600] \
              /Encoding << /Type /Encoding /Differences [1 /uni20B9 /uni20B9.bold /uni20B9.mono] >> /ToUnicode 11 0 R /FontDescriptor 12 0 R >>",
        );
        for (width, thick) in [(556.0, 66.0), (556.0, 100.0), (600.0, 50.0)] {
            obj(&mut out, &mut offsets, stream(&rupee(width, thick)).as_bytes());
        }
        // (For the sign to be found by searching, and copied.)
        let unicode = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
                       /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /Rupee def /CMapType 2 def\n\
                       1 begincodespacerange <00> <FF> endcodespacerange\n\
                       3 beginbfchar <01> <20B9> <02> <20B9> <03> <20B9> endbfchar\n\
                       endcmap CMapName currentdict /CMap defineresource pop end end";
        obj(&mut out, &mut offsets, stream(unicode).as_bytes());
        obj(
            &mut out,
            &mut offsets,
            b"<< /Type /FontDescriptor /FontName /Rupee /Flags 32 /FontBBox [0 0 600 720] /ItalicAngle 0 /Ascent 720 /Descent 0 /CapHeight 700 /StemV 80 >>",
        );
        for (data, w, h) in &self.images {
            let mut body = format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", data.len()).into_bytes();
            body.extend_from_slice(data);
            body.extend_from_slice(b"\nendstream");
            obj(&mut out, &mut offsets, &body);
        }
        let xobjects: String = (0..self.images.len()).map(|i| format!("/Im{i} {} 0 R ", FIRST_IMAGE + i)).collect();
        for (i, content) in self.pages.iter().enumerate() {
            let on_page = self.links.iter().enumerate().filter(|(_, l)| l.page == i);
            let annots: Vec<String> = on_page.map(|(n, _)| format!("{} 0 R", first_link + n)).collect();
            let annots = if annots.is_empty() { String::new() } else { format!(" /Annots [{}]", annots.join(" ")) };
            obj(
                &mut out,
                &mut offsets,
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 7 0 R >> /XObject << {xobjects}>> >> /Contents {} 0 R{annots} >>",
                    self.w,
                    self.h,
                    page_id(i) + 1
                )
                .as_bytes(),
            );
            obj(&mut out, &mut offsets, stream(content).as_bytes());
        }
        for l in &self.links {
            let (x, top, w, h) = l.area;
            obj(
                &mut out,
                &mut offsets,
                format!(
                    "<< /Type /Annot /Subtype /Link /Border [0 0 0] /Rect [{x} {} {} {}] /Dest {} >>",
                    self.h - top - h,
                    x + w,
                    self.h - top,
                    dest(l.to)
                )
                .as_bytes(),
            );
        }
        if !self.marks.is_empty() {
            let id = |i: usize| outlines + 1 + i;
            let tops: Vec<usize> = (0..self.marks.len()).filter(|i| !self.marks[*i].sub).collect();
            let subs = |i: usize| (i + 1..self.marks.len()).take_while(|j| self.marks[*j].sub).collect::<Vec<_>>();
            obj(
                &mut out,
                &mut offsets,
                format!(
                    "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count {} >>",
                    id(tops[0]),
                    id(tops[tops.len() - 1]),
                    self.marks.len()
                )
                .as_bytes(),
            );
            for (i, m) in self.marks.iter().enumerate() {
                let (parent, siblings) = if m.sub {
                    let top = tops.iter().rev().find(|t| **t < i).copied().unwrap_or(0);
                    (id(top), subs(top))
                } else {
                    (outlines, tops.clone())
                };
                let at = siblings.iter().position(|x| *x == i).unwrap_or(0);
                let mut d = format!("<< /Title {} /Parent {parent} 0 R /Dest {}", utf16_hex(&m.title), dest(m.to));
                if at > 0 {
                    let _ = write!(d, " /Prev {} 0 R", id(siblings[at - 1]));
                }
                if let Some(next) = siblings.get(at + 1) {
                    let _ = write!(d, " /Next {} 0 R", id(*next));
                }
                if let (false, kids) = (m.sub, subs(i)) {
                    if let (Some(a), Some(z)) = (kids.first(), kids.last()) {
                        let _ = write!(d, " /First {} 0 R /Last {} 0 R /Count {}", id(*a), id(*z), kids.len());
                    }
                }
                d.push_str(" >>");
                obj(&mut out, &mut offsets, d.as_bytes());
            }
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
        for o in &offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R /Info 6 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes(),
        );
        out
    }
}

/// Text outside of pages (titles), in any script.
fn utf16_hex(s: &str) -> String {
    let mut bytes = vec![0xFE, 0xFF];
    bytes.extend(s.encode_utf16().flat_map(|u| u.to_be_bytes()));
    hex(&bytes)
}

/// Drawing on a specific page (used for footers after layout).
pub struct PageRef<'a> {
    ops: &'a mut String,
    h: f32,
}

impl PageRef<'_> {
    pub fn text(&mut self, x: f32, baseline_from_top: f32, size: f32, font: Font, color: Rgb, s: &str) {
        let _ = write!(self.ops, "BT {} {} {} rg {x} {} Td", color.0, color.1, color.2, self.h - baseline_from_top);
        let bytes = encode(s);
        // (The rupee font has the sign for each of the fonts.)
        let sign = match font {
            Font::Regular => "<01>",
            Font::Bold => "<02>",
            Font::Mono => "<03>",
        };
        for (i, part) in bytes.split(|b| *b == RUPEE).enumerate() {
            if i > 0 {
                let _ = write!(self.ops, " /F4 {size} Tf {sign} Tj");
            }
            if !part.is_empty() {
                let _ = write!(self.ops, " /{} {size} Tf {} Tj", font.name(), hex(part));
            }
        }
        self.ops.push_str(" ET\n");
    }

    /// A filled shape with straight edges.
    pub fn polygon(&mut self, points: &[(f32, f32)], fill: Rgb) {
        let _ = write!(self.ops, "q {} {} {} rg", fill.0, fill.1, fill.2);
        for (i, (x, y)) in points.iter().enumerate() {
            let _ = write!(self.ops, " {x} {} {}", self.h - y, if i == 0 { "m" } else { "l" });
        }
        self.ops.push_str(" h f Q\n");
    }

    /// A filled shape written as in SVG (`M`, `L`, `H`, `V`, `Q` and `Z`, all absolute), `scale` times its size, with its
    /// origin at `at` (from the left, from the top).
    pub fn outline(&mut self, d: &str, at: (f32, f32), scale: f32, fill: Rgb) {
        let _ = write!(self.ops, "q {} {} {} rg {scale} 0 0 {} {} {} cm", fill.0, fill.1, fill.2, -scale, at.0, self.h - at.1);
        let (mut x, mut y) = (0.0, 0.0);
        let mut rest = d;
        while let Some(command) = rest.chars().next() {
            let tail = &rest[command.len_utf8()..];
            let end = tail.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(tail.len());
            let spaced = tail[..end].replace('-', " -");
            let n: Vec<f32> = spaced.split([' ', ',']).filter_map(|v| v.parse().ok()).collect();
            rest = &tail[end..];
            let _ = match (command, &n[..]) {
                ('M' | 'L', &[to_x, to_y]) => {
                    (x, y) = (to_x, to_y);
                    write!(self.ops, " {x} {y} {}", if command == 'M' { "m" } else { "l" })
                }
                ('H', &[to]) => {
                    x = to;
                    write!(self.ops, " {x} {y} l")
                }
                ('V', &[to]) => {
                    y = to;
                    write!(self.ops, " {x} {y} l")
                }
                // A PDF has only curves with two handles.
                ('Q', &[cx, cy, to_x, to_y]) => {
                    let near = |from: f32, c: f32| from + (c - from) * 2.0 / 3.0;
                    let handles = (near(x, cx), near(y, cy), near(to_x, cx), near(to_y, cy));
                    (x, y) = (to_x, to_y);
                    write!(self.ops, " {} {} {} {} {x} {y} c", handles.0, handles.1, handles.2, handles.3)
                }
                _ => write!(self.ops, " h"),
            };
        }
        self.ops.push_str(" f Q\n");
    }

    pub fn rect(&mut self, x: f32, top: f32, w: f32, h_: f32, fill: Option<Rgb>, stroke: Option<(Rgb, f32)>) {
        let y = self.h - top - h_;
        if let Some(c) = fill {
            let _ = writeln!(self.ops, "q {} {} {} rg {x} {y} {w} {h_} re f Q", c.0, c.1, c.2);
        }
        if let Some((c, lw)) = stroke {
            let _ = writeln!(self.ops, "q {} {} {} RG {lw} w {x} {y} {w} {h_} re S Q", c.0, c.1, c.2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_structure() {
        let mut p = Pdf::new("A4");
        p.add_page();
        p.text(40.0, 60.0, 18.0, Font::Bold, (0.0, 0.0, 0.0), "Hello (world) — café");
        p.rect(40.0, 80.0, 100.0, 20.0, Some((1.0, 0.0, 0.0)), None);
        p.select_page(0).polygon(&[(10.0, 10.0), (20.0, 10.0), (15.0, 20.0)], (0.0, 0.0, 0.0));
        p.bookmark("Summary", false, 60.0);
        p.bookmark("Tests", false, 80.0);
        p.bookmark("Login", true, 90.0);
        p.bookmark("Cart", true, 95.0);
        p.link(0, (40.0, 80.0, 100.0, 20.0), (0, 90.0));
        let bytes = p.finish("Test");
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.starts_with("%PDF-1.4"));
        assert!(s.contains("/Count 1"));
        assert!(s.trim_end().ends_with("%%EOF"));
        // startxref and every xref entry must point at the right bytes.
        let xref_pos: usize = s.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        assert!(bytes[xref_pos..].starts_with(b"xref"));
        let table = String::from_utf8_lossy(&bytes[xref_pos..]).to_string();
        for (n, line) in table.lines().skip(3).take_while(|l| l.ends_with(" n ")).enumerate() {
            let off: usize = line[..10].parse().unwrap();
            assert!(bytes[off..].starts_with(format!("{} 0 obj", n + 1).as_bytes()), "object {} offset wrong", n + 1);
        }
    }

    #[test]
    fn bookmarks_are_chained_and_links_have_a_target() {
        let mut p = Pdf::new("A4");
        p.add_page();
        for (title, sub) in [("A", false), ("a1", true), ("a2", true), ("B", false)] {
            p.bookmark(title, sub, 100.0);
        }
        p.link(0, (1.0, 2.0, 3.0, 4.0), (0, 100.0));
        let s = String::from_utf8_lossy(&p.finish("T")).to_string();
        // 12 fixed objects, page and contents (13, 14), the link (15), the outline (16) and its 4 entries (17..=20).
        assert!(s.contains("/Outlines 16 0 R") && s.contains("/Annots [15 0 R]"));
        assert!(s.contains("/First 17 0 R /Last 20 0 R /Count 4"));
        assert!(s.contains("/Parent 16 0 R /Dest [13 0 R /XYZ 0 742 0] /Next 20 0 R /First 18 0 R /Last 19 0 R /Count 2"));
        assert!(s.contains("/Parent 17 0 R /Dest [13 0 R /XYZ 0 742 0] /Prev 18 0 R >>"));
    }

    #[test]
    fn an_amount_keeps_its_currency() {
        let mut p = Pdf::new("A4");
        p.text(10.0, 10.0, 10.0, Font::Bold, (0.0, 0.0, 0.0), "Pay ₹10");
        let s = String::from_utf8_lossy(&p.finish("T")).to_string();
        assert!(s.contains("/F2 10 Tf <50617920> Tj /F4 10 Tf <02> Tj /F2 10 Tf <3130> Tj ET"), "{s}");
        assert_eq!(text_width("₹", 10.0, Font::Regular), text_width("0", 10.0, Font::Regular));
        assert_eq!(encode("₩500"), b"KRW 500");
    }

    #[test]
    fn wraps() {
        let lines = wrap("the quick brown fox jumps over the lazy dog", 12.0, Font::Regular, 80.0);
        assert!(lines.len() > 2);
        assert!(lines.iter().all(|l| text_width(l, 12.0, Font::Regular) <= 80.0 || !l.contains(' ')));
    }
}
