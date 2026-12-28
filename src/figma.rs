//! `graphene figma`: graphene's Figma plugin, and the designs it sends.
//!
//! The plugin runs in the designer's own Figma (free on every plan: no token, no limit on reads) and sends the frames
//! selected, or a whole page's, to graphene on this computer. They are kept in `.graphene/figma/`, where `match_design`
//! without a link finds the frame each screen is.

use crate::config::Config;
use anyhow::{Context, Result};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the plugin sends to (its manifest allows this address alone).
pub const PORT: u16 = 7357;
const MANIFEST: &str = include_str!("../integrations/figma-plugin/manifest.json");
const CODE: &str = include_str!("../integrations/figma-plugin/code.js");
const UI: &str = include_str!("../integrations/figma-plugin/ui.html");
/// The most one send may be: a page of a hundred screens is some tens of MB.
const MOST_BYTES: usize = 256 << 20;

/// Write the plugin where Figma can import it from: `~/.graphene/figma-plugin/manifest.json`.
pub fn install() -> Result<PathBuf> {
    let dir = crate::util::graphene_home().join("figma-plugin");
    std::fs::create_dir_all(&dir).with_context(|| format!("could not make {}", dir.display()))?;
    for (name, text) in [("manifest.json", MANIFEST), ("code.js", CODE), ("ui.html", UI)] {
        std::fs::write(dir.join(name), text).with_context(|| format!("could not write {}", dir.join(name).display()))?;
    }
    Ok(dir.join("manifest.json"))
}

/// Receive designs until stopped (or the first, with `once`).
pub fn serve(cfg: &Config, port: u16, once: bool) -> Result<i32> {
    let manifest = install()?;
    let dir = cfg.resolve(crate::design::SENT);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .with_context(|| format!("port {port} is in use: is `graphene figma` already running in another terminal?"))?;
    println!(
        "graphene's Figma plugin: {}\n\n\
         Once, in the Figma desktop app (free): open any design file, then Plugins → Development → Import plugin from\n\
         manifest… and choose that file.\n\n\
         Then each time the design changes: select the screens (or the section around them; nothing selected: the whole\n\
         page) and run Plugins → Development → graphene. Its frames are kept in {}.\n\n\
         Waiting for designs from Figma (only from this computer). Stop with Ctrl-C.",
        manifest.display(),
        crate::design::SENT
    );
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        match answer(&mut stream, &dir) {
            Ok(Some(saved)) => {
                println!("\n{saved}");
                println!(
                    "Compare a screen with them: in a flow `- match_design`, or `graphene test \"…, check the screen matches the design\"`"
                );
                if once {
                    return Ok(0);
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("(a request graphene could not read: {e:#})"),
        }
    }
    Ok(0)
}

/// One request: the plugin's design is saved, and what was saved said back to it.
fn answer(stream: &mut TcpStream, dir: &Path) -> Result<Option<String>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string());
    let (mut length, mut origin) = (0usize, None::<String>);
    let mut head = line.len();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        head += h.len();
        anyhow::ensure!(head < 64 << 10, "headers too long");
        if let Some((k, v)) = h.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = v.trim().parse().unwrap_or(0),
                "origin" => origin = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    // (Figma's plugins send from an origin of `null`; a web page elsewhere may not send here.)
    let allowed = origin.as_deref().is_none_or(|o| o == "null" || o == "https://www.figma.com" || o == "https://figma.com");
    let reply = |stream: &mut TcpStream, status: &str, body: &str| -> Result<()> {
        write!(
            stream,
            "HTTP/1.1 {status}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: POST, GET, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Private-Network: true\r\n\
             Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        Ok(stream.flush()?)
    };
    // (The whole request is read before any answer: one closed with some of it unread is reset, and the answer lost.)
    if length > MOST_BYTES {
        reply(stream, "413 Payload Too Large", "the design is too big to send at once: select fewer screens")?;
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let _ = std::io::copy(&mut reader.take(length as u64), &mut std::io::sink());
        return Ok(None);
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    if !allowed {
        reply(stream, "403 Forbidden", "graphene takes designs from Figma only")?;
        return Ok(None);
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    match (method.as_str(), path) {
        ("OPTIONS", _) => reply(stream, "204 No Content", "")?,
        ("GET", "/") => reply(stream, "200 OK", "graphene is waiting for designs")?,
        ("POST", "/design") => match save(&body, query, dir) {
            Ok(saved) => {
                reply(stream, "200 OK", &saved)?;
                return Ok(Some(saved));
            }
            Err(e) => reply(stream, "422 Unprocessable Entity", &format!("graphene could not use it: {e:#}"))?,
        },
        _ => reply(stream, "404 Not Found", "graphene takes designs at POST /design")?,
    }
    Ok(None)
}

/// Keep a design the plugin sent as `<dir>/<name>.json`, replacing the one of that name before.
fn save(body: &[u8], query: &str, dir: &Path) -> Result<String> {
    let v: serde_json::Value = serde_json::from_slice(body).context("it is not JSON")?;
    anyhow::ensure!(v["nodes"].is_object(), "it is not a design (no `nodes`)");
    let frames = crate::design::frames(&v, &[])?;
    let given = query.split('&').find_map(|kv| kv.strip_prefix("name=")).map(decode).unwrap_or_default();
    let name = file_name(&given);
    std::fs::create_dir_all(dir).with_context(|| format!("could not make {}", dir.display()))?;
    let path = dir.join(format!("{name}.json"));
    // (Written whole, then put in place: a test reading it meanwhile sees the old one or the new.)
    let part = dir.join(format!(".{name}.json.part"));
    std::fs::write(&part, body)
        .and_then(|_| std::fs::rename(&part, &path))
        .with_context(|| format!("could not write {}", path.display()))?;
    let shown = if given.trim().is_empty() { name.clone() } else { given.trim().to_string() };
    Ok(format!(
        "Saved {} frame{} of \"{shown}\" to {}/{name}.json",
        frames.len(),
        if frames.len() == 1 { "" } else { "s" },
        crate::design::SENT
    ))
}

/// A name safe as a file's: `Checkout / Light` → `checkout-light`.
fn file_name(given: &str) -> String {
    let mut out = String::new();
    for c in given.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(60).collect();
    if out.is_empty() { "design".into() } else { out }
}

/// `%20` and `+` in a query's value.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(x) => {
                    out.push(x);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_as_files() {
        assert_eq!(file_name("Checkout / Light"), "checkout-light");
        assert_eq!(file_name("../../etc/passwd"), "etc-passwd");
        assert_eq!(file_name("  "), "design");
        assert_eq!(decode("Checkout%20%2F%20Light+v2"), "Checkout / Light v2");
        assert_eq!(decode("bad%2"), "bad%2");
        assert_eq!(decode("%E0%A4%85"), "अ");
    }

    #[test]
    fn the_plugin_is_built_in_and_asks_for_this_computer_only() {
        let m: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(m["main"], "code.js");
        assert_eq!(m["networkAccess"]["allowedDomains"][0], "none");
        assert_eq!(m["networkAccess"]["devAllowedDomains"][0], format!("http://localhost:{PORT}"));
        assert!(UI.contains(&format!("http://localhost:{PORT}/design")));
    }
}
