//! graphene's look: near-black and greys, as in the logo (`assets/logo`), which is drawn here from its shapes so that it
//! is sharp at any size. Colour is kept for what it says: passed (also the logo's check), failed, how severe.

use super::pdf::{self, Pdf, Rgb};

/// The black of the logo: the default `report.pdf.primary_color`.
pub const BLACK: &str = "#0A0A0C";
pub const INK: Rgb = (0.07, 0.07, 0.08);
pub const MUTED: Rgb = (0.43, 0.43, 0.46);
pub const RULE: Rgb = (0.85, 0.85, 0.87);
pub const PANEL: Rgb = (0.965, 0.965, 0.97);
pub const WHITE: Rgb = (1.0, 1.0, 1.0);

/// The green of a passed test, as the logo has it on light and on dark.
const GREEN: Rgb = (0.169, 0.561, 0.333);
const MINT: Rgb = (0.373, 0.839, 0.545);

/// The logo in one colour. Its name is drawn from the file's outlines, as no reader of a PDF has the font.
const LOGO: &str = include_str!("../../assets/logo/graphene-logo-black.svg");
/// Where the name begins in the file, from the left of the mark, and its line, from the top.
const NAME_AT: (f32, f32) = (215.32, 140.0);

/// The mark's own size, in the units of the shapes below: a hexagon that opens to a G and ends in a check.
const MARK: (f32, f32) = (173.2, 200.0);
/// (It goes on a little under the check, so that no gap shows between them.)
const RING: [(f32, f32); 14] = [
    (112.6, 15.01),
    (86.6, 0.0),
    (0.0, 50.0),
    (0.0, 150.0),
    (86.6, 200.0),
    (173.2, 150.0),
    (173.2, 77.0),
    (147.22, 92.0),
    (147.22, 135.0),
    (86.6, 170.0),
    (25.98, 135.0),
    (25.98, 65.0),
    (86.6, 30.0),
    (112.6, 45.01),
];
const CHECK: [(f32, f32); 6] = [(173.2, 50.0), (86.6, 100.0), (52.6, 80.37), (52.6, 110.37), (86.6, 130.0), (173.2, 80.0)];

/// A part of the mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Ring,
    Check,
}

/// What of the mark is at a point (0 to 1 across and down). For the terminal.
pub fn part_at(x: f32, y: f32) -> Option<Part> {
    let (x, y) = (x * MARK.0, y * MARK.1);
    let inside = |shape: &[(f32, f32)]| {
        let sides = (0..shape.len()).map(|i| (shape[i], shape[(i + 1) % shape.len()]));
        sides.filter(|(a, b)| (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0).count() % 2 == 1
    };
    if inside(&CHECK) { Some(Part::Check) } else { inside(&RING).then_some(Part::Ring) }
}

/// The check on `back`: green on white, black and greys. On a team's own colour the mark is all of one colour (`color`).
fn check_on(back: Rgb, color: Rgb) -> Rgb {
    let (low, high) = (back.0.min(back.1).min(back.2), back.0.max(back.1).max(back.2));
    match () {
        _ if high - low > 0.12 || (0.3..0.8).contains(&high) => color,
        _ if high < 0.5 => MINT,
        _ => GREEN,
    }
}

/// `a` with a share of `b` in it.
pub fn mix(a: Rgb, b: Rgb, share: f32) -> Rgb {
    let m = |x: f32, y: f32| x + (y - x) * share;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// Black or white, whichever is read on `back`.
pub fn on(back: Rgb) -> Rgb {
    if 0.299 * back.0 + 0.587 * back.1 + 0.114 * back.2 > 0.6 { INK } else { WHITE }
}

/// The mark, `h` high, in `color` on a page or band of `back`. Returns its width.
pub fn mark(pdf: &mut pdf::PageRef, x: f32, top: f32, h: f32, color: Rgb, back: Rgb) -> f32 {
    let s = h / MARK.1;
    for (shape, c) in [(&RING[..], color), (&CHECK[..], check_on(back, color))] {
        let points: Vec<(f32, f32)> = shape.iter().map(|(px, py)| (x + px * s, top + py * s)).collect();
        pdf.polygon(&points, c);
    }
    MARK.0 * s
}

/// The mark with the name beside it.
pub fn logo(pdf: &mut Pdf, x: f32, top: f32, h: f32, color: Rgb, back: Rgb) {
    let page = pdf.page_count() - 1;
    let mut p = pdf.select_page(page);
    mark(&mut p, x, top, h, color, back);
    let s = h / MARK.1;
    p.outline(name(), (x + NAME_AT.0 * s, top + NAME_AT.1 * s), s, color);
}

/// The outlines of the name, as SVG writes them.
fn name() -> &'static str {
    LOGO.split_once(" d=\"").and_then(|(_, d)| d.split_once('"')).map_or("", |(d, _)| d)
}

/// A sheet of graphene: the honeycomb of carbon atoms, fading out from the top right corner of a band `w` × `h`.
pub fn lattice(pdf: &mut Pdf, w: f32, h: f32, back: Rgb) {
    const R: f32 = 27.0;
    let (dx, dy) = (R * 3f32.sqrt(), R * 1.5);
    let ink = on(back);
    for row in 0..=(h / dy) as i32 + 1 {
        for col in 0..=(w / dx) as i32 + 1 {
            let cx = w - col as f32 * dx + if row % 2 == 0 { 0.0 } else { dx / 2.0 };
            let cy = row as f32 * dy;
            // Each cell draws three of its sides, and its neighbours the others.
            let at = |i: i32| {
                let a = (60.0 * i as f32 - 90.0).to_radians();
                (cx + R * a.cos(), cy + R * a.sin())
            };
            for i in 0..3 {
                let (a, b) = (at(i), at(i + 1));
                if [a, b].iter().any(|p| p.0 < 0.0 || p.0 > w || p.1 < 0.0 || p.1 > h) {
                    continue;
                }
                let far = ((w - a.0) / (w * 0.75)).hypot(a.1 / (h * 1.1));
                let strength = 0.30 * (1.0 - far);
                if strength > 0.015 {
                    pdf.line(a.0, a.1, b.0, b.1, mix(back, ink, strength), 0.8);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_readable_on_any_colour() {
        assert_eq!(on((0.04, 0.04, 0.05)), WHITE);
        assert_eq!(on((1.0, 0.85, 0.2)), INK);
        assert_eq!(mix((0.0, 0.0, 0.0), WHITE, 0.25), (0.25, 0.25, 0.25));
    }

    /// The shapes here are those of the files in `assets/logo`.
    #[test]
    fn the_mark_is_the_one_of_the_logo_files() {
        let file = include_str!("../../assets/logo/graphene-mark-light.svg");
        let shapes: Vec<Vec<(f32, f32)>> = file
            .split("points=\"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap().split(' ').map(|p| p.split_once(',').unwrap()))
            .map(|points| points.map(|(x, y)| (x.parse::<f32>().unwrap() + 86.6, y.parse::<f32>().unwrap() + 100.0)).collect())
            .collect();
        let near = |a: &[(f32, f32)], b: &[(f32, f32)]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.0 - b.0).abs() < 0.05 && (a.1 - b.1).abs() < 0.05)
        };
        assert!(shapes.len() == 2 && near(&shapes[0], &RING) && near(&shapes[1], &CHECK), "{shapes:?}");
        assert!(name().starts_with('M') && name().ends_with('Z'));
        assert!(LOGO.contains("translate(128.72 40)"), "NAME_AT is where the file has the name");
    }

    #[test]
    fn the_check_is_green_unless_the_colour_is_the_teams_own() {
        assert_eq!(check_on(WHITE, INK), GREEN);
        assert_eq!(check_on((0.04, 0.04, 0.05), WHITE), MINT);
        assert_eq!(check_on((0.1, 0.3, 0.8), WHITE), WHITE);
        assert_eq!(check_on((0.5, 0.5, 0.5), WHITE), WHITE, "a middle grey hides both greens");
        assert_eq!((part_at(0.05, 0.5), part_at(0.5, 0.57), part_at(0.5, 0.3)), (Some(Part::Ring), Some(Part::Check), None));
    }
}
