//! Screenshot evidence. PNGs from the device are annotated (box around the
//! element acted on), downscaled and stored as JPEG on a background thread so
//! the test loop never waits for image encoding.

use anyhow::Result;
use image::{ImageBuffer, Rgb, RgbImage};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use crate::device::Rect;

const MAX_EDGE: u32 = 1600;
const QUALITY: u8 = 80;

#[derive(Default)]
pub struct Evidence {
    pending: Vec<JoinHandle<()>>,
}

impl Evidence {
    /// Queue a screenshot to be written to `path` (JPEG). `mark` is in
    /// screenshot pixel coordinates.
    pub fn save(&mut self, png: Vec<u8>, path: PathBuf, mark: Option<Rect>) {
        self.pending.retain(|h| !h.is_finished());
        self.pending.push(std::thread::spawn(move || {
            if let Err(e) = write_jpeg(&png, &path, mark) {
                eprintln!("graphene: failed to save {}: {e}", path.display());
            }
        }));
    }

    pub fn flush(&mut self) {
        for h in self.pending.drain(..) {
            let _ = h.join();
        }
    }
}

fn write_jpeg(png: &[u8], path: &Path, mark: Option<Rect>) -> Result<()> {
    let mut img = image::load_from_memory(png)?.to_rgb8();
    if let Some(r) = mark {
        draw_box(&mut img, r, Rgb([239, 68, 68]), 6);
    }
    let (w, h) = img.dimensions();
    let long = w.max(h);
    let img = if long > MAX_EDGE {
        let f = MAX_EDGE as f32 / long as f32;
        image::imageops::resize(&img, (w as f32 * f) as u32, (h as f32 * f) as u32, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY).encode_image(&img)?;
    Ok(())
}

/// A part of a screenshot (in its pixels), as PNG.
pub fn crop(png: &[u8], r: Rect) -> Result<Vec<u8>> {
    let img = image::load_from_memory(png)?;
    let (w, h) = (img.width() as i32, img.height() as i32);
    let (x1, y1, x2, y2) = (r.x1.clamp(0, w), r.y1.clamp(0, h), r.x2.clamp(0, w), r.y2.clamp(0, h));
    if x2 <= x1 || y2 <= y1 {
        anyhow::bail!("the part to cut out is not on the screen");
    }
    let mut out = std::io::Cursor::new(vec![]);
    img.crop_imm(x1 as u32, y1 as u32, (x2 - x1) as u32, (y2 - y1) as u32).write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// How much of two pictures of the same size looks the same, in percent, and the second one with what differs in red.
/// (Differences the eye does not see, such as those of smoothed edges, do not count.)
pub fn alike(was: &[u8], now: &[u8]) -> Result<(f64, Vec<u8>)> {
    const SEEN: i32 = 25;
    let was = image::load_from_memory(was)?.to_rgb8();
    let mut now = image::load_from_memory(now)?.to_rgb8();
    if was.dimensions() != now.dimensions() {
        let ((a, b), (c, d)) = (was.dimensions(), now.dimensions());
        anyhow::bail!("the pictures have different sizes: {a}x{b} before, {c}x{d} now (another device, or another part of the screen)");
    }
    let mut off = 0u64;
    for (a, b) in was.pixels().zip(now.pixels_mut()) {
        if a.0.iter().zip(b.0).any(|(x, y)| (i32::from(*x) - i32::from(y)).abs() > SEEN) {
            off += 1;
            *b = Rgb([239, 68, 68]);
        } else {
            // (Faded, for the differences to stand out.)
            b.0 = b.0.map(|c| 160 + c / 3);
        }
    }
    let all = u64::from(was.width()) * u64::from(was.height());
    let mut png = std::io::Cursor::new(vec![]);
    now.write_to(&mut png, image::ImageFormat::Png)?;
    Ok((100.0 - off as f64 * 100.0 / all.max(1) as f64, png.into_inner()))
}

pub fn draw_box(img: &mut RgbImage, r: Rect, color: Rgb<u8>, thickness: i32) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let mut put = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && x < w && y < h {
            img.put_pixel(x as u32, y as u32, color);
        }
    };
    for t in 0..thickness {
        for x in r.x1..=r.x2 {
            put(x, r.y1 + t);
            put(x, r.y2 - t);
        }
        for y in r.y1..=r.y2 {
            put(r.x1 + t, y);
            put(r.x2 - t, y);
        }
    }
}

/// Load an image file (PNG/JPEG) and return (jpeg bytes, width, height),
/// downscaled to `max_edge`. Used by the PDF writer and MCP.
pub fn to_jpeg(path: &Path, max_edge: u32, quality: u8) -> Result<(Vec<u8>, u32, u32)> {
    encode_jpeg(image::open(path)?, max_edge, quality)
}

fn encode_jpeg(img: image::DynamicImage, max_edge: u32, quality: u8) -> Result<(Vec<u8>, u32, u32)> {
    let rgba = img.to_rgba8();
    // Flatten transparency onto white.
    let (w, h) = rgba.dimensions();
    let mut rgb: RgbImage = ImageBuffer::new(w, h);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let blend = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, Rgb([blend(p[0]), blend(p[1]), blend(p[2])]));
    }
    let long = w.max(h);
    let rgb = if long > max_edge {
        let f = max_edge as f32 / long as f32;
        image::imageops::resize(&rgb, ((w as f32 * f) as u32).max(1), ((h as f32 * f) as u32).max(1), image::imageops::FilterType::Triangle)
    } else {
        rgb
    };
    let (w, h) = rgb.dimensions();
    let mut buf = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality).encode_image(&rgb)?;
    Ok((buf, w, h))
}

/// Long edge of screenshots sent to a model. Small enough to keep image tokens (and model time) low, big enough
/// to read normal UI text.
pub const LLM_EDGE: u32 = 1024;

/// A screenshot (PNG bytes) as a downscaled JPEG for an LLM / MCP client: ~40 KB instead of ~350 KB of PNG.
pub fn jpeg_for_llm(png: &[u8]) -> Result<Vec<u8>> {
    Ok(encode_jpeg(image::load_from_memory(png)?, LLM_EDGE, 80)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_pictures() {
        let png = |dot: u32, w: u32| {
            let mut img = RgbImage::from_pixel(w, 10, Rgb([200, 200, 200]));
            for x in 0..dot {
                img.put_pixel(x, 3, Rgb([0, 0, 0]));
            }
            // Too little to see.
            img.put_pixel(9, 9, Rgb([205, 200, 200]));
            let mut out = std::io::Cursor::new(vec![]);
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        assert_eq!(alike(&png(0, 10), &png(0, 10)).unwrap().0, 100.0);
        assert_eq!(alike(&png(0, 10), &png(4, 10)).unwrap().0, 96.0);
        assert!(alike(&png(0, 10), &png(0, 20)).is_err());
        let part = crop(&png(4, 20), Rect { x1: -5, y1: 2, x2: 5, y2: 6 }).unwrap();
        assert_eq!(image::load_from_memory(&part).unwrap().to_rgb8().dimensions(), (5, 4));
        assert!(crop(&part, Rect { x1: 50, y1: 0, x2: 60, y2: 5 }).is_err());
    }
}
