//! A small `.xlsx` writer: sheets of text, numbers, links and pictures, with a bold frozen header row, filters,
//! column widths and a few fills. Enough for graphene's results workbook without a spreadsheet library. An xlsx file
//! is a zip of XML parts; strings are written inline, so there is no shared-strings table.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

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
    /// A picture drawn inside the cell, scaled to fit it.
    Picture(Picture),
    Empty,
}

/// A JPEG to show in a cell. The same `jpeg` (by pointer) in several cells is stored once.
#[derive(Debug, Clone)]
pub struct Picture {
    pub jpeg: Arc<Vec<u8>>,
    /// Pixel size of `jpeg`; only its shape matters, the cell decides the shown size.
    pub width: u32,
    pub height: u32,
    /// Opened when the picture is clicked: a path relative to the workbook, or a URL.
    pub link: Option<String>,
    /// Alt text.
    pub alt: String,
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
    pub fn picture(p: Picture) -> Cell {
        Cell { value: Value::Picture(p), style: Style::Plain }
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

/// Tallest a picture is shown, in pixels.
const PICTURE_MAX_PX: f64 = 240.0;
/// Space between a picture and its cell's edges, in pixels.
const PICTURE_PAD_PX: f64 = 4.0;
/// Excel's tallest row, in points.
const MAX_ROW_PT: f64 = 409.0;
const EMU_PER_PX: f64 = 9525.0;

/// A column's width in pixels, as Excel draws it with the default font (7 px per character).
fn col_px(width: f64) -> f64 {
    (width * 7.0 + 0.49).floor()
}

/// About how tall a row must be (in points) to show its wrapped text.
fn text_height(row: &[Cell], columns: &[(String, f64)]) -> f64 {
    let mut tallest = 1usize;
    for (c, cell) in row.iter().enumerate() {
        let (Value::Text(t) | Value::Link(t, _)) = &cell.value else { continue };
        let per_line = columns.get(c).map_or(10.0, |(_, w)| *w * 1.1).max(1.0);
        let lines: usize = clip(t).split('\n').map(|l| ((l.chars().count() as f64 / per_line).ceil() as usize).max(1)).sum();
        tallest = tallest.max(lines);
    }
    tallest as f64 * 15.0 + 4.0
}

/// A picture placed in a cell: its zero-based column and row, and its box in EMUs from the cell's top-left corner.
struct Placed {
    col: usize,
    row: usize,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    /// Where it sits from the sheet's top-left corner, in EMUs. Excel goes by the cell; Quick Look and Numbers go by
    /// this. Rows Excel fits to their text are guessed at, so it can be a little off further down.
    left: i64,
    top: i64,
    pic: Picture,
}

/// The shown size (in pixels) of a picture in a column `width` characters wide.
fn fit(pic: &Picture, width: f64) -> (f64, f64) {
    let (w, h) = (pic.width.max(1) as f64, pic.height.max(1) as f64);
    let room = (col_px(width) - 2.0 * PICTURE_PAD_PX).max(8.0);
    let scale = (room / w).min(PICTURE_MAX_PX / h);
    ((w * scale).floor().max(1.0), (h * scale).floor().max(1.0))
}

struct SheetParts {
    xml: String,
    links: Vec<String>,
    pictures: Vec<Placed>,
}

fn sheet_xml(sheet: &Sheet) -> SheetParts {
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
    let mut pictures = vec![];
    let mut link_refs = String::new();
    let header: Vec<Cell> = sheet.columns.iter().map(|(t, _)| Cell::text(t.clone()).styled(Style::Header)).collect();
    let width = |c: usize| sheet.columns.get(c).map_or(10.0, |(_, w)| *w);
    let col_left = |c: usize| (0..c).map(|i| col_px(width(i))).sum::<f64>();
    let mut row_top_px = 0.0;
    for (r, row) in std::iter::once(&header).chain(sheet.rows.iter()).enumerate() {
        let picture_px = row
            .iter()
            .enumerate()
            .filter_map(|(c, cell)| match &cell.value {
                Value::Picture(p) => Some(fit(p, width(c)).1),
                _ => None,
            })
            .fold(None, |m: Option<f64>, h| Some(m.map_or(h, |m| m.max(h))));
        let top = row_top_px;
        if r == 0 {
            x.push_str("<row r=\"1\" ht=\"24\" customHeight=\"1\">");
            row_top_px += 24.0 / 0.75;
        } else if let Some(px) = picture_px {
            // Excel does not fit a row to a picture, so give the row a height that shows both it and the text.
            let pt = ((px + 2.0 * PICTURE_PAD_PX) * 0.75).max(text_height(row, &sheet.columns)).min(MAX_ROW_PT).ceil();
            let _ = write!(x, "<row r=\"{}\" ht=\"{pt}\" customHeight=\"1\">", r + 1);
            row_top_px += pt / 0.75;
            for (c, cell) in row.iter().enumerate() {
                let Value::Picture(p) = &cell.value else { continue };
                let (w, h) = fit(p, width(c));
                // Shrink a picture that would poke out of a row cut short at Excel's limit.
                let h_max = pt / 0.75 - 2.0 * PICTURE_PAD_PX;
                let (w, h) = if h > h_max { ((w * h_max / h).floor().max(1.0), h_max.floor().max(1.0)) } else { (w, h) };
                let (dx, dy) = (((col_px(width(c)) - w) / 2.0).max(0.0), PICTURE_PAD_PX);
                pictures.push(Placed {
                    col: c,
                    row: r,
                    x: (dx * EMU_PER_PX) as i64,
                    y: (dy * EMU_PER_PX) as i64,
                    cx: (w * EMU_PER_PX) as i64,
                    cy: (h * EMU_PER_PX) as i64,
                    left: ((col_left(c) + dx) * EMU_PER_PX) as i64,
                    top: ((top + dy) * EMU_PER_PX) as i64,
                    pic: p.clone(),
                });
            }
        } else {
            let _ = write!(x, "<row r=\"{}\">", r + 1);
            row_top_px += text_height(row, &sheet.columns).min(MAX_ROW_PT) / 0.75;
        }
        for (c, cell) in row.iter().enumerate() {
            let at = format!("{}{}", col_name(c), r + 1);
            let s = cell.style.index();
            match &cell.value {
                Value::Number(n) if n.is_finite() => {
                    let _ = write!(x, "<c r=\"{at}\" s=\"{s}\"><v>{n}</v></c>");
                }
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
                // An empty cell, so it still gets the border.
                Value::Picture(_) => {
                    let _ = write!(x, "<c r=\"{at}\" s=\"{s}\"/>");
                }
                Value::Empty | Value::Number(_) => {}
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
    x.push_str("<pageMargins left=\"0.5\" right=\"0.5\" top=\"0.75\" bottom=\"0.75\" header=\"0.3\" footer=\"0.3\"/>");
    if !pictures.is_empty() {
        // The drawing's relationship comes after the hyperlinks'.
        let _ = write!(x, "<drawing r:id=\"rId{}\"/>", links.len() + 1);
    }
    x.push_str("</worksheet>");
    SheetParts { xml: x, links, pictures }
}

/// The drawing part of a sheet's pictures and its relationships. `media` maps each picture (by pointer) to its
/// file number under `xl/media/`.
fn drawing_xml(pictures: &[Placed], media: &HashMap<*const Vec<u8>, usize>) -> (String, String) {
    let mut d = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
    );
    let mut rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    let mut rel_of: HashMap<usize, usize> = HashMap::new();
    let mut next = 0;
    for (i, p) in pictures.iter().enumerate() {
        let m = media[&Arc::as_ptr(&p.pic.jpeg)];
        let image_rel = *rel_of.entry(m).or_insert_with(|| {
            next += 1;
            let _ = write!(
                rels,
                "<Relationship Id=\"rId{next}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/image{m}.jpeg\"/>"
            );
            next
        });
        let click = match &p.pic.link {
            Some(t) => {
                next += 1;
                let _ = write!(
                    rels,
                    "<Relationship Id=\"rId{next}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
                    link_target(t)
                );
                format!("<a:hlinkClick r:id=\"rId{next}\"/>")
            }
            None => String::new(),
        };
        // Anchored to its cell at both corners, so it moves, sorts and hides with its row.
        let _ = write!(
            d,
            "<xdr:twoCellAnchor><xdr:from><xdr:col>{c}</xdr:col><xdr:colOff>{x}</xdr:colOff><xdr:row>{r}</xdr:row><xdr:rowOff>{y}</xdr:rowOff></xdr:from><xdr:to><xdr:col>{c}</xdr:col><xdr:colOff>{x2}</xdr:colOff><xdr:row>{r}</xdr:row><xdr:rowOff>{y2}</xdr:rowOff></xdr:to><xdr:pic><xdr:nvPicPr><xdr:cNvPr id=\"{id}\" name=\"Picture {id}\" descr=\"{alt}\">{click}</xdr:cNvPr><xdr:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></xdr:cNvPicPr></xdr:nvPicPr><xdr:blipFill><a:blip r:embed=\"rId{image_rel}\"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:xfrm><a:off x=\"{left}\" y=\"{top}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:ln w=\"9525\"><a:solidFill><a:srgbClr val=\"BFBFBF\"/></a:solidFill></a:ln></xdr:spPr></xdr:pic><xdr:clientData/></xdr:twoCellAnchor>",
            c = p.col,
            r = p.row,
            x = p.x,
            y = p.y,
            x2 = p.x + p.cx,
            y2 = p.y + p.cy,
            cx = p.cx,
            cy = p.cy,
            left = p.left,
            top = p.top,
            id = i + 2,
            alt = esc(&p.pic.alt),
        );
    }
    d.push_str("</xdr:wsDr>");
    rels.push_str("</Relationships>");
    (d, rels)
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
    zip(&parts(sheets))
}

/// The workbook's files: names in the zip and contents.
fn parts(sheets: &[Sheet]) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    );
    let mut wb_sheets = String::new();
    let mut wb_rels = String::new();
    // Each picture's bytes are stored once, however many cells show them.
    let mut media: HashMap<*const Vec<u8>, usize> = HashMap::new();
    let mut drawings = 0;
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
        let parts = sheet_xml(sheet);
        files.push((format!("xl/worksheets/sheet{n}.xml"), parts.xml.into_bytes()));
        if parts.links.is_empty() && parts.pictures.is_empty() {
            continue;
        }
        let mut rels = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        );
        for (j, t) in parts.links.iter().enumerate() {
            let _ = write!(
                rels,
                "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
                j + 1,
                link_target(t)
            );
        }
        if !parts.pictures.is_empty() {
            drawings += 1;
            let _ = write!(
                rels,
                "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing\" Target=\"../drawings/drawing{drawings}.xml\"/>",
                parts.links.len() + 1
            );
            let _ = write!(
                types,
                "<Override PartName=\"/xl/drawings/drawing{drawings}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.drawing+xml\"/>"
            );
            for p in &parts.pictures {
                let key = Arc::as_ptr(&p.pic.jpeg);
                if !media.contains_key(&key) {
                    let m = media.len() + 1;
                    media.insert(key, m);
                    files.push((format!("xl/media/image{m}.jpeg"), p.pic.jpeg.to_vec()));
                }
            }
            let (drawing, drawing_rels) = drawing_xml(&parts.pictures, &media);
            files.push((format!("xl/drawings/drawing{drawings}.xml"), drawing.into_bytes()));
            files.push((format!("xl/drawings/_rels/drawing{drawings}.xml.rels"), drawing_rels.into_bytes()));
        }
        rels.push_str("</Relationships>");
        files.push((format!("xl/worksheets/_rels/sheet{n}.xml.rels"), rels.into_bytes()));
    }
    if !media.is_empty() {
        types = types.replacen(
            "<Default Extension=\"xml\"",
            "<Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/><Default Extension=\"xml\"",
            1,
        );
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
    parts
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

/// A zip archive of deflated entries; pictures, already compressed, are stored as they are.
fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![];
    let mut central = vec![];
    // 2026-01-01 00:00 in DOS format; the date has no meaning here.
    let (time, date): (u16, u16) = (0, ((2026 - 1980) << 9) | (1 << 5) | 1);
    for (name, data) in files {
        let stored = name.ends_with(".jpeg");
        let packed: std::borrow::Cow<[u8]> = if stored { data.into() } else { miniz_oxide::deflate::compress_to_vec(data, 6).into() };
        let method: u16 = if stored { 0 } else { 8 };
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
            h.extend(method.to_le_bytes());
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
        out.extend(packed.iter());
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
        let parts = sheet_xml(&s);
        assert!(parts.xml.contains("a &lt; b &amp; &quot;c&quot;</t>"));
        assert!(parts.xml.contains("<hyperlink ref=\"B2\" r:id=\"rId1\"/>"));
        assert_eq!(parts.links, ["runs/x y/a.jpg"]);
        assert_eq!(link_target("runs/x y/a.jpg"), "runs/x%20y/a.jpg");
        let bytes = build(&[s]);
        assert_eq!(&bytes[..4], b"PK\x03\x04");
    }

    #[test]
    fn pictures_sit_in_their_cells_and_are_stored_once() {
        let shot = Picture {
            jpeg: Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9]),
            width: 200,
            height: 400,
            link: Some("runs/r 1/shot.jpg".into()),
            alt: "Screenshot of step 3".into(),
        };
        let mut s = Sheet::new("Cases", &[("Result", 30.0), ("Evidence", 22.0)]);
        s.rows.push(vec![Cell::text("Fail"), Cell::picture(shot.clone())]);
        s.rows.push(vec![Cell::text("short"), Cell::link("log", "runs/r1/log.json")]);
        let mut again = Sheet::new("History", &[("Evidence", 22.0)]);
        again.rows.push(vec![Cell::picture(shot)]);

        let p = sheet_xml(&s);
        // A 22-character column is 154 px wide. The 200x400 picture is shown at most 240 px tall, so 120x240,
        // centred (17 px in), in a row of (240 + 8) px = 186 pt.
        assert_eq!(fit(&p.pictures[0].pic, 22.0), (120.0, 240.0));
        assert!(p.xml.contains("<row r=\"2\" ht=\"186\" customHeight=\"1\">"), "{}", p.xml);
        assert!(p.xml.contains("<row r=\"3\">"), "rows without pictures fit their text");
        assert!(p.xml.contains("<c r=\"B2\" s=\"0\"/>"), "the picture's cell keeps its border");
        assert!(p.xml.contains("<pageMargins") && p.xml.ends_with("<drawing r:id=\"rId2\"/></worksheet>"));
        assert_eq!((p.pictures[0].col, p.pictures[0].row, p.pictures[0].x), (1, 1, 17 * 9525));
        // Below the 24 pt (32 px) header and right of the 210 px first column.
        assert_eq!((p.pictures[0].left, p.pictures[0].top), ((210 + 17) * 9525, (32 + 4) * 9525));

        let files = parts(&[s, again]);
        let file = |n: &str| files.iter().find(|(f, _)| f == n).map(|(_, d)| String::from_utf8_lossy(d).to_string());
        assert_eq!(files.iter().filter(|(f, _)| f.starts_with("xl/media/")).count(), 1, "one copy of the picture");
        let types = file("[Content_Types].xml").unwrap();
        assert!(types.contains("Extension=\"jpeg\"") && types.contains("/xl/drawings/drawing2.xml"));
        let rels = file("xl/worksheets/_rels/sheet1.xml.rels").unwrap();
        assert!(rels.contains("Id=\"rId1\"") && rels.contains("Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing\" Target=\"../drawings/drawing1.xml\""));
        let drawing = file("xl/drawings/drawing1.xml").unwrap();
        assert!(drawing.contains("<xdr:from><xdr:col>1</xdr:col>") && drawing.contains("descr=\"Screenshot of step 3\""));
        let drawing_rels = file("xl/drawings/_rels/drawing1.xml.rels").unwrap();
        assert!(drawing_rels.contains("Target=\"../media/image1.jpeg\""));
        assert!(drawing_rels.contains("Target=\"runs/r%201/shot.jpg\" TargetMode=\"External\""), "a click opens the full file");
        assert!(file("xl/drawings/_rels/drawing2.xml.rels").unwrap().contains("../media/image1.jpeg"));
    }
}
