//! Text recognition on screenshots (macOS Vision), for UI that the accessibility
//! tree does not expose: secure PIN pads, games, canvases, some cross-platform UIs.
//!
//! The Swift helper is compiled once with the Xcode command line tools and cached.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::PathBuf;

use super::Rect;

const SOURCE: &str = include_str!("ocr.swift");

/// Path of the compiled helper, building it once per process (concurrent callers wait for the same build).
fn helper() -> Result<PathBuf> {
    static HELPER: std::sync::OnceLock<std::result::Result<PathBuf, String>> = std::sync::OnceLock::new();
    HELPER.get_or_init(|| build().map_err(|e| format!("{e:#}"))).clone().map_err(anyhow::Error::msg)
}

/// Build the helper in the background and have it read a blank image, so the first exact read is fast. Vision
/// loads its model the first time an executable recognises text (~25-50 s), and again after the system unloaded
/// it (idle days, a restart, a full disk). Done once per process, and only where a PIN pad may come up: loading
/// it slows down everything else on the computer, and other text is read without it (see [`read_words`]).
pub fn warm_up() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    if !cfg!(target_os = "macos") {
        return;
    }
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            let Ok(bin) = helper() else { return };
            let mut png = std::io::Cursor::new(vec![]);
            if image::RgbImage::from_pixel(32, 32, image::Rgb([255, 255, 255])).write_to(&mut png, image::ImageFormat::Png).is_ok() {
                let _ = run(&bin, png.get_ref(), &["--warm"]);
            }
        });
    });
}

fn build() -> Result<PathBuf> {
    if !cfg!(target_os = "macos") {
        bail!("text recognition needs macOS (Vision)");
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(SOURCE, &mut h);
    let dir = crate::util::home_dir().context("no home folder")?.join("Library/Caches/graphene");
    let bin = dir.join(format!("ocr-{:016x}", std::hash::Hasher::finish(&h)));
    if bin.is_file() {
        return Ok(bin);
    }
    std::fs::create_dir_all(&dir)?;
    // Build under per-process names and rename into place, so concurrent graphene runs cannot clash.
    let pid = std::process::id();
    let src = dir.join(format!("ocr-{pid}.swift"));
    let tmp = dir.join(format!("ocr-{pid}.tmp"));
    std::fs::write(&src, SOURCE)?;
    let out = std::process::Command::new("xcrun").args(["swiftc", "-O", "-o"]).arg(&tmp).arg(&src).output();
    let _ = std::fs::remove_file(&src);
    let out = out.context("text recognition needs the Xcode command line tools (`xcode-select --install`)")?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("building the text recognition helper failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    std::fs::rename(&tmp, &bin)?;
    Ok(bin)
}

/// Run the helper on an image (through a pipe: a screenshot left in a file could outlive the run).
fn run(bin: &std::path::Path, png: &[u8], args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child =
        std::process::Command::new(bin).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(mut to) = child.stdin.take() {
        // (It reads all of it before it writes anything. When it died, its exit code says so.)
        let _ = to.write_all(png);
    }
    child.wait_with_output()
}

/// The words in a PNG screenshot, read at once, with no model to load first. Misses digits on their own (the keys of
/// a PIN pad): those take [`read_text`].
pub fn read_words(png: &[u8]) -> Result<Vec<(String, Rect)>> {
    lines(run(&helper()?, png, &["--fast"]))
}

/// The exit code of a helper that has given up: Vision did not answer.
const GAVE_UP: i32 = 3;

/// Has Vision hung in this run? Then it would again, for minutes each time.
static STUCK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn is_stuck() -> bool {
    STUCK.load(std::sync::atomic::Ordering::Relaxed)
}

/// Every text line in a PNG screenshot with its bounds in pixels.
pub fn read_text(png: &[u8]) -> Result<Vec<(String, Rect)>> {
    if is_stuck() {
        bail!("macOS's text recognition does not answer (restart the computer if this goes on)");
    }
    let bin = helper()?;
    // Vision sometimes fails outright when several processes read text at once (parallel runs), on the Neural
    // Engine ("e5rt … compute operation"): try again on the CPU, which has no such limit.
    let mut tries = 0;
    let out = loop {
        tries += 1;
        match run(&bin, png, if tries > 1 { &["--cpu"] } else { &[] }) {
            Ok(o) if o.status.code() == Some(GAVE_UP) => {
                STUCK.store(true, std::sync::atomic::Ordering::Relaxed);
                bail!("macOS's text recognition did not answer in 100 s");
            }
            Ok(o) if !o.status.success() && tries < 3 => std::thread::sleep(std::time::Duration::from_millis(200 * tries)),
            o => break o,
        }
    };
    lines(out)
}

fn lines(out: std::io::Result<std::process::Output>) -> Result<Vec<(String, Rect)>> {
    let out = out.context("running text recognition")?;
    if !out.status.success() {
        bail!("text recognition failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let text = f.next()?.trim().to_string();
            let n: Vec<i32> = f.filter_map(|x| x.trim().parse::<f64>().ok().map(|v| v.round() as i32)).collect();
            (n.len() == 4 && !text.is_empty()).then(|| (text, Rect { x1: n[0], y1: n[1], x2: n[2], y2: n[3] }))
        })
        .collect())
}

/// Is a picture all of one colour, with nothing on it to read? Looks at points all over it.
pub fn is_blank(png: &[u8]) -> bool {
    let Ok(img) = image::load_from_memory(png).map(|i| i.to_rgb8()) else { return false };
    let (w, h) = img.dimensions();
    let first = img.get_pixel(0, 0);
    // (Every third point, for thin letters.)
    let mut all = (0..h).step_by(3).flat_map(|y| (y % 2..w).step_by(3).map(move |x| (x, y)));
    all.all(|(x, y)| img.get_pixel(x, y).0.iter().zip(first.0).all(|(a, b)| a.abs_diff(b) < 8))
}

/// Where the submit key of a keypad is: the labelled key in the row of "0" (at `zero`), right of it. `row` is
/// the distance between rows. Digits and delete keys do not count.
pub fn submit_key(found: &[(String, Rect)], zero: (i32, i32), row: i32) -> Option<(i32, i32)> {
    let delete = |t: &str| {
        let t = t.trim().to_lowercase();
        t.contains("delete") || t.contains("backspace") || t.contains("clear") || t.contains("erase") || t == "x" || t == "⌫"
    };
    found
        .iter()
        .filter(|(t, _)| !t.trim().is_empty() && !t.trim().chars().all(|c| c.is_ascii_digit()) && !delete(t))
        .map(|(_, r)| r.center())
        .filter(|&(x, y)| (y - zero.1).abs() <= row / 2 && x > zero.0 + row / 3)
        .min_by_key(|&(x, _)| x - zero.0)
}

/// Centres of the digit keys of a phone-style keypad (1 2 3 / 4 5 6 / 7 8 9 / · 0 ·) from the digits that were
/// recognised. Text recognition often misses lone digits, so missing keys are placed from their row and
/// column. Only done when the recognised digits really sit on that grid: a shuffled keypad gets no guesses.
pub fn keypad_digits(found: &[(String, Rect)]) -> HashMap<char, (i32, i32)> {
    let grid = |d: char| -> (usize, usize) {
        match d {
            '0' => (3, 1),
            d => {
                let n = d as usize - '1' as usize;
                (n / 3, n % 3)
            }
        }
    };
    let digits: HashMap<char, (i32, i32)> = found
        .iter()
        .filter_map(|(t, r)| {
            let mut cs = t.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) if c.is_ascii_digit() => Some((c, r.center())),
                _ => None,
            }
        })
        .collect();
    if digits.len() < 6 {
        return digits;
    }
    let mean = |v: Vec<i32>| (!v.is_empty()).then(|| v.iter().sum::<i32>() / v.len() as i32);
    let mut cols: Vec<Option<i32>> =
        (0..3).map(|c| mean(digits.iter().filter(|(d, _)| grid(**d).1 == c).map(|(_, p)| p.0).collect())).collect();
    let mut rows: Vec<Option<i32>> =
        (0..4).map(|r| mean(digits.iter().filter(|(d, _)| grid(**d).0 == r).map(|(_, p)| p.1).collect())).collect();
    // Fill a missing column or row from the spacing of the others.
    let fill = |v: &mut Vec<Option<i32>>| {
        let known: Vec<(usize, i32)> = v.iter().enumerate().filter_map(|(i, x)| x.map(|x| (i, x))).collect();
        if known.len() < 2 {
            return false;
        }
        let ((i0, a), (i1, b)) = (known[0], known[known.len() - 1]);
        let step = (b - a) / (i1 - i0) as i32;
        for (i, x) in v.iter_mut().enumerate() {
            x.get_or_insert(a + step * (i as i32 - i0 as i32));
        }
        step != 0
    };
    if !fill(&mut cols) || !fill(&mut rows) {
        return digits;
    }
    let (cols, rows): (Vec<i32>, Vec<i32>) = (cols.into_iter().flatten().collect(), rows.into_iter().flatten().collect());
    // Every recognised digit must be near its grid position, else this is not a standard keypad.
    let (dx, dy) = ((cols[1] - cols[0]).abs() / 3, (rows[1] - rows[0]).abs() / 3);
    let on_grid = digits.iter().all(|(d, p)| {
        let (r, c) = grid(*d);
        (p.0 - cols[c]).abs() <= dx && (p.1 - rows[r]).abs() <= dy
    });
    if !on_grid {
        return digits;
    }
    let mut all = digits;
    for d in '0'..='9' {
        let (r, c) = grid(d);
        all.entry(d).or_insert((cols[c], rows[r]));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_key_is_the_labelled_key_right_of_zero() {
        let r = |x1, y1| Rect { x1, y1, x2: x1 + 100, y2: y1 + 50 };
        // ⌫ 0 CHECK, with the 7 8 9 row above.
        let mut keys = vec![
            ("8".to_string(), r(150, 600)),
            ("⌫".to_string(), r(20, 670)),
            ("0".to_string(), r(150, 670)),
            ("CHECK".to_string(), r(280, 670)),
            ("Never enter your PIN to receive money".to_string(), r(20, 540)),
        ];
        assert_eq!(submit_key(&keys, (200, 695), 70), Some((330, 695)));
        // No label right of 0 (an icon only): nothing is guessed.
        keys.retain(|(t, _)| t != "CHECK");
        assert_eq!(submit_key(&keys, (200, 695), 70), None);
        keys.push(("Delete".to_string(), r(280, 670)));
        assert_eq!(submit_key(&keys, (200, 695), 70), None);
    }

    fn at(t: &str, x: i32, y: i32) -> (String, Rect) {
        (t.into(), Rect { x1: x - 20, y1: y - 25, x2: x + 20, y2: y + 25 })
    }

    #[test]
    fn fills_missing_keys_on_a_standard_keypad() {
        // "3" and "0" not recognised, as happens with lone digits.
        let found: Vec<_> = [("1", 0, 0), ("2", 1, 0), ("4", 0, 1), ("5", 1, 1), ("6", 2, 1), ("7", 0, 2), ("8", 1, 2), ("9", 2, 2)]
            .iter()
            .map(|(t, c, r)| at(t, 235 + c * 390, 1994 + r * 200))
            .chain([at("Amount 500", 300, 400)])
            .collect();
        let keys = keypad_digits(&found);
        assert_eq!(keys.len(), 10);
        assert_eq!(keys[&'3'], (1015, 1994));
        assert_eq!(keys[&'0'], (625, 2594));
    }

    #[test]
    fn does_not_guess_on_a_shuffled_keypad() {
        let found: Vec<_> = [("7", 0, 0), ("2", 1, 0), ("9", 2, 0), ("1", 0, 1), ("5", 1, 1), ("3", 2, 1), ("8", 0, 2)]
            .iter()
            .map(|(t, c, r)| at(t, 235 + c * 390, 1994 + r * 200))
            .collect();
        let keys = keypad_digits(&found);
        assert_eq!(keys.len(), 7, "only the recognised keys");
        assert_eq!(keys[&'7'], (235, 1994));
    }

    #[test]
    fn an_empty_picture_has_nothing_to_read() {
        let png = |img: &image::RgbImage| {
            let mut out = std::io::Cursor::new(vec![]);
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let mut img = image::RgbImage::from_pixel(300, 200, image::Rgb([250, 250, 250]));
        assert!(is_blank(&png(&img)));
        // The bar of a letter, two pixels wide.
        for y in 90..104 {
            img.put_pixel(150, y, image::Rgb([20, 20, 20]));
            img.put_pixel(151, y, image::Rgb([20, 20, 20]));
        }
        assert!(!is_blank(&png(&img)));
        assert!(!is_blank(b"no picture"));
    }

    /// Vision can hang, and what hangs would stay after graphene has ended.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_helper_ends_with_the_one_that_started_it() {
        let Ok(bin) = helper() else { return };
        // A shell starts it, waiting for its picture, and is then killed.
        let script = format!("exec 3<&0; '{}' --fast <&3 & echo $!; wait", bin.display());
        let mut sh = std::process::Command::new("sh")
            .args(["-c", &script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(sh.stdout.take().unwrap()), &mut line).unwrap();
        let pid = line.trim().to_string();
        let runs = || std::process::Command::new("kill").args(["-0", &pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
        std::thread::sleep(std::time::Duration::from_millis(700));
        assert!(runs(), "waits for its picture");
        // (Its input stays open: that is not what ends it.)
        let open = sh.stdin.take();
        sh.kill().unwrap();
        let _ = sh.wait();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while runs() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!runs(), "ends when nobody is left to read for");
        drop(open);
    }
}
