//! graphene's Figma plugin, run in Node against a stand-in for Figma, sends what `graphene figma` keeps. Skipped
//! without Node.

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[test]
fn what_the_plugin_sends_is_kept_as_a_design() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Ok(out) = Command::new("node")
        .arg(root.join("tests/design/figma-plugin-mock.js"))
        .arg(root.join("integrations/figma-plugin/code.js"))
        .output()
    else {
        eprintln!("(no Node: the plugin is not run)");
        return;
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sent: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let body = sent["json"].as_str().unwrap();

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("figma-plugin");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let figma = Command::new(env!("CARGO_BIN_EXE_graphene"))
        .args(["figma", "--port", &port.to_string(), "--once"])
        .current_dir(&dir)
        .env("GRAPHENE_HOME", dir.join("home"))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut figma = Stopped(Some(figma));
    let started = std::time::Instant::now();
    let mut s = loop {
        if let Ok(s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            break s;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "graphene figma did not listen");
        std::thread::sleep(Duration::from_millis(100));
    };
    write!(
        s,
        "POST /design?name={} HTTP/1.1\r\nOrigin: null\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        sent["name"].as_str().unwrap(),
        body.len()
    )
    .unwrap();
    let mut said = String::new();
    s.read_to_string(&mut said).unwrap();
    assert!(said.contains("Saved 2 frames of \"Screens\" to .graphene/figma/screens.json"), "{said}");
    assert!(figma.0.take().unwrap().wait_with_output().unwrap().status.success());
    // (The plugin it set up is the one in the repository.)
    let installed = std::fs::read_to_string(dir.join("home/figma-plugin/code.js")).unwrap();
    assert_eq!(installed, std::fs::read_to_string(root.join("integrations/figma-plugin/code.js")).unwrap());
}

/// `graphene figma`, stopped if the test fails before it ends by itself.
struct Stopped(Option<std::process::Child>);

impl Drop for Stopped {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
