//! A small `.xlsx` writer: sheets of text, numbers and links, with a bold frozen header row, filters, column widths
//! and a few fills. Enough for graphene's results workbook without a spreadsheet library. An xlsx file is a zip of
//! XML parts; strings are written inline, so there is no shared-strings table.

use std::fmt::Write as _;
use std::path::Path;

/// Cell styles (indexes into `styles.xml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Plain,
    Header,
    Link,
    Bad,
    Warn,
    Good,
}

impl Style {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Text(String),
    Number(f64),
    /// Shown text and target: a path relative to the workbook, or a URL.
    Link(String, String),
    Empty,
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub value: Value,
    pub style: Style,
}

impl Cell {
    pub fn text(s: impl Into<String>) -> Cell {
        Cell { value: Value::Text(s.into()), style: Style::Plain }
    }
    pub fn num(n: f64) -> Cell {
        Cell { value: Value::Number(n), style: Style::Plain }
    }
    pub fn link(text: impl Into<String>, target: impl Into<String>) -> Cell {
        Cell { value: Value::Link(text.into(), target.into()), style: Style::Link }
    }
    pub fn empty() -> Cell {
        Cell { value: Value::Empty, style: Style::Plain }
    }
    pub fn styled(mut self, style: Style) -> Cell {
        self.style = style;
        self
    }
}

impl From<&str> for Cell {
    fn from(s: &str) -> Cell {
        Cell::text(s)
    }
}

impl From<String> for Cell {
    fn from(s: String) -> Cell {
        Cell::text(s)
    }
}

pub struct Sheet {
    pub name: String,
    /// Column titles and widths (in characters).
    pub columns: Vec<(String, f64)>,
    pub rows: Vec<Vec<Cell>>,
}

impl Sheet {
    pub fn new(name: &str, columns: &[(&str, f64)]) -> Sheet {
        Sheet { name: name.into(), columns: columns.iter().map(|(t, w)| (t.to_string(), *w)).collect(), rows: vec![] }
    }
}

/// Excel's limit for one cell's text.
const MAX_CELL: usize = 32_000;

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(c),
            // Other control characters are not allowed in XML.
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn clip(s: &str) -> &str {
    if s.len() <= MAX_CELL {
        return s;
    }
    let mut end = MAX_CELL;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// `0` → `A`, `26` → `AA`.
fn col_name(mut i: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s
}

fn sheet_xml(sheet: &Sheet) -> (String, Vec<String>) {
    let ncols = sheet.columns.len().max(1);
    let last = format!("{}{}", col_name(ncols - 1), sheet.rows.len() + 1);
    let mut x = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
    );
    let _ = write!(x, "<dimension ref=\"A1:{last}\"/>");
    x.push_str("<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>");
    x.push_str("<sheetFormatPr defaultRowHeight=\"15\"/><cols>");
    for (i, (_, w)) in sheet.columns.iter().enumerate() {
        let _ = write!(x, "<col min=\"{n}\" max=\"{n}\" width=\"{w}\" customWidth=\"1\"/>", n = i + 1);
    }
    x.push_str("</cols><sheetData>");
    let mut links = vec![];
    let mut link_refs = String::new();
    let header: Vec<Cell> = sheet.columns.iter().map(|(t, _)| Cell::text(t.clone()).styled(Style::Header)).collect();
    for (r, row) in std::iter::once(&header).chain(sheet.rows.iter()).enumerate() {
        if r == 0 {
            x.push_str("<row r=\"1\" ht=\"24\" customHeight=\"1\">");
        } else {
            let _ = write!(x, "<row r=\"{}\">", r + 1);
        }
        for (c, cell) in row.iter().enumerate() {
            let at = format!("{}{}", col_name(c), r + 1);
            let s = cell.style.index();
            match &cell.value {
                Value::Empty => {}
                Value::Number(n) if n.is_finite() => {
                    let _ = write!(x, "<c r=\"{at}\" s=\"{s}\"><v>{n}</v></c>");
                }
                Value::Number(_) => {}
                Value::Text(t) => {
                    let _ =
                        write!(x, "<c r=\"{at}\" s=\"{s}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", esc(clip(t)));
                }
                Value::Link(t, target) => {
                    let _ =
                        write!(x, "<c r=\"{at}\" s=\"{s}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", esc(clip(t)));
                    links.push(target.clone());
                    let _ = write!(link_refs, "<hyperlink ref=\"{at}\" r:id=\"rId{}\"/>", links.len());
                }
            }
        }
        x.push_str("</row>");
    }
    x.push_str("</sheetData>");
    if !sheet.rows.is_empty() {
        let _ = write!(x, "<autoFilter ref=\"A1:{last}\"/>");
    }
    if !links.is_empty() {
        let _ = write!(x, "<hyperlinks>{link_refs}</hyperlinks>");
    }
    x.push_str("<pageMargins left=\"0.5\" right=\"0.5\" top=\"0.75\" bottom=\"0.75\" header=\"0.3\" footer=\"0.3\"/></worksheet>");
    (x, links)
}

fn link_target(t: &str) -> String {
    // Relative paths are resolved from the workbook's folder; spaces and the like must be escaped.
    if t.contains("://") {
        return esc(t);
    }
    let mut out = String::new();
    for b in t.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

// Every cell has a thin border, wraps its text and sits at the top, like a hand-made test-case sheet. The header
// is bold on a gold fill.
const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<fonts count="3"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font><font><u/><sz val="11"/><color rgb="FF0563C1"/><name val="Calibri"/></font></fonts>
<fills count="6"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFF4C344"/><bgColor indexed="64"/></patternFill></fill><fill><patternFill patternType="solid"><fgColor rgb="FFF8CBCB"/><bgColor indexed="64"/></patternFill></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFCE7B4"/><bgColor indexed="64"/></patternFill></fill><fill><patternFill patternType="solid"><fgColor rgb="FFCFEBD6"/><bgColor indexed="64"/></patternFill></fill></fills>
<borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border><border><left style="thin"><color rgb="FF404040"/></left><right style="thin"><color rgb="FF404040"/></right><top style="thin"><color rgb="FF404040"/></top><bottom style="thin"><color rgb="FF404040"/></bottom><diagonal/></border></borders>
<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
<cellXfs count="6">
<xf numFmtId="0" fontId="0" fillId="0" borderId="1" xfId="0" applyBorder="1" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf>
<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1" applyAlignment="1"><alignment horizontal="center" vertical="center" wrapText="1"/></xf>
<xf numFmtId="0" fontId="2" fillId="0" borderId="1" xfId="0" applyFont="1" applyBorder="1" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf>
<xf numFmtId="0" fontId="0" fillId="3" borderId="1" xfId="0" applyFill="1" applyBorder="1" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf>
<xf numFmtId="0" fontId="0" fillId="4" borderId="1" xfId="0" applyFill="1" applyBorder="1" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf>
<xf numFmtId="0" fontId="0" fillId="5" borderId="1" xfId="0" applyFill="1" applyBorder="1" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf>
</cellXfs>
<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>
</styleSheet>"#;

/// Excel's rules for sheet names: at most 31 characters, none of `[]:*?/\`.
fn sheet_name(s: &str) -> String {
    let n: String = s.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
    if n.is_empty() { "Sheet".into() } else { n }
}

/// The workbook as xlsx bytes.
pub fn build(sheets: &[Sheet]) -> Vec<u8> {
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    );
    let mut wb_sheets = String::new();
    let mut wb_rels = String::new();
    for (i, sheet) in sheets.iter().enumerate() {
        let n = i + 1;
        let _ = write!(
            types,
            "<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        );
        let _ = write!(wb_sheets, "<sheet name=\"{}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>", esc(&sheet_name(&sheet.name)));
        let _ = write!(
            wb_rels,
            "<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"
        );
        let (xml, links) = sheet_xml(sheet);
        files.push((format!("xl/worksheets/sheet{n}.xml"), xml.into_bytes()));
        if !links.is_empty() {
            let mut rels = String::from(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
            );
            for (j, t) in links.iter().enumerate() {
                let _ = write!(
                    rels,
                    "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
                    j + 1,
                    link_target(t)
                );
            }
            rels.push_str("</Relationships>");
            files.push((format!("xl/worksheets/_rels/sheet{n}.xml.rels"), rels.into_bytes()));
        }
    }
    types.push_str("</Types>");
    let styles_id = sheets.len() + 1;
    let _ = write!(
        wb_rels,
        "<Relationship Id=\"rId{styles_id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    );
    let workbook = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><bookViews><workbookView/></bookViews><sheets>{wb_sheets}</sheets></workbook>"
    );
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), types.into_bytes()),
        (
            "_rels/.rels".into(),
            b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>".to_vec(),
        ),
        ("xl/workbook.xml".into(), workbook.into_bytes()),
        (
            "xl/_rels/workbook.xml.rels".into(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{wb_rels}</Relationships>").into_bytes(),
        ),
        ("xl/styles.xml".into(), STYLES.as_bytes().to_vec()),
    ];
    parts.extend(files);
    zip(&parts)
}

/// Write the workbook to `path` through a temporary file, so a reader never sees half a file.
pub fn write(path: &Path, sheets: &[Sheet]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension(format!("xlsx.tmp{}", std::process::id()));
    std::fs::write(&tmp, build(sheets))?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

/// A zip archive of deflated entries.
fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![];
    let mut central = vec![];
    // 2026-01-01 00:00 in DOS format; the date has no meaning here.
    let (time, date): (u16, u16) = (0, ((2026 - 1980) << 9) | (1 << 5) | 1);
    for (name, data) in files {
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        let crc = crc32(data);
        let offset = out.len() as u32;
        let header = |sig: u32, central: bool| {
            let mut h = vec![];
            h.extend(sig.to_le_bytes());
            if central {
                h.extend(20u16.to_le_bytes()); // made by
            }
            h.extend(20u16.to_le_bytes()); // version needed
            h.extend(0x0800u16.to_le_bytes()); // UTF-8 names
            h.extend(8u16.to_le_bytes()); // deflate
            h.extend(time.to_le_bytes());
            h.extend(date.to_le_bytes());
            h.extend(crc.to_le_bytes());
            h.extend((packed.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // extra
            if central {
                h.extend(0u16.to_le_bytes()); // comment
                h.extend(0u16.to_le_bytes()); // disk
                h.extend(0u16.to_le_bytes()); // internal attributes
                h.extend(0u32.to_le_bytes()); // external attributes
                h.extend(offset.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(header(0x0403_4b50, false));
        out.extend(&packed);
        central.extend(header(0x0201_4b50, true));
    }
    let cd_offset = out.len() as u32;
    let cd_len = central.len() as u32;
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]); // disk numbers
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend(cd_len.to_le_bytes());
    out.extend(cd_offset.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names() {
        assert_eq!(col_name(0), "A");
        assert_eq!(col_name(25), "Z");
        assert_eq!(col_name(26), "AA");
        assert_eq!(col_name(27), "AB");
        assert_eq!(col_name(701), "ZZ");
        assert_eq!(col_name(702), "AAA");
    }

    #[test]
    fn crc_matches_the_zip_standard() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn cells_are_escaped_and_links_are_listed() {
        let mut s = Sheet::new("Issues", &[("Title", 30.0), ("Shot", 10.0)]);
        s.rows.push(vec![Cell::text("a < b & \"c\"\u{1}"), Cell::link("open", "runs/x y/a.jpg")]);
        let (xml, links) = sheet_xml(&s);
        assert!(xml.contains("a &lt; b &amp; &quot;c&quot;</t>"));
        assert!(xml.contains("<hyperlink ref=\"B2\" r:id=\"rId1\"/>"));
        assert_eq!(links, ["runs/x y/a.jpg"]);
        assert_eq!(link_target("runs/x y/a.jpg"), "runs/x%20y/a.jpg");
        let bytes = build(&[s]);
        assert_eq!(&bytes[..4], b"PK\x03\x04");
    }
}
