//! Tiny PDF 1.4 writer: standard Type1 fonts (no embedding), JPEG images,
//! rectangles and lines. Coordinates passed in are measured from the *top*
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
        '\t' => Some(b' '),
        _ => None,
    }
}

pub fn encode(s: &str) -> Vec<u8> {
    let mut out = vec![];
    for c in s.chars() {
        match c {
            '→' => out.extend_from_slice(b"->"),
            '⚠' | '⚑' => out.push(b'!'),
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
        Pdf { w, h, pages: vec![], images: vec![] }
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

    pub fn finish(self, title: &str) -> Vec<u8> {
        let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets: Vec<usize> = vec![];
        let n_img = self.images.len();
        let first_page_obj = 7 + n_img;
        let obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        };
        // 1 catalog, 2 pages
        obj(&mut out, &mut offsets, b"<< /Type /Catalog /Pages 2 0 R >>");
        let kids: Vec<String> = (0..self.pages.len()).map(|i| format!("{} 0 R", first_page_obj + i * 2)).collect();
        obj(&mut out, &mut offsets, format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), self.pages.len()).as_bytes());
        // 3-5 fonts, 6 info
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
            format!(
                "<< /Title {} /Producer (graphine) /Creator (graphine {}) >>",
                hex(&[&[0xFEu8, 0xFF][..], &utf16be(title)].concat()),
                env!("CARGO_PKG_VERSION")
            )
            .as_bytes(),
        );
        // images
        for (data, w, h) in &self.images {
            let mut body = format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", data.len()).into_bytes();
            body.extend_from_slice(data);
            body.extend_from_slice(b"\nendstream");
            obj(&mut out, &mut offsets, &body);
        }
        let xobjects: String = (0..n_img).map(|i| format!("/Im{i} {} 0 R ", 7 + i)).collect();
        // pages
        for (i, content) in self.pages.iter().enumerate() {
            let content_id = first_page_obj + i * 2 + 1;
            obj(
                &mut out,
                &mut offsets,
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> /XObject << {xobjects}>> >> /Contents {content_id} 0 R >>",
                    self.w, self.h
                )
                .as_bytes(),
            );
            let mut body = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
            body.extend_from_slice(content.as_bytes());
            body.extend_from_slice(b"\nendstream");
            obj(&mut out, &mut offsets, &body);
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

fn utf16be(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_be_bytes()).collect()
}

/// Drawing on a specific page (used for footers after layout).
pub struct PageRef<'a> {
    ops: &'a mut String,
    h: f32,
}

impl PageRef<'_> {
    pub fn text(&mut self, x: f32, baseline_from_top: f32, size: f32, font: Font, color: Rgb, s: &str) {
        let _ = writeln!(
            self.ops,
            "BT /{} {size} Tf {} {} {} rg {x} {} Td {} Tj ET",
            font.name(),
            color.0,
            color.1,
            color.2,
            self.h - baseline_from_top,
            hex(&encode(s))
        );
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
    fn wraps() {
        let lines = wrap("the quick brown fox jumps over the lazy dog", 12.0, Font::Regular, 80.0);
        assert!(lines.len() > 2);
        assert!(lines.iter().all(|l| text_width(l, 12.0, Font::Regular) <= 80.0 || !l.contains(' ')));
    }
}
