//! A Figma frame exported as SVG ("Export → SVG", with "Outline text" off): read into the same layers as Figma's API
//! gives, so that `match_design` needs no token and no account that may use the API. Every Figma plan can export.
//!
//! An SVG keeps texts with their font, colour and place, and shapes with their box, fill, border and corners. It loses
//! how a text of one line is aligned in its box (its place is kept) and, unless "Include id attribute" was on, the
//! layers' names. A text's width is not in the file either: it is reckoned from its letters.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

/// x' = sx·x + tx, y' = sy·y + ty: the transforms Figma writes (none, a translation, or a scale), not rotations.
#[derive(Clone, Copy)]
struct Place {
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
}

impl Place {
    fn then(self, t: &str) -> Option<Place> {
        let n = |s: &str| -> Vec<f64> { s.split([' ', ',']).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect() };
        let t = t.trim();
        let (sx, sy, tx, ty) = if let Some(a) = t.strip_prefix("translate(").and_then(|r| r.strip_suffix(')')) {
            let v = n(a);
            (1.0, 1.0, *v.first()?, v.get(1).copied().unwrap_or(0.0))
        } else if let Some(a) = t.strip_prefix("matrix(").and_then(|r| r.strip_suffix(')')) {
            let v = n(a);
            if v.len() != 6 || v[1].abs() > 1e-6 || v[2].abs() > 1e-6 {
                return None; // turned: not a box any more
            }
            (v[0], v[3], v[4], v[5])
        } else {
            let v = n(t.strip_prefix("scale(").and_then(|r| r.strip_suffix(')'))?);
            (*v.first()?, v.get(1).copied().unwrap_or(*v.first()?), 0.0, 0.0)
        };
        Some(Place { sx: self.sx * sx, sy: self.sy * sy, tx: self.sx * tx + self.tx, ty: self.sy * ty + self.ty })
    }
    fn at(&self, x: f64, y: f64) -> (f64, f64) {
        (self.sx * x + self.tx, self.sy * y + self.ty)
    }
}

/// `#RGB`, `#RRGGBB`, `white`, `black`: Figma's colour object; nothing for `none` or a gradient.
fn colour(c: &str, opacity: f64) -> Option<Value> {
    let c = c.trim().to_lowercase();
    let hex = match c.as_str() {
        "white" => "ffffff".to_string(),
        "black" => "000000".to_string(),
        s => {
            let h = s.strip_prefix('#')?;
            match h.len() {
                3 => h.chars().flat_map(|ch| [ch, ch]).collect(),
                6 => h.to_string(),
                _ => return None,
            }
        }
    };
    let v = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|b| b as f64 / 255.0);
    Some(json!({"type": "SOLID", "color": {"r": v(0)?, "g": v(2)?, "b": v(4)?, "a": 1.0}, "opacity": opacity}))
}

/// The box of a path, from its points (Figma writes absolute commands).
fn path_box(d: &str) -> Option<(f64, f64, f64, f64)> {
    let mut nums: Vec<(char, f64)> = vec![];
    let mut cmd = 'M';
    let mut cur = String::new();
    let flush = |cur: &mut String, cmd: char, nums: &mut Vec<(char, f64)>| {
        if let Ok(v) = cur.parse::<f64>() {
            nums.push((cmd, v));
        }
        cur.clear();
    };
    for ch in d.chars() {
        if ch.is_ascii_alphabetic() && ch != 'e' && ch != 'E' {
            flush(&mut cur, cmd, &mut nums);
            cmd = ch;
            if cmd.is_ascii_lowercase() {
                return None; // relative points: not drawn by Figma, and not worth following
            }
        } else if ch == ',' || ch.is_whitespace() || (ch == '-' && !cur.is_empty() && !cur.ends_with(['e', 'E'])) {
            flush(&mut cur, cmd, &mut nums);
            if ch == '-' {
                cur.push(ch);
            }
        } else {
            cur.push(ch);
        }
    }
    flush(&mut cur, cmd, &mut nums);
    let (mut xs, mut ys) = (vec![], vec![]);
    let mut k = 0;
    let mut last = ' ';
    for (c, v) in nums {
        if c != last {
            k = 0;
            last = c;
        }
        match c {
            'H' => xs.push(v),
            'V' => ys.push(v),
            'A' => {
                // rx ry rotation large sweep x y: only the end point is a place.
                if k % 7 == 5 {
                    xs.push(v)
                } else if k % 7 == 6 {
                    ys.push(v)
                }
            }
            _ => {
                if k % 2 == 0 {
                    xs.push(v)
                } else {
                    ys.push(v)
                }
            }
        }
        k += 1;
    }
    let min = |v: &[f64]| v.iter().copied().fold(f64::MAX, f64::min);
    let max = |v: &[f64]| v.iter().copied().fold(f64::MIN, f64::max);
    (!xs.is_empty() && !ys.is_empty()).then(|| (min(&xs), min(&ys), max(&xs), max(&ys)))
}

/// How wide a line of text is drawn, in em: from its letters, as in a common sans-serif font.
fn em_width(line: &str, weight: f64) -> f64 {
    let w: f64 = line
        .chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | 'I' => 0.27,
            ' ' | 'f' | 't' | 'r' | '(' | ')' | '-' => 0.33,
            'm' | 'w' | 'M' | 'W' | '@' => 0.85,
            '0'..='9' => 0.56,
            c if c.is_uppercase() => 0.67,
            _ => 0.54,
        })
        .sum();
    w * (1.0 + (weight - 400.0).max(0.0) / 100.0 * 0.03)
}

struct Shape {
    #[allow(dead_code)]
    id: String,
    rect: (f64, f64, f64, f64),
    node: Value,
}

/// Read an SVG export into Figma's answer for one frame: `{"nodes": {"<id>": {"document": …}}}`.
pub fn read(svg: &str, name: &str, id: &str, ignore_layers: &[String]) -> Result<Value> {
    let doc = roxmltree::Document::parse(svg).context("the design file is not an SVG that can be read")?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        bail!("the design file is not an SVG");
    }
    let num = |s: Option<&str>| s.and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok());
    let view: Vec<f64> = root.attribute("viewBox").unwrap_or_default().split([' ', ',']).filter_map(|x| x.parse().ok()).collect();
    let width = num(root.attribute("width")).or(view.get(2).copied()).context("the SVG has no width")?;
    let height = num(root.attribute("height")).or(view.get(3).copied()).context("the SVG has no height")?;
    if !root.descendants().any(|n| n.tag_name().name() == "text")
        && root.descendants().filter(|n| n.tag_name().name() == "path").count() > 20
    {
        bail!("the SVG has no texts, only shapes: export it again with \"Outline text\" off (Export → SVG → …)");
    }
    let skip: Vec<String> = ignore_layers.iter().map(|n| norm_name(n)).collect();
    let mut shapes: Vec<Shape> = vec![];
    let mut texts: Vec<Shape> = vec![];
    let mut background = None;
    let mut k = 0;
    walk(root, Place { sx: 1.0, sy: 1.0, tx: 0.0, ty: 0.0 }, 1.0, &skip, &mut |kind, node, place, opacity| {
        k += 1;
        let a = |n: &str| node.attribute(n);
        let fill = a("fill").and_then(|f| colour(f, opacity * num(a("fill-opacity")).unwrap_or(1.0)));
        let stroke = a("stroke").and_then(|s| colour(s, opacity * num(a("stroke-opacity")).unwrap_or(1.0)));
        let stroke_w = num(a("stroke-width")).unwrap_or(1.0);
        let id = a("id").unwrap_or_default().to_string();
        match kind {
            "rect" | "path" | "circle" | "ellipse" => {
                let b = match kind {
                    "rect" => {
                        let (x, y) = (num(a("x")).unwrap_or(0.0), num(a("y")).unwrap_or(0.0));
                        Some((x, y, x + num(a("width"))?, y + num(a("height"))?))
                    }
                    "circle" => {
                        let (x, y, r) = (num(a("cx"))?, num(a("cy"))?, num(a("r"))?);
                        Some((x - r, y - r, x + r, y + r))
                    }
                    "ellipse" => {
                        let (x, y, rx, ry) = (num(a("cx"))?, num(a("cy"))?, num(a("rx"))?, num(a("ry"))?);
                        Some((x - rx, y - ry, x + rx, y + ry))
                    }
                    _ => path_box(a("d")?),
                }?;
                let (x1, y1) = place.at(b.0, b.1);
                let (x2, y2) = place.at(b.2, b.3);
                let rect = (x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs());
                if fill.is_none() && stroke.is_none() || rect.2 < 1.0 || rect.3 < 1.0 {
                    return Some(());
                }
                // (The first shape over the whole frame is its background.)
                if background.is_none() && rect.0 <= 0.5 && rect.1 <= 0.5 && rect.2 >= width - 1.0 && rect.3 >= height - 1.0 {
                    background = fill.clone();
                    return Some(());
                }
                let mut n = json!({"id": format!("{id}#{k}"), "name": id, "type": "RECTANGLE",
                    "absoluteBoundingBox": {"x": rect.0, "y": rect.1, "width": rect.2, "height": rect.3},
                    "fills": fill.into_iter().collect::<Vec<_>>(), "strokes": stroke.into_iter().collect::<Vec<_>>(),
                    "strokeWeight": if a("stroke").is_some() { stroke_w } else { 0.0 }, "children": []});
                if kind == "rect" {
                    if let Some(r) = num(a("rx")) {
                        n["cornerRadius"] = json!(r * place.sx.abs());
                    }
                } else if kind == "circle" {
                    n["cornerRadius"] = json!(rect.2 / 2.0);
                }
                // (A border inside or outside a shape is drawn as a second one around the same place: one shape.)
                let same = |o: &(f64, f64, f64, f64)| {
                    (o.0 - rect.0).abs() <= 1.5 && (o.1 - rect.1).abs() <= 1.5 && (o.2 - rect.2).abs() <= 3.0 && (o.3 - rect.3).abs() <= 3.0
                };
                if let Some(o) = shapes.iter_mut().find(|o| same(&o.rect)) {
                    for k in ["fills", "strokes"] {
                        if o.node[k].as_array().is_none_or(Vec::is_empty) {
                            o.node[k] = n[k].clone();
                        }
                    }
                    if n["strokeWeight"].as_f64().unwrap_or(0.0) > 0.0 {
                        o.node["strokeWeight"] = n["strokeWeight"].clone();
                    }
                    if o.node.get("cornerRadius").is_none() {
                        if let Some(r) = n.get("cornerRadius") {
                            o.node["cornerRadius"] = r.clone();
                        }
                    }
                    return Some(());
                }
                shapes.push(Shape { id, rect, node: n });
            }
            "text" => {
                let size = num(a("font-size")).unwrap_or(16.0) * place.sy.abs();
                let weight = num(a("font-weight")).unwrap_or(400.0);
                let mut lines: Vec<(f64, f64, String)> = vec![];
                for t in node.children().filter(|c| c.tag_name().name() == "tspan") {
                    let s: String = t.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect();
                    let (x, y) = place.at(num(t.attribute("x")).unwrap_or(0.0), num(t.attribute("y")).unwrap_or(0.0));
                    lines.push((x, y, s));
                }
                if lines.is_empty() {
                    let s: String = node.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect();
                    let (x, y) = place.at(num(a("x")).unwrap_or(0.0), num(a("y")).unwrap_or(0.0));
                    lines.push((x, y, s));
                }
                let text: String = lines.iter().map(|l| l.2.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                if text.is_empty() {
                    return Some(());
                }
                // (A clock at the top is the phone's status bar.)
                let first_y = lines[0].1;
                if first_y < 60.0 && text.len() <= 5 && text.contains(':') && text.chars().all(|c| c.is_ascii_digit() || c == ':') {
                    return Some(());
                }
                let spans: Vec<(f64, f64)> = lines.iter().map(|(x, _, s)| (*x, x + em_width(s.trim_end(), weight) * size)).collect();
                let x1 = spans.iter().map(|s| s.0).fold(f64::MAX, f64::min);
                let x2 = spans.iter().map(|s| s.1).fold(f64::MIN, f64::max);
                let top = first_y - size * 0.85;
                let bottom = lines.last().map_or(first_y, |l| l.1) + size * 0.25;
                // (Lines of one text sharing their start, end or middle say how it is aligned; one line does not.)
                // (Starts are exact; ends and middles come from reckoned widths, so within half a letter.)
                let within = |f: &dyn Fn(&(f64, f64)) -> f64, d: f64| spans.windows(2).all(|w| (f(&w[0]) - f(&w[1])).abs() <= d);
                let same = |f: &dyn Fn(&(f64, f64)) -> f64| within(f, 2.0);
                let near = |f: &dyn Fn(&(f64, f64)) -> f64| within(f, (size * 0.5).max(2.0));
                let align = if spans.len() < 2 {
                    Value::Null
                } else if same(&|s| s.0) {
                    json!("LEFT")
                } else if near(&|s| s.1) {
                    json!("RIGHT")
                } else if near(&|s| (s.0 + s.1) / 2.0) {
                    json!("CENTER")
                } else {
                    Value::Null
                };
                let rect = (x1, top, x2 - x1, bottom - top);
                let n = json!({"id": format!("{id}#{k}"), "name": if id.is_empty() { text.clone() } else { id.clone() },
                    "type": "TEXT", "characters": text,
                    "absoluteBoundingBox": {"x": rect.0, "y": rect.1, "width": rect.2, "height": rect.3},
                    "fills": fill.into_iter().collect::<Vec<_>>(),
                    "style": {"fontFamily": a("font-family").unwrap_or_default().trim_matches(['"', '\'']),
                              "fontSize": size, "fontWeight": weight, "textAlignHorizontal": align}});
                texts.push(Shape { id, rect, node: n });
            }
            _ => {}
        }
        Some(())
    });
    // Figma's layers hold what is drawn over them; an SVG draws them one after the other. Each text goes into the
    // smallest shape around it, and each shape into the smallest larger one around it.
    let holds = |o: &(f64, f64, f64, f64), i: &(f64, f64, f64, f64)| {
        i.0 >= o.0 - 0.5 && i.1 >= o.1 - 0.5 && i.0 + i.2 <= o.0 + o.2 + 0.5 && i.1 + i.3 <= o.1 + o.3 + 0.5
    };
    let area = |r: &(f64, f64, f64, f64)| r.2 * r.3;
    let mut order: Vec<usize> = (0..shapes.len()).collect();
    order.sort_by(|a, b| area(&shapes[*a].rect).total_cmp(&area(&shapes[*b].rect)));
    let parent_of = |r: &(f64, f64, f64, f64), me: Option<usize>| -> Option<usize> {
        order.iter().copied().find(|j| Some(*j) != me && area(&shapes[*j].rect) > area(r) && holds(&shapes[*j].rect, r))
    };
    let mut children: Vec<Vec<Value>> = vec![vec![]; shapes.len()];
    let mut top: Vec<Value> = vec![];
    for t in texts {
        match parent_of(&t.rect, None) {
            Some(p) => children[p].push(t.node),
            None => top.push(t.node),
        }
    }
    // (Smallest first: a shape's children are complete before it goes into its own parent.)
    let parents: Vec<Option<usize>> = (0..shapes.len()).map(|i| parent_of(&shapes[i].rect, Some(i))).collect();
    let mut nodes: Vec<Option<Value>> = shapes.into_iter().map(|s| Some(s.node)).collect();
    for &i in &order {
        let mut n = nodes[i].take().unwrap_or_default();
        n["children"] = Value::Array(std::mem::take(&mut children[i]));
        match parents[i] {
            Some(p) => children[p].push(n),
            None => top.push(n),
        }
    }
    let frame = json!({"id": id, "type": "FRAME", "name": name,
        "absoluteBoundingBox": {"x": 0.0, "y": 0.0, "width": width, "height": height},
        "fills": background.into_iter().collect::<Vec<_>>(), "children": top});
    Ok(json!({"nodes": {id: {"document": frame}}}))
}

fn norm_name(n: &str) -> String {
    n.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Every element drawn, with where it is drawn and how opaque: not in `<defs>`, a hidden or skipped group, or a status bar.
fn walk(
    n: roxmltree::Node,
    place: Place,
    opacity: f64,
    skip: &[String],
    f: &mut dyn FnMut(&str, roxmltree::Node, Place, f64) -> Option<()>,
) {
    for c in n.children().filter(|c| c.is_element()) {
        let name = c.tag_name().name();
        if matches!(name, "defs" | "clipPath" | "mask" | "symbol" | "title" | "desc" | "style" | "linearGradient" | "radialGradient") {
            continue;
        }
        let id = norm_name(c.attribute("id").unwrap_or_default());
        let o = opacity * c.attribute("opacity").and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0);
        if o <= 0.0 || c.attribute("display") == Some("none") || c.attribute("visibility") == Some("hidden") {
            continue;
        }
        if !id.is_empty() && (id.contains("statusbar") || skip.contains(&id)) {
            continue;
        }
        let p = match c.attribute("transform") {
            Some(t) => match place.then(t) {
                Some(p) => p,
                None => continue,
            },
            None => place,
        };
        if name == "g" || name == "svg" || name == "a" {
            walk(c, p, o, skip, f);
        } else {
            f(name, c, p, o);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Figma writes for a frame with a title, a button and a status bar, "Outline text" off and ids on.
    const SIGN_IN: &str = r##"<svg width="375" height="812" viewBox="0 0 375 812" fill="none" xmlns="http://www.w3.org/2000/svg">
<g id="Sign in" clip-path="url(#clip0_1_2)">
<rect width="375" height="812" fill="white"/>
<g id="Status Bar"><text fill="black" xml:space="preserve" style="white-space: pre" font-family="Inter" font-size="15" font-weight="600" letter-spacing="0em"><tspan x="20" y="30">9:41</tspan></text></g>
<text id="Welcome back" fill="#1A1A1A" xml:space="preserve" style="white-space: pre" font-family="Inter" font-size="20" font-weight="600" letter-spacing="0em"><tspan x="16" y="118.773">Welcome back</tspan></text>
<g id="Button">
<rect x="16" y="400" width="343" height="48" rx="24" fill="#3366FF"/>
<rect x="16.5" y="400.5" width="342" height="47" rx="23.5" stroke="#1A1A1A"/>
<text id="Label" fill="white" xml:space="preserve" style="white-space: pre" font-family="Inter" font-size="16" font-weight="600" letter-spacing="0em"><tspan x="160" y="429.818">Sign in</tspan></text>
</g>
<text id="Note" fill="#666666" xml:space="preserve" style="white-space: pre" font-family="Inter" font-size="14" letter-spacing="0em"><tspan x="120" y="500">By signing in you agree</tspan><tspan x="157.42" y="518">to our terms</tspan></text>
</g>
<defs><clipPath id="clip0_1_2"><rect width="375" height="812" fill="white"/></clipPath></defs>
</svg>"##;

    fn frame() -> crate::design::Frame {
        let v = read(SIGN_IN, "Sign in", "svg:1", &[]).unwrap();
        crate::design::Frame::from_nodes(&v, &crate::design::Link { file: "local".into(), node: "svg:1".into() }, &[]).unwrap()
    }

    #[test]
    fn an_svg_export_reads_as_figma_s_layers() {
        let f = frame();
        assert_eq!((f.width, f.height, f.background), (375.0, 812.0, Some(crate::design::Rgb(255, 255, 255))));
        let names: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(names, ["Welcome back", "Sign in", "By signing in you agree\nto our terms"], "no status bar");
        let title = &f.texts[0];
        assert_eq!((title.rect.x, title.size, title.weight, title.family.as_deref()), (16.0, Some(20.0), Some(600), Some("Inter")));
        assert_eq!(title.color, Some(crate::design::Rgb(26, 26, 26)));
        let button = f.texts[1].control.as_ref().expect("the text is in its button");
        assert_eq!((button.rect.h, button.radius, button.fill), (48.0, Some(24.0), Some(crate::design::Rgb(51, 102, 255))));
        assert_eq!(f.texts[2].align, Some(crate::design::Align::Centre), "two lines sharing their middle");
    }

    #[test]
    fn a_text_s_box_is_near_what_figma_draws() {
        let f = frame();
        // (Figma: "Welcome back", Inter 20 semibold, about 128 × 24 at (16, 100).)
        let t = &f.texts[0].rect;
        assert!((t.w - 128.0).abs() < 15.0 && (t.y - 100.0).abs() < 4.0 && (t.h - 24.0).abs() < 4.0, "{t:?}");
    }

    #[test]
    fn hidden_skipped_and_turned_layers_are_left_out() {
        let svg = r##"<svg width="100" height="200" xmlns="http://www.w3.org/2000/svg">
<g opacity="0"><text font-size="12"><tspan x="1" y="50">Hidden</tspan></text></g>
<g id="Keyboard"><text font-size="12"><tspan x="1" y="80">Q</tspan></text></g>
<g transform="matrix(0 1 -1 0 0 0)"><text font-size="12"><tspan x="1" y="90">Turned</tspan></text></g>
<g transform="translate(10 100)"><text fill="#000" font-size="12"><tspan x="0" y="12">Moved</tspan></text></g>
</svg>"##;
        let v = read(svg, "S", "svg:1", &["Keyboard".into()]).unwrap();
        let f = crate::design::Frame::from_nodes(&v, &crate::design::Link { file: "local".into(), node: "svg:1".into() }, &[]).unwrap();
        let names: Vec<(&str, f32)> = f.texts.iter().map(|t| (t.text.as_str(), t.rect.x)).collect();
        assert_eq!(names, [("Moved", 10.0)]);
    }

    #[test]
    fn text_drawn_as_shapes_is_named_as_the_mistake() {
        let paths: String = (0..30).map(|i| format!("<path d=\"M{i} 0H{} V10Z\" fill=\"#000\"/>", i + 1)).collect();
        let svg = format!("<svg width=\"100\" height=\"100\" xmlns=\"http://www.w3.org/2000/svg\">{paths}</svg>");
        assert!(read(&svg, "S", "svg:1", &[]).unwrap_err().to_string().contains("Outline text"));
        assert_eq!(path_box("M10 20H30V40L5 35Z"), Some((5.0, 20.0, 30.0, 40.0)));
    }
}
