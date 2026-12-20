//! graphene against a web app in a real browser. Without one these tests are skipped, unless GRAPHENE_TEST_BROWSER is
//! set (as in CI), which asks for it.

use std::path::{Path, PathBuf};
use std::process::Command;

fn graphene(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_graphene")).args(args).current_dir(dir).output().expect("graphene runs");
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap_or(-1), text)
}

/// A copy of the example shop in cargo's own folder, or nothing when no browser is installed.
fn shop(name: &str) -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shop-{name}"));
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web");
    for f in ["index.html", "graphene.yaml", "flows/cart.yaml", "flows/checkout.yaml", "flows/search.md"] {
        std::fs::copy(from.join(f), dir.join(f)).unwrap();
    }
    let browser = graphene(&dir, &["devices"]).1.contains(" web ");
    if !browser && std::env::var_os("GRAPHENE_TEST_BROWSER").is_some() {
        panic!("no browser found");
    }
    if !browser {
        eprintln!("skipped: no browser is installed");
    }
    browser.then_some(dir)
}

#[test]
fn the_example_passes_on_a_computer_and_a_phone() {
    let Some(dir) = shop("pass") else { return };
    for device in ["chrome", "chrome-phone"] {
        let (code, text) = graphene(&dir, &["run", "all", "-d", device]);
        assert_eq!(code, 0, "{device}: {text}");
        assert!(text.contains("PASSED") && !text.contains('✗'), "{text}");
    }
}

#[test]
fn a_broken_page_is_reported() {
    let Some(dir) = shop("fail") else { return };
    let page = std::fs::read_to_string(dir.join("index.html")).unwrap();
    // A wrong total, and a button whose code fails.
    let broken = page
        .replace("products[i][1] * n, 0)", "products[i][1], 5)")
        .replace("draw(); $('cart').showModal();", "draw(); $('cart').showModal(); nowhere.near();");
    assert_ne!(page, broken);
    std::fs::write(dir.join("index.html"), broken).unwrap();
    let (code, text) = graphene(&dir, &["run", "cart"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("Step failed: Verify \"Total $101.00\" is visible"), "{text}");
    assert!(text.contains("JavaScript error: ReferenceError: nowhere is not defined"), "{text}");
}
