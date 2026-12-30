//! graphene's look: near-black and greys, as in the logo (`assets/graphene-logo.png`), which is drawn here from its
//! shapes so that it is sharp at any size. Colour is kept for what it says: passed, failed, how severe.

use super::pdf::{self, Font, Pdf, Rgb};

/// The black of the logo: the default `report.pdf.primary_color`.
pub const BLACK: &str = "#0A0A0C";
pub const INK: Rgb = (0.07, 0.07, 0.08);
pub const MUTED: Rgb = (0.43, 0.43, 0.46);
pub const RULE: Rgb = (0.85, 0.85, 0.87);
pub const PANEL: Rgb = (0.965, 0.965, 0.97);
pub const WHITE: Rgb = (1.0, 1.0, 1.0);

/// The mark's own size, in the units of the shapes below.
const MARK: (f32, f32) = (838.0, 960.0);
const LIGHT: [&[(f32, f32)]; 3] = [
    &[(418.0, 0.0), (579.0, 94.0), (168.0, 331.0), (168.0, 410.0), (652.0, 134.0), (811.0, 227.0), (0.0, 694.0), (0.0, 239.0)],
    &[(192.0, 636.0), (352.0, 728.0), (185.0, 825.0), (24.0, 733.0)],
    &[(670.0, 361.0), (838.0, 457.0), (838.0, 719.0), (418.0, 960.0), (258.0, 866.0), (670.0, 629.0)],
];
const SHADE: [&[(f32, f32)]; 2] =
    [&[(192.0, 636.0), (670.0, 361.0), (670.0, 548.0), (352.0, 728.0)], &[(670.0, 361.0), (838.0, 263.0), (838.0, 457.0)]];

/// What of the mark is at a point (0 to 1 across and down): its light part, its shade, or nothing. For the terminal.
pub fn tone(x: f32, y: f32) -> Option<bool> {
    let (x, y) = (x * MARK.0, y * MARK.1);
    let inside = |shape: &&[(f32, f32)]| {
        let sides = (0..shape.len()).map(|i| (shape[i], shape[(i + 1) % shape.len()]));
        sides.filter(|(a, b)| (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0).count() % 2 == 1
    };
    if LIGHT.iter().any(inside) { Some(true) } else { SHADE.iter().any(inside).then_some(false) }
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
    let mut draw = |shapes: &[&[(f32, f32)]], c: Rgb| {
        for shape in shapes {
            let points: Vec<(f32, f32)> = shape.iter().map(|(px, py)| (x + px * s, top + py * s)).collect();
            pdf.polygon(&points, c);
        }
    };
    draw(&SHADE, mix(back, color, 0.26));
    draw(&LIGHT, color);
    MARK.0 * s
}

/// The mark with the name beside it.
pub fn logo(pdf: &mut Pdf, x: f32, top: f32, h: f32, color: Rgb, back: Rgb) {
    let page = pdf.page_count() - 1;
    let mut p = pdf.select_page(page);
    let w = mark(&mut p, x, top, h, color, back);
    p.text(x + w + h * 0.24, top + h * 0.66, h * 0.58, Font::Bold, color, "graphene");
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
}
