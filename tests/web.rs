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

/// The code may be wrong: what comes from it alone is not confirmed, and a rule from a requirement finds the mistake.
#[test]
fn a_rule_finds_what_the_code_gets_wrong() {
    let Some(dir) = shop("rules") else { return };
    let features = dir.join("features");
    std::fs::create_dir_all(&features).unwrap();
    std::fs::write(features.join("cart.yaml"), "feature: Cart\nflows:\n  - Remove\n").unwrap();
    let (code, text) = graphene(&dir, &["run", "cart"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("1 test passed without a rule") && !text.contains("not confirmed"), "{text}");
    assert_eq!(graphene(&dir, &["run", "cart", "--require-confirmed"]).0, 1);

    let rule = |source: &str| {
        let list = format!(
            "feature: Cart\nrules:\n  - id: R1\n    rule: The total is the price of every item\n    source: {source}\n    tests: [cart]\n"
        );
        std::fs::write(features.join("cart.yaml"), list).unwrap();
    };
    rule("code");
    let (code, text) = graphene(&dir, &["run", "cart"]);
    assert!(code == 0 && text.contains("R1 comes from the app's code and nobody approved it"), "{text}");
    let (code, text) = graphene(&dir, &["rules", "cart", "--approve", "R1"]);
    assert!(code == 2 && text.contains("approved by a person"), "not without a terminal: {text}");
    rule("Requirements, page 2");
    let (code, text) = graphene(&dir, &["run", "cart", "--require-confirmed"]);
    assert!(code == 0 && !text.contains("not confirmed"), "{text}");

    let page = std::fs::read_to_string(dir.join("index.html")).unwrap();
    std::fs::write(dir.join("index.html"), page.replace("products[i][1] * n, 0)", "products[i][1] * n, 1)")).unwrap();
    let (code, text) = graphene(&dir, &["run", "cart", "--require-confirmed"]);
    assert!(code == 1 && text.contains("Step failed: Verify \"Total $101.00\" is visible"), "{text}");
}
