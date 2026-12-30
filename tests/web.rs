//! graphene against a web app in a real browser. Without one these tests are skipped, unless GRAPHENE_TEST_BROWSER is
//! set (as in CI), which asks for it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn graphene(dir: &Path, args: &[&str]) -> (i32, String) {
    graphene_with(dir, args, &[])
}

fn graphene_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    cmd.args(args).current_dir(dir).envs(env.iter().copied());
    // (Until its output ends, which a program that graphene leaves behind must not prevent.)
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(cmd.output()));
    let out = result.recv_timeout(Duration::from_secs(240)).unwrap_or_else(|_| panic!("graphene {args:?} did not end"));
    let out = out.expect("graphene runs");
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap_or(-1), text)
}

/// The same, with what a person would type.
fn graphene_typing(dir: &Path, args: &[&str], typed: &[&str]) -> (i32, String) {
    use std::io::Write;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    cmd.args(args).current_dir(dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    let mut child = cmd.stderr(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all((typed.join("\n") + "\n").as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr))
}

/// A copy of the example shop in cargo's own folder, or nothing when no browser is installed.
fn shop(name: &str) -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shop-{name}"));
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web");
    for f in ["index.html", "graphene.yaml", "flows/cart.yaml", "flows/checkout.yaml", "flows/search.md"] {
        std::fs::copy(from.join(f), dir.join(f)).unwrap();
    }
    if name.starts_with("design") {
        // The design is as wide as its texts are with a Mac's font. Other systems have wider or narrower ones.
        let page = std::fs::read_to_string(dir.join("index.html")).unwrap();
        let widths = "  #open-cart { width: 89px; padding-inline: 0 } .product button { width: 113px; padding-inline: 0 }\n</style>";
        std::fs::write(dir.join("index.html"), page.replacen("</style>", widths, 1)).unwrap();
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

/// A feature is tested from its start to its end: in the order of its list, with answers of the server that need another
/// person given by the test, and a test whose start failed is not run.
#[test]
fn a_whole_feature_is_tested_in_order_and_every_flow_is_reported() {
    let Some(dir) = shop("feature") else { return };
    let write = |file: &str, text: &str| {
        let p = dir.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write(
        "index.html",
        "<!doctype html><title>Friends</title><h1>Friends</h1><p id=who>Loading</p><button onclick=\"who.textContent='You are friends'\">Accept</button>\
         <script>fetch('https://shop.example/invites').then(r => r.json()).then(d => who.textContent = d.from ? 'Invite from ' + d.from : 'No invites')\
         .catch(() => who.textContent = 'No answer')</script>",
    );
    let test = |file: &str, head: &str, body: &str, end: &str| {
        let steps = format!("  - network: {{ answer: /invites, {body} }}\n  - launch\n{end}");
        write(&format!("flows/{file}.yaml"), &format!("name: {head}\nfeature: Friends\nsteps:\n{steps}"));
    };
    write("flows/asha.json", "{\"from\": \"Asha\"}");
    test("a-accept", "Accept an invite\nneeds: invited", "file: asha.json", "  - tap: Accept\n  - assert_visible: You are friends\n");
    test("invited", "An invite comes", "body: { from: Asha }", "  - assert_visible: Invite from Asha\n");
    test("nobody", "No invites", "body: {}", "  - assert_visible: No invites\n");
    write(
        "features/friends.yaml",
        "feature: Friends\nflows:\n  - No invites\n  - An invite comes\n  - Accept an invite\n  - { name: Call a friend, skip: a browser can't call }\n",
    );
    let at = |text: &str, what: &str| text.find(what).unwrap_or_else(|| panic!("no {what:?} in {text}"));

    let (code, text) = graphene(&dir, &["run", "friends"]);
    assert_eq!(code, 0, "{text}");
    assert!(at(&text, "▶ No invites") < at(&text, "▶ An invite comes") && at(&text, "▶ An invite comes") < at(&text, "▶ Accept"), "{text}");
    assert!(
        text.contains("Friends: 4 flows, 3 passed, 1 left out") && text.contains("Call a friend: left out, a browser can't call"),
        "{text}"
    );

    // The start fails: what needs it is not run, and is no pass.
    test("invited", "An invite comes", "body: {}", "  - assert_visible: { text: Invite from Asha, timeout: 1s }\n");
    let (code, text) = graphene(&dir, &["run", "friends"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("not run: it needs \"An invite comes\", which did not pass"), "{text}");
    assert!(text.contains("Not run, as what they need did not pass: Accept an invite"), "{text}");
    assert!(text.contains("1 passed, 1 failed, 1 not run yet, 1 left out"), "{text}");
    assert!(text.contains("Accept an invite: not run, what it needs did not pass"), "{text}");
    #[cfg(unix)]
    assert!(newest_file(&dir, "junit.xml").contains("<skipped message=\"not run"), "{text}");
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

/// A plain-English test does every step it says, a typo in it is not called a bug of the app, and only a test that
/// passed is kept as a flow.
#[test]
fn a_plain_english_test_does_what_it_says_and_is_kept_once_it_passes() {
    let _ = std::fs::remove_dir_all(Path::new(env!("CARGO_TARGET_TMPDIR")).join("shop-english"));
    let Some(dir) = shop("english") else { return };
    let flows = || std::fs::read_dir(dir.join("flows")).unwrap().count();
    let before = flows();

    let (code, text) = graphene(&dir, &["test", "open the app, tap 'Add to bag'"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("Did you mean \"Add to cart\"?") && text.contains(" high, unclear: "), "{text}");
    let (code, text) = graphene(&dir, &["test", "open the app, tap 'Cart (0)' and verify 'Order history' is shown"]);
    assert_eq!(code, 1, "{text}");
    assert_eq!(flows(), before, "a failed test is not kept");

    // "search" once did not start a step: "mug" was tapped out of "open the app, search for 'mug'", nothing was searched.
    let (code, text) = graphene(&dir, &["test", "open the app, search for 'mug' and verify 'Desk lamp' is not shown"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Type \"mug\"") && text.contains("add --save"), "{text}");
    assert_eq!(flows(), before, "a quick check is not one more test");
    let args = ["test", "--save", "open the app, tap 'Cart (0)' and verify 'Order history' is shown"];
    let (code, text) = graphene(&dir, &args);
    assert!(code == 1 && text.contains("Not saved to flows: a step failed"), "{text}");
    let (code, text) = graphene(&dir, &["test", "--save", "open the app, search for 'mug' and verify 'Desk lamp' is not shown"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Saved this session as a replayable flow"), "{text}");
    assert_eq!(flows(), before + 1);

    // Values given with -e are typed, a secret one is masked, and the flow that is kept has the names, not the values.
    let secret = "zebra-4711";
    let words = "open the app, enter \"${WORD}\" into Search, verify \"Desk lamp\" is shown, enter \"${SHOP_PASSWORD}\" into Search";
    let args = ["test", words, "-e", "WORD=lamp", "-e", &format!("SHOP_PASSWORD={secret}"), "--name", "values", "--save"];
    let (code, text) = graphene(&dir, &args);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains(secret), "{text}");
    let kept: String = std::fs::read_dir(dir.join("flows")).unwrap().map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap()).collect();
    assert!(kept.contains("${WORD}") && kept.contains("${SHOP_PASSWORD}") && !kept.contains(secret), "{kept}");
    let (code, text) = graphene(&dir, &["test", "open the app, enter \"${NOT_GIVEN}\" into Search", "--json"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("NOT_GIVEN is not set") && text.contains("\"status\":\"error\""), "{text}");
}

#[test]
fn a_person_writes_a_test_step_by_step_without_ai() {
    let _ = std::fs::remove_dir_all(Path::new(env!("CARGO_TARGET_TMPDIR")).join("shop-new"));
    let Some(dir) = shop("new") else { return };
    let kept = |f: &str| std::fs::read_to_string(dir.join("flows").join(f)).unwrap_or_default();

    // A step that fails, one that is not understood and one taken back are not in the test, which passes when it is run:
    // after `undo` the cart has one lamp again, not two. A test with no check asks for one.
    let typed = [
        "5",
        "lamp",
        "tap 'Buy now'",
        "make it look nice",
        "99",
        "tap 'Add to cart'",
        "tap 'Add to cart'",
        "undo",
        "y",
        "done",
        "2",
        "Add a lamp",
        "Cart",
        "y",
    ];
    let (code, text) = graphene_typing(&dir, &["new", "--headless"], &typed);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Not added to the test") && text.contains("Not understood") && text.contains("no number 99"), "{text}");
    assert!(text.contains("checks nothing yet") && text.contains("PASSED"), "{text}");
    let flow = kept("add-a-lamp.yaml");
    assert_eq!(flow.matches("Add to cart").count(), 1, "{flow}");
    assert!(flow.contains("feature: \"Cart\"") && flow.contains("assert_visible: \"Cart (1)\"") && !flow.contains("Buy now"), "{flow}");
    // Only the run of the test is a run.
    assert_eq!(std::fs::read_dir(dir.join(".graphene/runs")).unwrap().count(), 1);

    // A password is typed, and only its name is in the test and on the screen. A name that is taken gets a number.
    let page = "<title>Sign in</title><label>Password <input type=password id=p></label><button onclick=\"document.body.append(\
                p.value=='zebra-4711'?'Welcome back':'Wrong')\">Sign in</button>";
    std::fs::write(dir.join("signin.html"), page).unwrap();
    let args = ["new", "Add a lamp", "-f", "Login", "--headless", "--app", "signin.html"];
    let typed = ["type 1", "2", "SHOP_LOGIN", "zebra-4711", "tap 'Sign in'", "verify 'Welcome back' is shown", "done", "y"];
    let (code, text) = graphene_typing(&dir, &args, &typed);
    let flow = kept("add-a-lamp-2.yaml");
    assert!(flow.contains("${SHOP_LOGIN}") && flow.contains("Welcome back"), "{flow}\n{text}");
    assert!(!flow.contains("zebra") && !text.contains("zebra"), "{flow}\n{text}");
    assert!(code == 0 && text.contains("PASSED"), "{text}");

    // The keyboard is gone before the test is done: the steps are kept, but not among the tests.
    let (code, text) = graphene_typing(&dir, &["new", "--headless"], &["check 1"]);
    assert!(code == 2 && text.contains("steps so far are kept"), "{text}");
    assert_eq!(std::fs::read_dir(dir.join(".graphene/unfinished")).unwrap().count(), 1);

    // Left without saving.
    let (code, text) = graphene_typing(&dir, &["new", "--headless"], &["2", "quit", "y"]);
    assert!(code == 0 && text.contains("Nothing was saved"), "{text}");
    assert_eq!(std::fs::read_dir(dir.join(".graphene/runs")).unwrap().count(), 2);
}

/// Start graphene, wait for its third step, and do `then` with it: what it ends with, and the run it saved.
#[cfg(unix)]
fn cut_off(dir: &Path, args: &[&str], then: impl Fn(u32)) -> (Option<i32>, String, serde_json::Value) {
    use std::io::{BufRead, Read};
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    let mut child = cmd.args(args).current_dir(dir).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut said = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut text = String::new();
    while !text.contains(" 3. ") {
        assert!(said.read_line(&mut text).unwrap() > 0, "{text}");
    }
    then(child.id());
    said.read_to_string(&mut text).unwrap();
    let code = child.wait().unwrap().code();
    (code, text, newest_run(dir))
}

fn newest_run(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&newest_file(dir, "run.json")).unwrap()
}

/// The file `name` of the last run that has one. (By its time: two runs that began in the same second sort by their names.)
fn newest_file(dir: &Path, name: &str) -> String {
    let runs = std::fs::read_dir(dir.join(".graphene/runs")).unwrap().flatten().map(|e| e.path().join(name));
    std::fs::read_to_string(runs.filter(|p| p.is_file()).max_by_key(|p| p.metadata().unwrap().modified().unwrap()).expect("a run is saved"))
        .unwrap()
}

/// A run that is stopped is saved as one that was stopped, never as one that passed.
#[cfg(unix)]
#[test]
fn a_run_cut_off_has_not_passed() {
    let Some(dir) = shop("cut-off") else { return };
    let _ = std::fs::remove_dir_all(dir.join(".graphene"));
    // (The signal that a terminal's Ctrl-C and `kill` have in common here: it is not ignored in a background job.)
    let stop = |pid: u32| assert!(Command::new("kill").args(["-TERM", &pid.to_string()]).status().unwrap().success());

    let (code, text, run) = cut_off(&dir, &["run", "all", "-d", "chrome"], stop);
    assert_eq!(code, Some(130), "{text}");
    assert!(text.contains("STOPPED") && !text.contains("PASSED"), "{text}");
    let meta = run.get("meta").unwrap_or(&run);
    assert_eq!(meta["status"], "error", "{meta}");
    assert_eq!(meta["unfinished"].as_array().unwrap().len(), 1, "{meta}");
    let junit = newest_file(&dir, "junit.xml");
    assert!(junit.contains("<error message=\"not finished"), "{junit}");
    // (A busy computer makes a launch slow, and that is said.)
    let slow = |f: &serde_json::Value| f["category"] == "performance";
    assert!(run["findings"].as_array().unwrap().iter().all(slow), "stopping is no issue of the app: {text}");

    // On two devices: both are stopped, and the run of both says so.
    let (code, text, run) = cut_off(&dir, &["run", "all", "-d", "chrome,chrome-phone"], stop);
    assert_eq!(code, Some(130), "{text}");
    let meta = run.get("meta").unwrap_or(&run);
    assert_eq!((meta["status"].as_str(), meta["mode"].as_str()), (Some("error"), Some("devices")), "{meta}");
    assert!(!meta["unfinished"].as_array().unwrap().is_empty(), "{meta}");

    // Nobody reads the output any more: the run goes on to its end.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    cmd.args(["run", "all", "-d", "chrome"]).current_dir(&dir).stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    drop(child.stderr.take());
    assert_eq!(child.wait().unwrap().code(), Some(0));
    let run = newest_run(&dir);
    let steps = run["steps"].as_array().unwrap();
    assert!(steps.len() > 20 && steps.iter().all(|s| s["status"] == "passed"), "{steps:?}");
}

/// Figma on this computer: it answers every frame with the design in tests/design, for the token "test-token", and
/// counts the frames it was asked for. Frame 10:2 is the same design in dark. To the token "spent" it says to wait, as
/// to a View seat's.
fn fake_figma() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", server.local_addr().unwrap());
    let design = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design/shop-home.json")).unwrap();
    let mut dark: serde_json::Value = serde_json::from_slice(&design).unwrap();
    let mut frame = dark["nodes"]["10:1"].take();
    frame["document"]["id"] = "10:2".into();
    frame["document"]["fills"][0]["color"] = serde_json::json!({"r": 0.07, "g": 0.07, "b": 0.07, "a": 1});
    dark["nodes"] = serde_json::json!({ "10:2": frame });
    let dark = serde_json::to_vec(&dark).unwrap();
    let frames = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asked_for = frames.clone();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let called = calls.clone();
    std::thread::spawn(move || {
        for mut c in server.incoming().flatten() {
            let mut asked = Vec::new();
            let mut buf = [0; 4096];
            while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                match c.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => asked.extend_from_slice(&buf[..n]),
                }
            }
            let asked = String::from_utf8_lossy(&asked).to_lowercase();
            called.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut extra = "";
            let (status, body) = if asked.contains("x-figma-token: spent\r\n") {
                extra = "Retry-After: 396594\r\nX-Figma-Rate-Limit-Type: low\r\n";
                ("429 Too Many Requests", br#"{"status":429,"err":"Rate limit exceeded"}"#.to_vec())
            } else if !asked.contains("x-figma-token: test-token\r\n") {
                ("403 Forbidden", br#"{"status":403,"err":"Invalid token"}"#.to_vec())
            } else if asked.starts_with("get /v1/files/testfile/meta") {
                ("200 OK", br#"{"file":{"name":"Shop","version":"7"}}"#.to_vec())
            } else if asked.starts_with("get /v1/files/") {
                asked_for.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ("200 OK", if asked.contains("ids=10:2") { dark.clone() } else { design.clone() })
            } else {
                ("200 OK", br#"{"images":{}}"#.to_vec())
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = c.write_all(head.as_bytes()).and_then(|()| c.write_all(&body));
        }
    });
    (at, frames, calls)
}

/// A screen is compared with its Figma frame: every place it differs is named, and nothing else.
#[test]
fn a_screen_that_differs_from_its_design_is_reported_place_by_place() {
    let Some(dir) = shop("design") else { return };
    let _ = std::fs::remove_dir_all(dir.join(".graphene/designs"));
    std::fs::write(
        dir.join("flows/home-design.yaml"),
        r#"name: Home looks as designed
steps:
  - launch
  - match_design:
      figma: "https://www.figma.com/design/TESTFILE/Shop?node-id=10-1"
      ignore: ["/^\\$\\d/", "Wool blanket", "Coffee mug", "Notebook", "Plant pot"]
"#,
    )
    .unwrap();
    let (api, frames, calls) = fake_figma();
    let run = |token: &str| {
        graphene_with(&dir, &["run", "home-design", "-d", "chrome-phone"], &[("GRAPHENE_FIGMA_API", &api), ("FIGMA_TOKEN", token)])
    };

    let (code, text) = run("wrong");
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("the design could not be read: Figma refused the token (403)") && text.contains(" high, unclear: "), "{text}");

    let (code, text) = run("test-token");
    assert_eq!(code, 0, "{text}");
    let found = design_points(&text);
    assert_eq!(
        found,
        [
            "Text: app \"Our products\", design \"Our range\"",
            "Font weight of \"Corner Shop\": app 700, design 400",
            "Text colour of \"Desk lamp\": app #222222, design #1565C0",
            "Height of \"Add to cart\": app 48 pt, design 40 pt",
        ],
        "{text}"
    );
    assert!(text.contains("PASSED_WITH_ISSUES") && text.contains("Differs in 4 places from the design \"Shop home\""), "{text}");

    // Figma is not asked again for a while: a wrong token now changes nothing.
    let (code, again) = run("wrong");
    assert_eq!(code, 0, "{again}");
    assert_eq!(design_points(&again).len(), 4, "{again}");

    // Later, the frame is read again only when the file changed: its version says it did not.
    let kept = dir.join(".graphene/designs/TESTFILE_10-1.json");
    let stale = || {
        let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().append(true).open(&kept).unwrap().set_modified(hour_ago).unwrap();
    };
    stale();
    let read = frames.load(std::sync::atomic::Ordering::SeqCst);
    let (code, text) = run("test-token");
    assert_eq!((code, frames.load(std::sync::atomic::Ordering::SeqCst)), (0, read), "{text}");

    // When Figma allows no more reads, the design kept is used, and the run says for how long.
    stale();
    let (code, text) = run("spent");
    assert_eq!(code, 0, "{text}");
    assert_eq!(design_points(&text).len(), 4, "{text}");
    let runs = std::fs::read_dir(dir.join(".graphene/runs")).unwrap().flatten().map(|e| e.path());
    let saved = std::fs::read_to_string(runs.max().unwrap().join("run.json")).unwrap();
    assert!(saved.contains("no more reads with this token for 5 days") && saved.contains("View or Collab seat"), "{saved}");

    // Until then Figma is not asked at all, and the run still says why.
    stale();
    let before = calls.load(std::sync::atomic::Ordering::SeqCst);
    let (code, text) = run("spent");
    assert_eq!((code, calls.load(std::sync::atomic::Ordering::SeqCst)), (0, before), "{text}");
    assert!(text.contains("no more reads with this token for 5 days"), "{text}");
    // Another token is not made to wait.
    stale();
    let (code, text) = run("test-token");
    assert!(code == 0 && calls.load(std::sync::atomic::Ordering::SeqCst) > before && !text.contains("no more reads"), "{text}");
}

/// In dark mode the dark frame is compared; with `strict` the step fails, with one issue; a token the flow is given is
/// used before the one of the environment.
#[test]
fn in_dark_mode_the_dark_design_is_compared_and_strict_fails_the_step() {
    let Some(dir) = shop("design-dark") else { return };
    let _ = std::fs::remove_dir_all(dir.join(".graphene/designs"));
    std::fs::write(
        dir.join("flows/home-dark.yaml"),
        r#"name: Home in dark
env: { FIGMA_TOKEN: test-token }
steps:
  - launch
  - device: dark
  - match_design:
      figma: "https://www.figma.com/design/TESTFILE/Shop?node-id=10-1"
      dark: "https://www.figma.com/design/TESTFILE/Shop?node-id=10-2"
      ignore: ["/^\\$\\d/", "Wool blanket", "Coffee mug", "Notebook", "Plant pot"]
      strict: true
"#,
    )
    .unwrap();
    let (api, _, _) = fake_figma();
    let (code, text) =
        graphene_with(&dir, &["run", "home-dark", "-d", "chrome-phone"], &[("GRAPHENE_FIGMA_API", &api), ("FIGMA_TOKEN", "wrong")]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("(dark mode: compared with frame 10:2)"), "{text}");
    assert!(
        design_points(&text)
            .iter()
            .any(|p| *p == "Background: app #FEFEFE, design #121212" || *p == "Background: app #FFFFFF, design #121212"),
        "{text}"
    );
    assert_eq!(design_points(&text).len(), 5, "{text}");
    assert!(text.contains("Differs in 5 places from the design \"Shop home\""), "{text}");
    assert!(!text.contains("Step failed: Verify the screen matches"), "one issue, not two: {text}");
}

/// Colours, corners and borders are read where the page draws them: inside a shadow root, and in a frame of the same
/// page. (A transparent background, `rgba(0, 0, 0, 0.0)`, is no colour.)
#[test]
fn styles_are_read_through_shadow_roots_and_frames() {
    let Some(dir) = shop("design-styles") else { return };
    let _ = std::fs::remove_dir_all(dir.join(".graphene/designs"));
    std::fs::write(
        dir.join("index.html"),
        r#"<!doctype html><html><head><meta name="viewport" content="width=device-width"><style>
body { margin: 0; font: 16px Arial, sans-serif; background: #fff }
.cover { position: fixed; top: 0; left: 0; right: 0; height: 40px; background: rgba(0, 0, 0, 0.0) }
</style></head><body>
<h1 style="margin: 60px 16px 0; font-size: 24px; color: #222">Styles</h1>
<fancy-button></fancy-button>
<iframe srcdoc="<p style='margin: 8px 16px; color: rgb(21, 101, 192); font: 16px Arial'>In a frame</p>" style="border: 0; width: 100%; height: 60px"></iframe>
<button style="display: block; appearance: none; margin: 0 16px; width: 200px; height: 40px; border: 0;
  border-bottom: 2px solid #c80000; border-radius: 0 12px 12px 0; background: #fff; color: #000; font: 16px Arial">Underlined</button>
<div class="cover"></div>
<script>
customElements.define('fancy-button', class extends HTMLElement { connectedCallback() {
  this.attachShadow({ mode: 'open' }).innerHTML = `<button style="appearance: none; margin: 16px; width: 200px; height: 48px;
    border-radius: 8px; border: 2px solid #c80000; background: #ffeb3b; color: #000; font: 16px Arial">Shadow button</button>`;
} });
</script></body></html>"#,
    )
    .unwrap();
    // The design: the same, but with round corners of 24, a black border and a red text in the frame.
    let text = |id: &str, s: &str, x: f64, y: f64, w: f64, h: f64, rgb: [f64; 3], size: f64, weight: f64| {
        serde_json::json!({"id": id, "type": "TEXT", "name": s, "characters": s,
            "absoluteBoundingBox": {"x": x, "y": y, "width": w, "height": h},
            "fills": [{"type": "SOLID", "color": {"r": rgb[0], "g": rgb[1], "b": rgb[2], "a": 1}}],
            "style": {"fontFamily": "Arial", "fontSize": size, "fontWeight": weight, "textAlignHorizontal": "LEFT"}})
    };
    let design = serde_json::json!({"nodes": {"20:1": {"document": {
    "id": "20:1", "type": "FRAME", "name": "Styles", "absoluteBoundingBox": {"x": 0, "y": 0, "width": 390, "height": 844},
    "fills": [{"type": "SOLID", "color": {"r": 1, "g": 1, "b": 1, "a": 1}}],
    "children": [
        text("20:2", "Styles", 16.0, 65.5, 80.0, 28.0, [0.133, 0.133, 0.133], 24.0, 700.0),
        {"id": "20:3", "type": "INSTANCE", "name": "Button", "absoluteBoundingBox": {"x": 16, "y": 110, "width": 200, "height": 48},
         "fills": [{"type": "SOLID", "color": {"r": 1, "g": 0.92, "b": 0.23, "a": 1}}],
         "strokes": [{"type": "SOLID", "color": {"r": 0, "g": 0, "b": 0, "a": 1}}], "strokeWeight": 2, "cornerRadius": 24,
         "children": [text("20:4", "Shadow button", 60.0, 124.0, 110.0, 20.0, [0.0, 0.0, 0.0], 16.0, 400.0)]},
        text("20:5", "In a frame", 24.0, 182.0, 80.0, 20.0, [0.8, 0.0, 0.0], 16.0, 400.0),
        {"id": "20:6", "type": "FRAME", "name": "Underlined", "absoluteBoundingBox": {"x": 16, "y": 238, "width": 200, "height": 40},
         "fills": [{"type": "SOLID", "color": {"r": 1, "g": 1, "b": 1, "a": 1}}],
         "strokes": [{"type": "SOLID", "color": {"r": 0, "g": 0, "b": 0, "a": 1}}],
         "individualStrokeWeights": {"top": 0, "right": 0, "bottom": 2, "left": 0}, "rectangleCornerRadii": [0, 12, 12, 0],
         "children": [text("20:7", "Underlined", 72.0, 248.0, 80.0, 20.0, [0.0, 0.0, 0.0], 16.0, 400.0)]}
    ]}}}});
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let body = serde_json::to_vec(&design).unwrap();
        for mut c in server.incoming().flatten() {
            let mut buf = [0; 4096];
            let _ = c.read(&mut buf);
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = c.write_all(head.as_bytes()).and_then(|()| c.write_all(&body));
        }
    });
    std::fs::write(
        dir.join("flows/styles.yaml"),
        "name: Styles\nsteps:\n  - launch\n  - match_design: \"https://www.figma.com/design/TESTFILE/S?node-id=20-1\"\n",
    )
    .unwrap();
    let (code, text) = graphene_with(&dir, &["run", "styles", "-d", "chrome-phone"], &[("GRAPHENE_FIGMA_API", &api), ("FIGMA_TOKEN", "t")]);
    assert_eq!(code, 0, "{text}");
    let found = design_points(&text);
    assert_eq!(
        found,
        [
            "Border of \"Shadow button\": app #C80000, design #000000",
            "Corner radius of \"Shadow button\": app 8 pt, design 24 pt",
            "Text colour of \"In a frame\": app #1565C0, design #CC0000",
            "Border of \"Underlined\": app #C80000, design #000000",
        ],
        "{text}"
    );
}

/// Free on every Figma plan, without a token: the frame exported as SVG, kept with the tests, is compared as the frame
/// read from Figma is.
#[test]
fn a_frame_exported_as_svg_is_compared_without_figma() {
    let Some(dir) = shop("design-svg") else { return };
    std::fs::create_dir_all(dir.join("designs")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design/shop-home.svg"), dir.join("designs/shop-home.svg")).unwrap();
    std::fs::write(
        dir.join("flows/home-svg.yaml"),
        r#"name: Home looks as exported
steps:
  - launch
  - match_design:
      figma: designs/shop-home.svg
      ignore: ["/^\\$\\d/", "Wool blanket", "Coffee mug", "Notebook", "Plant pot"]
"#,
    )
    .unwrap();
    // (No Figma to ask: a request would fail.)
    let (code, text) = graphene_with(
        &dir,
        &["run", "home-svg", "-d", "chrome-phone"],
        &[("GRAPHENE_FIGMA_API", "http://127.0.0.1:9"), ("FIGMA_TOKEN", "none")],
    );
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Verify the screen matches the design (shop-home.svg)"), "{text}");
    let found = design_points(&text);
    assert_eq!(
        found,
        [
            "Text: app \"Our products\", design \"Our range\"",
            "Font weight of \"Corner Shop\": app 700, design 400",
            "Text colour of \"Desk lamp\": app #222222, design #1565C0",
            "Height of \"Add to cart\": app 48 pt, design 40 pt",
        ],
        "{text}"
    );
    // And in plain English.
    let (code, text) = graphene_with(
        &dir,
        &["test", "open the app, check the screen matches the design designs/shop-home.svg"],
        &[("GRAPHENE_FIGMA_API", "http://127.0.0.1:9")],
    );
    assert!(code == 0 && text.contains("Text: app \"Our products\", design \"Our range\""), "{text}");
}

/// The places the run's design findings list at its end (`- Text: app "Our products", design "Our range"`), in order.
fn design_points(text: &str) -> Vec<&str> {
    text.lines().skip_while(|l| l.trim() != "Findings").filter_map(|l| l.trim().strip_prefix("- ")).collect()
}

/// Send to `graphene figma` as Figma's plugin does: its answer.
fn send_design(port: u16, origin: &str, name: &str, body: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "POST /design?name={name} HTTP/1.1\r\nHost: localhost\r\nOrigin: {origin}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn designs_sent_from_the_figma_plugin_are_compared_with_the_closest_frame() {
    let Some(dir) = shop("design-plugin") else { return };
    let home = dir.join("home");
    let _ = std::fs::remove_dir_all(dir.join(".graphene/figma"));
    // What the plugin sends for a section: the home screen, and another screen that shares a text with it.
    let shop_home: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design/shop-home.json")).unwrap())
            .unwrap();
    let mut screen = shop_home["nodes"]["10:1"]["document"].clone();
    let other = serde_json::json!({"id": "20:1", "type": "FRAME", "name": "Cart",
        "absoluteBoundingBox": {"x": 500, "y": 0, "width": 390, "height": 844},
        "children": [{"id": "20:2", "type": "TEXT", "name": "t", "characters": "Corner Shop",
                      "absoluteBoundingBox": {"x": 516, "y": 60, "width": 120, "height": 24}},
                     {"id": "20:3", "type": "TEXT", "name": "t", "characters": "Your cart is empty",
                      "absoluteBoundingBox": {"x": 516, "y": 200, "width": 200, "height": 24}}]});
    screen["visible"] = true.into();
    let section = serde_json::json!({"name": "Shop", "source": "graphene figma plugin",
        "nodes": {"0:1": {"document": {"id": "0:1", "type": "SECTION", "name": "Shop", "children": [other, screen]}}}})
    .to_string();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let figma = Command::new(env!("CARGO_BIN_EXE_graphene"))
        .args(["figma", "--port", &port.to_string(), "--once"])
        .current_dir(&dir)
        .env("GRAPHENE_HOME", &home)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut figma = Stopped(Some(figma));
    let started = std::time::Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "graphene figma did not listen");
        std::thread::sleep(Duration::from_millis(100));
    }
    // (A web page elsewhere may not send designs; nor anything that is not one.)
    assert!(send_design(port, "https://example.com", "x", &section).starts_with("HTTP/1.1 403"));
    assert!(send_design(port, "null", "x", "{\"not\": 1}").starts_with("HTTP/1.1 422"));
    let said = send_design(port, "null", "Shop%20%2F%20App", &section);
    assert!(
        said.starts_with("HTTP/1.1 200") && said.contains("Saved 2 frames of \"Shop / App\" to .graphene/figma/shop-app.json"),
        "{said}"
    );
    let out = figma.0.take().unwrap().wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Import plugin from"));
    assert!(home.join("figma-plugin/manifest.json").exists() && home.join("figma-plugin/code.js").exists());
    assert!(dir.join(".graphene/figma/shop-app.json").exists() && !dir.join(".graphene/figma/x.json").exists());

    // A step with no link: the frame of those that this screen is.
    std::fs::write(
        dir.join("flows/home-sent.yaml"),
        r#"name: Home looks as sent from Figma
steps:
  - launch
  - match_design:
      ignore: ["/^\\$\\d/", "Wool blanket", "Coffee mug", "Notebook", "Plant pot"]
"#,
    )
    .unwrap();
    let (code, text) = graphene_with(&dir, &["run", "home-sent", "-d", "chrome-phone"], &[("GRAPHENE_FIGMA_API", "http://127.0.0.1:9")]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("≠ differs in 4 places from the design \"Shop home\" in Shop (the closest of 2 frames)"), "{text}");
    let found = design_points(&text);
    assert_eq!(found.len(), 4, "{text}");
    assert!(found[0].contains("Text: app \"Our products\", design \"Our range\""), "{text}");
    // And in plain English.
    let (code, text) = graphene_with(
        &dir,
        &["test", "open the app, check the screen matches the design"],
        &[("GRAPHENE_FIGMA_API", "http://127.0.0.1:9")],
    );
    assert!(
        code == 0 && text.contains("Text: app \"Our products\", design \"Our range\"") && text.contains("closest of 2 frames"),
        "{text}"
    );
    // Nothing sent: graphene says how to send it.
    std::fs::remove_dir_all(dir.join(".graphene/figma")).unwrap();
    let (code, text) = graphene_with(&dir, &["run", "home-sent", "-d", "chrome-phone"], &[]);
    assert!(code != 0 && text.contains("no design has been sent from Figma yet") && text.contains("graphene figma"), "{text}");
    assert!(!text.contains("Launch app") && text.contains("0 steps, 0 findings"), "nothing is run, and no issue made: {text}");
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

/// Every file under a folder.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() { out.extend(files_in(&e.path())) } else { out.push(e.path()) }
    }
    out
}

/// Failed calls are reported without the passwords and the personal data in them, in every file of the run.
#[test]
fn personal_data_in_failed_calls_is_not_saved() {
    use std::io::{Read, Write};
    let Some(dir) = shop("personal") else { return };
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in server.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let (mut got, mut buf) = (vec![], [0; 4096]);
                // (The head, and as much of a body as it says.)
                let request = loop {
                    let n = s.read(&mut buf).unwrap_or(0);
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    let len =
                        text.to_lowercase().split_once("content-length: ").map_or(0, |(_, r)| r.lines().next().unwrap().parse().unwrap());
                    if n == 0 || text.split_once("\r\n\r\n").is_some_and(|(_, b)| b.len() >= len) {
                        break text;
                    }
                };
                let (status, kind, body) = match request.split(' ').nth(1).unwrap_or_default() {
                    "/" => (
                        "200 OK",
                        "text/html",
                        "<!doctype html><title>Sign in</title><h1>Sign in</h1><p id=said>Ready</p><button onclick=\"go()\">Sign in</button><script>\
                         const post = (to, body) => fetch(to, { method: 'POST', headers: { Authorization: 'Bearer abcdefghij-KLMNOP' }, body });\
                         async function go() {\
                           await post('/login', new URLSearchParams({ email: 'robin@example.com', password: 'hunter-22' }));\
                           await post('/orders?email=robin@example.com', JSON.stringify({ customer: { full_name: 'Robin Field' }, amount: 6000 }));\
                           await fetch('/customers/robin@example.com');\
                           said.textContent = 'Done';\
                         }</script>",
                    ),
                    "/login" => ("422 Unprocessable", "application/json", "{\"message\": \"email robin@example.com is blocked\"}"),
                    p if p.starts_with("/orders") => (
                        "500 Error",
                        "application/json",
                        "{\"message\": \"No credit for Robin Field\", \"customer\": {\"full_name\": \"Robin Field\"}}",
                    ),
                    _ => ("404 Not Found", "application/json", "{\"message\": \"no such customer\"}"),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    let config = |fields: &str| format!("app:\n  web:\n    url: {address}\nnetwork:\n  redact_fields: [{fields}]\nflows:\n  dir: flows\n");
    std::fs::write(dir.join("graphene.yaml"), config("email, customer")).unwrap();
    std::fs::write(dir.join("flows/sign-in.yaml"), "name: Sign in\nsteps:\n  - launch\n  - tap: Sign in\n  - assert_visible: Done\n")
        .unwrap();
    let run = || {
        let (_, text) = graphene(&dir, &["run", "sign-in"]);
        let runs = dir.join(".graphene/runs");
        assert!(runs.is_dir(), "{text}");
        let mut all = vec![("the terminal".to_string(), text)];
        for f in files_in(&runs) {
            all.push((f.display().to_string(), String::from_utf8_lossy(&std::fs::read(&f).unwrap()).to_string()));
        }
        all
    };
    let _ = std::fs::remove_dir_all(dir.join(".graphene/runs"));
    let all = run();
    let said = |what: &str| all.iter().filter(|(_, t)| t.contains(what)).count();
    assert!(said("email <email-1> is blocked") >= 4, "{}", all[0].1);
    assert!(said("No credit for <customer.full_name-1>") >= 4, "{}", all[0].1);
    assert!(said("/customers/<email-1>") >= 2, "{}", all[0].1);
    assert!(
        all.iter().any(|(f, _)| f.ends_with("why.txt"))
            && all.iter().any(|(f, t)| f.ends_with("api.json") && t.contains("/customers/{email}"))
    );
    for (f, t) in &all {
        for v in ["robin", "Robin Field", "hunter-22", "abcdefghij"] {
            assert!(!t.contains(v), "{v} is in {f}:\n{:.3000}", t);
        }
    }
    // Without the setting, only the secrets.
    std::fs::write(dir.join("graphene.yaml"), config("")).unwrap();
    std::fs::remove_dir_all(dir.join(".graphene/runs")).unwrap();
    let all = run();
    assert!(all.iter().any(|(_, t)| t.contains("robin@example.com")));
    assert!(!all.iter().any(|(_, t)| t.contains("hunter-22") || t.contains("abcdefghij")));
}

/// A folder of its own with this page as the app, or nothing when no browser is installed.
fn page(name: &str, html: &str) -> Option<PathBuf> {
    let _ = std::fs::remove_dir_all(Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shop-{name}")));
    let dir = shop(name)?;
    std::fs::remove_dir_all(dir.join("flows")).unwrap();
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::write(dir.join("index.html"), format!("<!doctype html><meta name=viewport content='width=device-width'>{html}")).unwrap();
    Some(dir)
}

#[test]
fn everyday_words_test_what_they_say_and_a_password_stays_out_of_the_files() {
    let html = "<title>Shop</title><h1>Shop</h1><p id=t>Total $0.00</p>\
        <ul><li>Lamp <button onclick=add(40)>Add</button></li><li>Mug <button onclick=add(12)>Add</button></li></ul>\
        <label>Password <input type=password id=p></label><button onclick=\"r.textContent=p.value.length>3?'Welcome back':'Wrong'\">Go</button>\
        <p id=r></p><script>let n=0;function add(x){n+=x;t.textContent='Total $'+n+'.00'}</script>";
    let Some(dir) = page("words", html) else { return };
    let (code, text) = graphene(&dir, &["test", "tap the second 'Add', check total is 12, tap 'Add' next to 'Lamp', check total is 52"]);
    assert_eq!(code, 0, "{text}");
    // The value is wrong, not the test: the app is to blame, and the value that is there is named.
    let (code, text) = graphene(&dir, &["test", "tap 'Add' next to 'Mug' twice, check total is 12"]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("\"total\" says \"$24.00\"") && text.contains(" high, app: ") && !text.contains("test is most likely wrong"),
        "{text}"
    );
    // What is not understood is not guessed at: nothing is tested.
    let runs = || std::fs::read_dir(dir.join(".graphene/runs")).unwrap().count();
    let before = runs();
    let (code, text) = graphene(&dir, &["test", "check total, tap Go"]);
    assert!(code == 2 && text.contains("nothing was tested") && text.contains("verify 'total' is shown"), "{text}");
    assert_eq!(runs(), before);

    let words = "enter 'zebra-4711' into Password, tap Go, verify 'Welcome back' is shown";
    let (code, text) = graphene(&dir, &["test", words, "--save", "--pdf"]);
    assert!(code == 0 && !text.contains("zebra"), "{text}");
    let typed = ["enter zebra-4711 into Password", "SHOP_LOGIN", "tap Go", "check 'Welcome back' is shown", "done", "Sign in", "", "n"];
    let (_, text) = graphene_typing(&dir, &["new", "--headless"], &typed);
    assert!(text.contains("Type \"${SHOP_LOGIN}\" into \"Password\"") && !text.contains("zebra"), "{text}");
    for f in files_in(&dir) {
        let bytes = std::fs::read(&f).unwrap();
        assert!(!bytes.windows(5).any(|w| w == b"zebra"), "the password is in {}", f.display());
    }
}

#[test]
fn several_browsers_report_an_issue_once_and_a_test_that_could_not_run_is_named() {
    let html = "<title>Shop</title><h1>Shop</h1><button style=padding:14px onclick='nowhere.near()'>Reviews</button>";
    let Some(dir) = page("browsers", html) else { return };
    std::fs::write(dir.join("flows/reviews.yaml"), "name: Reviews\nsteps:\n  - launch\n  - tap: Reviews\n  - assert_visible: Shop\n")
        .unwrap();
    let broken = "name: Sign in\nsteps:\n  - launch\n  - input: {into: Email, text: \"${GRAPHENE_TEST_NOT_SET}\"}\n";
    std::fs::write(dir.join("flows/broken.yaml"), broken).unwrap();
    let (code, text) = graphene(&dir, &["run", "all", "-d", "chrome,chrome-phone"]);
    assert_ne!(code, 0, "{text}");
    let after = text.split("Findings").last().unwrap();
    assert_eq!(after.matches("JavaScript error").count(), 1, "{text}");
    assert!(
        text.contains("Could not be run (1)") && text.contains("Sign in: ") && text.contains("GRAPHENE_TEST_NOT_SET is not set"),
        "{text}"
    );
    let data = newest_run(&dir);
    assert_eq!(data["findings"].as_array().unwrap().len(), 1, "{data}");
    let id = data["findings"][0]["id"].as_str().unwrap().to_string();

    // As often as it is asked, and with the same number.
    for _ in 0..2 {
        let (_, text) = graphene(&dir, &["verify", &id, "-d", "chrome"]);
        assert!(text.contains(&format!("{id} is still there")), "{text}");
    }
    let page = std::fs::read_to_string(dir.join("index.html")).unwrap();
    std::fs::write(dir.join("index.html"), page.replace("nowhere.near()", "this.textContent=\"No reviews\"")).unwrap();
    let (code, text) = graphene(&dir, &["verify", &id, "-d", "chrome"]);
    assert!(code == 0 && !text.contains("still there"), "{text}");
}

#[test]
fn a_page_that_goes_away_loads_for_ever_or_does_nothing_is_told_apart() {
    // The answer to an earlier call replaces the page while the field is typed into: nothing more is typed into the page.
    let html = "<title>Shop</title><main id=m><h1>Your cart</h1><label>Coupon <input oninput=\"m.innerHTML='<h1>Your orders</h1><div \
        style=width:900px>A-1</div>'\"></label></main>";
    let Some(dir) = page("late", html) else { return };
    let (code, text) = graphene(&dir, &["test", "enter 'two words more' into Coupon", "-d", "chrome-phone"]);
    assert!(code == 1 && text.contains("the page took the field away"), "{text}");
    assert!(!text.contains("Blank screen"), "{text}");

    let html = "<title>Shop</title><style>@keyframes s{to{transform:rotate(1turn)}}button{padding:14px}.spin{width:28px;height:28px;border:4px solid;\
        border-top-color:red;border-radius:50%;animation:s 1s linear infinite}</style><h1 id=h>Shop</h1><main id=m><input aria-label=Name>\
        <button onclick=\"m.innerHTML=''\">Remove everything</button><button onclick=\"document.title\">Like</button>\
        <button onclick=\"h.textContent='Wishlist';m.innerHTML='<div class=spin role=progressbar></div>'\">Wishlist</button></main>";
    let Some(dir) = page("dead", html) else { return };
    let (_, text) = graphene(&dir, &["explore", "--max-actions", "6"]);
    assert!(text.contains("Nothing happened after tapping \"Like\""), "{text}");
    assert!(text.contains("Still loading after") && !text.contains("Blank screen"), "{text}");
    // At the end of a test, too.
    let (_, text) = graphene(&dir, &["test", "tap Wishlist"]);
    assert!(text.contains("Still loading after"), "{text}");
}

#[test]
fn only_what_failed_is_run_again_until_it_passes() {
    let Some(dir) = shop("failed") else { return };
    let _ = std::fs::remove_dir_all(dir.join(".graphene/runs"));
    let gift = |button: &str| {
        let flow =
            format!("name: Gift card\nfeature: Gift\nsteps:\n  - launch\n  - assert_visible: {{ text: \"{button}\", timeout: 1s }}\n");
        std::fs::write(dir.join("flows/gift.yaml"), flow).unwrap();
    };
    gift("Pay by gift card");
    let (code, text) = graphene(&dir, &["run", "--failed", "-d", "chrome"]);
    assert!(code == 2 && text.contains("no test has a result yet"), "{text}");
    let (code, text) = graphene(&dir, &["run", "cart", "gift", "-d", "chrome"]);
    assert!(code == 1 && text.contains("2 tests"), "{text}");

    let (code, text) = graphene(&dir, &["run", "--failed", "-d", "chrome"]);
    assert!(code == 1 && text.contains("Running again:\n  gift  failed\n") && text.contains("1 test,"), "{text}");
    // Of another feature nothing failed, and nothing is run.
    let (code, text) = graphene(&dir, &["run", "cart", "--failed", "-d", "chrome"]);
    assert!(code == 0 && text.contains("nothing to run again") && !text.contains('▶'), "{text}");

    gift("Desk lamp");
    let (code, text) = graphene(&dir, &["run", "--failed", "-d", "chrome"]);
    assert!(code == 0 && text.contains("PASSED"), "{text}");
    let (code, text) = graphene(&dir, &["run", "--failed", "--json"]);
    let said: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(code == 0 && said["status"] == "nothing_to_run", "{text}");
    let _ = std::fs::remove_file(dir.join("flows/gift.yaml"));
}

/// A page that says it is done is not waited for by the clock, and one that still moves is: also when what moves is drawn
/// by a script, in a web component or in a frame, and nothing changes its place.
#[test]
fn a_tap_waits_for_the_page_and_no_longer() {
    let Some(dir) = shop("waits") else { return };
    let run = |page: &str, steps: &str| {
        std::fs::write(dir.join("index.html"), format!("<!doctype html><title>Wait</title>{page}")).unwrap();
        std::fs::write(dir.join("flows/waits.yaml"), format!("name: Waits\nsteps:\n  - launch\n{steps}")).unwrap();
        graphene(&dir, &["run", "flows/waits.yaml", "-d", "chrome"])
    };

    // Each button is new when it is tapped. (The quickest of them counts: the computer may be busy.)
    let page = "<h1>Steps</h1><p id=said>Go</p><main></main><script>
        let n = 0, best = 1e9, since;
        const next = () => { const m = document.querySelector('main'); m.innerHTML = '<button style=\"margin:' + 20 * n + 'px\">Step ' + 'ABCDEFGH'[n] + '</button>';
          since = performance.now(); m.firstChild.onclick = () => { if (n) best = Math.min(best, performance.now() - since);
            if (++n < 8) next(); else said.textContent = best < 450 ? 'Quick' : 'Slow ' + best; }; };
        next();</script>";
    let steps: String = "ABCDEFGH".chars().map(|c| format!("  - tap: Step {c}\n")).collect();
    let (code, text) = run(page, &(steps + "  - assert_visible: Quick\n"));
    assert_eq!(code, 0, "{text}");

    // A sheet that fades in and takes no tap before it is there.
    let sheet = "<button id=pay>Pay</button><p id=said>Not paid</p>";
    let paid = "pay.onclick = () => said.textContent = ready ? 'Paid' : 'Too early';";
    let open = "<h1>Shop</h1><button onclick='show()'>Open</button><div id=at></div>";
    let steps = "  - tap: Open\n  - tap: Pay\n  - assert_visible: { text: Paid, timeout: 1s }\n";
    let fade = "#s{animation:f .4s}@keyframes f{from{opacity:.1}}";
    for (what, script) in [
        (
            "a stylesheet",
            format!("<style>{fade}</style><script>let ready; function show() {{ at.innerHTML = '<div id=s>{sheet}</div>'; {paid} s.onanimationend = () => ready = true }}</script>"),
        ),
        (
            "a script",
            format!(
                "<script>let ready; function show() {{ at.innerHTML = '<div id=s>{sheet}</div>'; {paid} const t = performance.now();
                 (function f(n) {{ const p = Math.min(1, (n - t) / 400); s.style.opacity = .1 + .9 * p; if (p < 1) requestAnimationFrame(f); else ready = true }})(t) }}</script>"
            ),
        ),
        (
            "a web component",
            format!(
                "<script>let ready; function show() {{ const r = at.attachShadow({{ mode: 'open' }}); r.innerHTML = '<style>{fade}</style><div id=s>{sheet}</div>';
                 const [pay, said, s] = ['pay', 'said', 's'].map((i) => r.getElementById(i)); {paid} s.onanimationend = () => ready = true }}</script>"
            ),
        ),
        (
            "a frame",
            format!(
                "<script>let ready; function show() {{ const i = document.createElement('iframe'); i.srcdoc = '<style>{fade}</style><div id=s>{sheet}</div>'; at.append(i);
                 i.onload = () => {{ const [pay, said, s] = ['pay', 'said', 's'].map((n) => i.contentDocument.getElementById(n)); {paid} s.onanimationend = () => ready = true }} }}</script>"
            ),
        ),
    ] {
        let (code, text) = run(&format!("{open}{script}"), steps);
        assert_eq!(code, 0, "{what}: {text}");
    }
}

/// Browsers that would have no test to run are not started, and a test that fails is still tried once more.
#[test]
fn a_split_run_starts_no_more_browsers_than_tests() {
    let Some(dir) = shop("split") else { return };
    let (code, text) = graphene(&dir, &["run", "flows/cart.yaml", "flows/checkout.yaml", "--split", "-p", "web"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains(" 3]") && text.contains("whole suite"), "{text}");

    let flow = "name: Gift\nsteps:\n  - launch\n  - assert_visible: { text: Pay by gift card, timeout: 1s }\n";
    std::fs::write(dir.join("flows/gift.yaml"), flow).unwrap();
    let (code, text) = graphene(&dir, &["run", "flows/gift.yaml", "--split", "-p", "web"]);
    assert_eq!(code, 1, "{text}");
    assert!(!text.contains(" 2]") && text.matches("▶ Gift").count() == 2, "{text}");
    let _ = std::fs::remove_file(dir.join("flows/gift.yaml"));
}

/// What is typed from a variable is not in the files of a run when the step was never reached, or its field never came or
/// came late: until the field is there, nobody can say that it is not one for a password.
#[cfg(unix)]
#[test]
fn a_typed_value_is_in_no_file_when_its_field_was_not_seen() {
    let late = "<title>Shop</title><h1>Shop</h1><main></main><script>setTimeout(() => document.querySelector('main').innerHTML =\
        '<label>Your word <input type=password></label><label>Email <input></label>', 900)</script>";
    let Some(dir) = page("unseen", late) else { return };
    let config = std::fs::read_to_string(dir.join("graphene.yaml")).unwrap();
    std::fs::write(dir.join("graphene.yaml"), config + "\ntimeouts:\n  element_ms: 2500\n").unwrap();
    let env = [("LOGIN_PW", "zebra-4711"), ("EMAIL", "asha@example.com")];
    let type_all = "  - input: { into: Your word, text: \"${LOGIN_PW}\" }\n  - input: { into: Email, text: \"${EMAIL}\" }\n";
    let run = |steps: &str| {
        let _ = std::fs::remove_dir_all(dir.join(".graphene"));
        std::fs::write(dir.join("flows/login.yaml"), format!("name: Login\nsteps:\n  - launch\n{steps}")).unwrap();
        let (code, text) = graphene_with(&dir, &["run", "login", "-d", "chrome", "--pdf"], &env);
        assert!(!text.contains("zebra"), "{text}");
        for f in files_in(&dir) {
            assert!(!std::fs::read(&f).unwrap().windows(5).any(|w| w == b"zebra"), "the password is in {}", f.display());
        }
        (code, text)
    };
    // The field comes late: the password is masked, and what is no password is shown as it was typed.
    let (code, text) = run(type_all);
    assert_eq!(code, 0, "{text}");
    let steps = newest_run(&dir)["steps"].to_string();
    assert!(steps.contains("asha@example.com") && !steps.contains("LOGIN_PW"), "{steps}");
    // An earlier step fails: the others are listed by the names of their variables.
    let (code, text) = run(&format!("  - assert_visible: {{ text: Nowhere, timeout: 500ms }}\n{type_all}"));
    assert_eq!(code, 1, "{text}");
    let steps = newest_run(&dir)["steps"].to_string();
    assert!(steps.contains("Type \\\"${LOGIN_PW}\\\" into \\\"Your word\\\""), "{steps}");
    // The field never comes. (Also in a step made of others.)
    for step in [
        "  - input: { into: Access phrase, text: \"${LOGIN_PW}\" }\n",
        "  - retry:\n      steps:\n        - input: { into: Access phrase, text: \"${LOGIN_PW}\" }\n",
    ] {
        let (code, text) = run(step);
        assert!(code == 1 && text.contains("Type \"${LOGIN_PW}\" into \"Access phrase\""), "{text}");
    }
}

/// A test that is kept still means the row it was made for when another row comes on top, and two tests whose names begin
/// alike are two files.
#[test]
fn a_kept_test_finds_its_row_and_replaces_no_other() {
    let html = |rows: &str| {
        format!(
            "<title>Library</title><h1>Library</h1><p id=r>Nothing borrowed</p><ul>{}</ul>",
            rows.split(',')
                .map(|b| format!("<li>{b} <button style=padding:14px onclick=\"r.textContent='You have {b}'\">Borrow</button></li>"))
                .collect::<String>()
        )
    };
    let Some(dir) = page("rows", &html("Old Maps,Garden Birds")) else { return };
    let words = "tap 'Borrow' next to 'Garden Birds', verify 'You have Garden Birds' is shown";
    let (code, text) = graphene(&dir, &["test", words, "--save", "-d", "chrome"]);
    assert_eq!(code, 0, "{text}");
    let flows = || {
        let mut l: Vec<PathBuf> = files_in(&dir.join("flows"));
        l.sort();
        l
    };
    let [first] = &flows()[..] else { panic!("{:?}", flows()) };
    let saved = std::fs::read_to_string(first).unwrap();
    assert!(saved.contains("next_to: \"Garden Birds\"") && !saved.contains("index"), "{saved}");

    // The same words begin another test: it is saved too. The same test again is not.
    let more = format!("{words}, tap 'Borrow' next to 'Old Maps', verify 'You have Old Maps' is shown");
    let (code, text) = graphene(&dir, &["test", &more, "--save", "-d", "chrome"]);
    assert!(code == 0 && text.contains("-2.yaml") && text.contains("--name"), "{text}");
    assert_eq!(flows().len(), 2, "{text}");
    assert_eq!(std::fs::read_to_string(first).unwrap(), saved);
    let (code, text) = graphene(&dir, &["test", &more, "--save", "-d", "chrome"]);
    assert!(code == 0 && text.contains("saved already") && flows().len() == 2, "{text}");

    let index = dir.join("index.html");
    std::fs::write(&index, format!("<!doctype html>{}", html("The Lighthouse,Old Maps,Garden Birds"))).unwrap();
    let (code, text) = graphene(&dir, &["run", "all", "-d", "chrome"]);
    assert_eq!(code, 0, "{text}");
    // The book is gone: no other is borrowed in its place.
    std::fs::write(&index, format!("<!doctype html>{}", html("The Lighthouse"))).unwrap();
    let (code, text) = graphene(&dir, &["run", first.to_str().unwrap(), "-d", "chrome"]);
    assert!(code == 1 && !text.contains("Healed"), "{text}");
}

/// The app was not started: nothing was tested, and nobody is told that the app has a bug.
#[cfg(unix)]
#[test]
fn an_app_that_is_not_running_is_no_failed_test() {
    let Some(dir) = page("down", "<title>Shop</title><h1>Shop</h1>") else { return };
    // (A port that was free a moment ago: nothing answers there.)
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let config = |more: &str| {
        std::fs::write(dir.join("graphene.yaml"), format!("app:\n  web:\n    url: http://127.0.0.1:{port}\n{more}flows:\n  dir: flows\n"))
            .unwrap();
    };
    config("");
    std::fs::create_dir_all(dir.join("flows/setup")).unwrap();
    std::fs::write(dir.join("flows/setup/ready.yaml"), "name: Ready\nsteps:\n  - launch\n  - assert_visible: Shop\n").unwrap();
    let test = |file: &str, text: &str| std::fs::write(dir.join(format!("flows/{file}.yaml")), text).unwrap();
    test(
        "a",
        "name: Look around\ncontinue_on_failure: true\nsteps:\n  - stop\n  - launch\n  - assert_visible: Shop\nfinally:\n  - tap: Shop\n",
    );
    test("b", "name: Look again\nsetup: ready\nsteps:\n  - launch\n  - assert_visible: Shop\n");
    let not_tested = |args: &[&str], tests: usize| {
        let (code, text) = graphene(&dir, args);
        assert_eq!(code, 2, "{args:?}: {text}");
        assert!(text.contains("nothing answers at") && !text.contains("FAILED") && !text.contains("Step failed"), "{args:?}: {text}");
        let run = newest_run(&dir);
        assert_eq!((&run["meta"]["status"], run["findings"].as_array().unwrap().len()), (&"error".into(), 0), "{args:?}: {run}");
        assert_eq!(run["steps"].as_array().unwrap().len(), 0, "{args:?}: {run}");
        assert_eq!(run["meta"]["not_started"].as_array().map_or(0, Vec::len), tests, "{args:?}: {run}");
        let junit = newest_file(&dir, "junit.xml");
        assert!(junit.contains("<error ") && !junit.contains("<failure"), "{args:?}: {junit}");
        text
    };
    let text = not_tested(&["run", "all", "-d", "chrome"], 2);
    assert!(text.contains("Could not be run (2)") && text.contains("Look around: "), "{text}");
    not_tested(&["test", "verify 'Shop' is shown", "-d", "chrome"], 0);
    not_tested(&["smoke", "-d", "chrome"], 0);
    not_tested(&["explore", "--max-actions", "3", "-d", "chrome"], 0);
    // The tests that could not be run are the ones to run again, once the app is there.
    config("    start: exit 3\n");
    let (code, text) = graphene(&dir, &["run", "--failed", "-d", "chrome"]);
    assert!(code == 2 && text.contains("a  could not be run") && text.contains("`exit 3` ended before anything answered"), "{text}");
    // (Started by hand meanwhile.)
    let server = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for mut c in server.incoming().flatten() {
            let body = "<!doctype html><title>Shop</title><h1>Shop</h1><button style=padding:14px>Pay</button>";
            let _ = c.read(&mut [0; 4096]);
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let (code, text) = graphene(&dir, &["run", "--failed", "-d", "chrome"]);
    assert_eq!(code, 0, "{text}");
}

/// Maestro files name their site themselves: they run split, and on several browsers, without a graphene.yaml.
#[test]
fn maestro_web_tests_split_without_a_configuration() {
    let Some(dir) = page("maestro", "<title>Shop</title><h1>Shop</h1><button style=padding:14px>Pay</button>") else { return };
    std::fs::remove_file(dir.join("graphene.yaml")).unwrap();
    std::fs::create_dir_all(dir.join(".maestro")).unwrap();
    let site = format!("file://{}", dir.join("index.html").display());
    for name in ["one", "two"] {
        let flow = format!("url: {site}\ntags: [quick]\n---\n- launchApp\n- assertVisible: Pay\n");
        std::fs::write(dir.join(format!(".maestro/{name}.yaml")), flow).unwrap();
    }
    for more in [&["--split"][..], &["--split", "-p", "web"], &["--split", "--app", &site], &["-d", "chrome,chrome-phone"]] {
        let (code, text) = graphene(&dir, &[&["run", ".maestro/", "--tags", "quick"], more].concat());
        assert_eq!(code, 0, "{more:?}: {text}");
        let times = if more[0] == "-d" { 2 } else { 1 };
        assert_eq!(text.matches("▶ one").count(), times, "{more:?}: {text}");
    }
}

/// A web server for one test: what it answers to a path, and after how long.
fn serve(answer: fn(&str) -> (String, u64)) -> String {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut c in server.incoming().flatten() {
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                let n = c.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let (body, ms) = answer(head.split(' ').nth(1).unwrap_or("/"));
                std::thread::sleep(Duration::from_millis(ms));
                let len = body.len();
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n{body}"
                );
            });
        }
    });
    address
}

const PAGE: &str = "<!doctype html><meta name=viewport content='width=device-width'><style>button{padding:14px}</style>";

/// Runs these steps on a page, after `launch`.
fn steps(dir: &Path, device: &str, address: &str, steps: &str) -> (i32, String) {
    std::fs::write(dir.join("flows/one.yaml"), format!("name: One\nsteps:\n  - launch\n{steps}")).unwrap();
    graphene(dir, &["run", "flows/one.yaml", "-d", device, "--app", address])
}

/// What a tap asked the server for is still on its way: a check right after it is about what the answer makes of the page.
#[test]
fn a_check_is_about_the_page_after_the_server_answered() {
    let Some(dir) = page("answers", "") else { return };
    let address = serve(|path| match path {
        "/pay" => ("no".into(), 1500),
        "/news" => (String::new(), 600_000),
        p => {
            let news = if p == "/news-page" { "fetch('/news');" } else { "" };
            let page = "<title>Order</title><h1>Order</h1><button onclick=pay()>Pay</button><p id=said>All good</p>";
            (
                format!(
                    "{PAGE}{page}<script>function pay() {{ {news} said.textContent = 'Paying…';
                     fetch('/pay').then(() => said.textContent = 'Payment refused') }}</script>"
                ),
                0,
            )
        }
    });
    let run = |page: &str, more: &str| steps(&dir, "chrome", &(address.clone() + page), &format!("  - tap: Pay\n{more}"));
    let (code, text) = run("/", "  - assert_not_visible: Payment refused\n");
    assert!(code == 1 && text.contains("Payment refused"), "{text}");
    let (code, text) = run("/", "  - assert_visible: Payment refused\n  - assert_not_visible: Paying…\n");
    assert_eq!(code, 0, "{text}");
    // What only shows until the answer comes is seen, and a call that is never answered is not waited for again and again.
    let begun = std::time::Instant::now();
    let checks = "  - assert_visible: Paying…\n".to_string() + &"  - assert_not_visible: Paid\n".repeat(4);
    let (code, text) = run("/news-page", &checks);
    assert_eq!(code, 0, "{text}");
    assert!(begun.elapsed() < Duration::from_secs(45), "{:?}: {text}", begun.elapsed());
}

/// "The button next to Pot" is Pot's own, also when it is below the edge of the window and another card's is in view.
#[test]
fn a_button_next_to_something_is_the_one_of_the_same_card() {
    let cards: String = ["Lamp", "Rug", "Mug", "Pot", "Clock"]
        .iter()
        .map(|n| {
            let buy = if *n == "Rug" {
                "<b>Sold out</b>".into()
            } else {
                format!("<button onclick=\"said.textContent='Added {n}'\">Add</button>")
            };
            format!("<div style='height:215px;border:1px solid;padding:10px'><h2>{n}</h2><p>Good</p>{buy}</div>")
        })
        .collect();
    let html = format!(
        "<style>button{{padding:14px}}</style><title>Shop</title><p id=said style='position:fixed;top:0;right:9px;background:#fff'>Nothing yet</p>{cards}"
    );
    let Some(dir) = page("cards", &html) else { return };
    for device in ["chrome", "chrome-phone"] {
        for n in ["Lamp", "Mug", "Pot", "Clock"] {
            let own = format!("  - launch\n  - tap: {{ text: Add, next_to: {n} }}\n  - assert_visible: Added {n}\n");
            std::fs::write(dir.join(format!("flows/{n}.yaml")), format!("name: {n}\nsteps:\n{own}")).unwrap();
        }
        let (code, text) = graphene(&dir, &["run", "flows/", "-d", device]);
        assert_eq!(code, 0, "{device}: {text}");
    }
    // One that is sold out has none: nobody else's is pressed.
    for f in ["Lamp", "Mug", "Pot", "Clock"] {
        std::fs::remove_file(dir.join(format!("flows/{f}.yaml"))).unwrap();
    }
    let sold =
        "name: Rug\ncontinue_on_failure: true\nsteps:\n  - launch\n  - tap: { text: Add, next_to: Rug }\n  - assert_visible: Nothing yet\n";
    std::fs::write(dir.join("flows/rug.yaml"), sold).unwrap();
    let (code, text) = graphene(&dir, &["run", "flows/rug.yaml", "-d", "chrome"]);
    assert_eq!((code, text.matches('✗').count()), (1, 1), "{text}");
}

/// A check box is on or off, not both, however its label is written.
#[test]
fn on_and_off_are_told_apart_for_every_kind_of_check_box() {
    let html = |on: &str, aria: &str| {
        format!(
            "<title>Settings</title><h1>Settings</h1><label><input type=checkbox {on}> Around it</label><br>
             <input type=checkbox id=b {on}><label for=b>Tied to it</label><br>
             <button role=switch aria-checked={aria} style=padding:14px>A switch</button><br>
             <span id=n>Named elsewhere</span><button role=switch aria-checked={aria} aria-labelledby=n style='width:60px;height:40px'></button><br>
             <div role=checkbox aria-checked={aria} tabindex=0 style=padding:14px>Home-made</div>"
        )
    };
    for (on, aria) in [("checked", "true"), ("", "false")] {
        let Some(dir) = page("checked", &html(on, aria)) else { return };
        let name = ["Around it", "Tied to it", "A switch", "Named elsewhere", "Home-made"];
        let all = |state: bool| -> String {
            name.iter().map(|n| format!("  - assert_visible: {{ text: {n}, checked: {state}, timeout: 1s }}\n")).collect()
        };
        let write = |steps: &str| {
            std::fs::write(dir.join("flows/c.yaml"), format!("name: C\ncontinue_on_failure: true\nsteps:\n  - launch\n{steps}")).unwrap()
        };
        write(&all(on == "checked"));
        let (code, text) = graphene(&dir, &["run", "flows/c.yaml", "-d", "chrome"]);
        assert_eq!(code, 0, "{on}: {text}");
        write(&all(on != "checked"));
        let (code, text) = graphene(&dir, &["run", "flows/c.yaml", "-d", "chrome"]);
        assert_eq!((code, text.matches('✗').count()), (1, name.len()), "{on}: {text}");
    }
}

/// Scrolling goes on while a list loads more, and into a list that scrolls by itself inside the page.
#[test]
fn scrolling_goes_on_while_a_list_loads_more_and_into_a_list_within() {
    let Some(dir) = page("endless", "") else { return };
    let address = serve(|path| {
        match path {
        "/more" => ("ok".into(), 1400),
        // (One that keeps only the rows in view, as long lists do.)
        "/within" => (
            format!(
                "{PAGE}<style>#v{{height:220px;overflow:auto}}#rows{{position:relative;height:4800px}}#rows p{{position:absolute;margin:0}}</style>
                 <title>Files</title><h1>Files</h1><div id=v><div id=rows></div></div><p>The end</p><script>
                 const draw = () => {{ rows.innerHTML = ''; const f = Math.floor(v.scrollTop / 40);
                   for (let i = f; i < Math.min(120, f + 7); i++) rows.innerHTML += `<p style=top:${{i * 40}}px>File number ${{i + 1}}</p>` }};
                 v.onscroll = draw; draw()</script>"
            ),
            0,
        ),
        _ => (
            format!(
                "{PAGE}<title>Feed</title><h1>Feed</h1><div id=rows></div><script>let k = 0, busy;
                 const put = () => {{ for (let i = 0; i < 40; i++) rows.append(Object.assign(document.createElement('p'), {{ textContent: 'Story number ' + ++k }})); busy = false }};
                 put(); onscroll = () => {{ if (!busy && k < 120 && innerHeight + scrollY > document.body.scrollHeight - 60) {{ busy = true; fetch('/more').then(put) }} }}</script>"
            ),
            0,
        ),
    }
    });
    for device in ["chrome", "chrome-phone"] {
        for (page, row) in [("/", "Story number 113"), ("/within", "File number 63")] {
            let (code, text) =
                steps(&dir, device, &(address.clone() + page), &format!("  - scroll_to: {row}\n  - assert_visible: {row}\n"));
            assert_eq!(code, 0, "{device} {page}: {text}");
        }
    }
    // The end of a list is the end.
    let (code, text) = steps(&dir, "chrome", &(address + "/within"), "  - scroll_to: File number 999\n");
    assert!(code == 1 && text.contains("never appeared"), "{text}");
}

/// A misspelled key would be a check of something else, or of nothing.
#[test]
fn a_misspelled_key_stops_the_test_before_it_starts() {
    let Some(dir) = page("keys", "<title>Shop</title><h1>Shop</h1><p>Lamp</p>") else { return };
    let run = |steps: &str| {
        std::fs::write(dir.join("flows/k.yaml"), format!("name: K\nsteps:\n  - launch\n{steps}")).unwrap();
        graphene(&dir, &["run", "flows/k.yaml", "-d", "chrome"])
    };
    let (code, text) = run("  - assert_visible: { txt: Unicorn }\n");
    assert!(code == 2 && text.contains("did you mean `text`?"), "{text}");
    let (code, text) = run("  - assert_visible: { any: Unicorn, timeout: 1s }\n");
    assert_eq!(code, 1, "{text}");
    let (code, text) = run("  - assert_visible: { any: Lamp }\n");
    assert_eq!(code, 0, "{text}");
}

/// An AI tool whose app was not running fixes that and starts again: no session holds the browser meanwhile.
#[test]
fn a_session_that_could_not_open_the_app_leaves_nothing_behind() {
    use std::io::{BufRead, Write};
    let Some(dir) = page("mcp-start", "") else { return };
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    cmd.arg("mcp").current_dir(&dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    let mut child = cmd.stderr(std::process::Stdio::null()).spawn().unwrap();
    let (mut to, from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (tx, answers) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(from).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let mut call = |id: u32, tool: &str, args: serde_json::Value| {
        let ask = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        writeln!(to, "{ask}").unwrap();
        answers.recv_timeout(Duration::from_secs(60)).expect("an answer")
    };
    let start = |address: &str| serde_json::json!({"app": address, "device": "chrome", "name": "try"});
    let said = call(1, "graphene_start", start(&format!("http://127.0.0.1:{port}")));
    assert!(said.contains("nothing answers at") && said.contains("No session was started"), "{said}");
    let said = call(2, "graphene_finish", serde_json::json!({}));
    assert!(said.contains("no active session"), "{said}");
    let address = serve(|_| (format!("{PAGE}<title>Shop</title><h1>Shop</h1><button>Pay</button>"), 0));
    let said = call(3, "graphene_start", start(&address));
    assert!(said.contains("Session started") && said.contains("Pay"), "{said}");
    let said = call(4, "graphene_finish", serde_json::json!({}));
    assert!(said.contains("Status: passed"), "{said}");
    drop(to);
    let _ = child.wait();
}

/// The browser goes in the middle of a test, as when the computer runs out of memory: that is no bug of the app. The test
/// begins again in a new browser, and when that goes too, it could not be run.
#[cfg(unix)]
#[test]
fn a_browser_that_goes_is_no_bug_of_the_app() {
    let Some(dir) = page("browser-gone", "<title>Shop</title><h1>Shop</h1><button style=padding:14px>Pay</button>") else { return };
    let test = "name: Slow\nsteps:\n  - launch\n  - assert_visible: Shop\n  - wait: 4s\n  - tap: Pay\n";
    std::fs::write(dir.join("flows/slow.yaml"), test).unwrap();
    // Ends the browsers that this graphene started, `times` of them, each while the test waits in its third step.
    let run = |times: usize| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
        cmd.args(["run", "flows/slow.yaml", "-d", "chrome"]).current_dir(&dir);
        let mut child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let me = child.id().to_string();
        let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let streams: [Box<dyn std::io::Read + Send>; 2] = [Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
        let readers = streams.map(|stream| {
            let said = said.clone();
            std::thread::spawn(move || {
                for line in std::io::BufRead::lines(std::io::BufReader::new(stream)).map_while(Result::ok) {
                    *said.lock().unwrap() += &(line + "\n");
                }
            })
        });
        let mut ended = 0;
        let code = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code().unwrap_or(-1);
            }
            if ended < times && said.lock().unwrap().matches(". Wait ").count() > ended {
                let list = Command::new("ps").args(["-axo", "pid=,ppid=,args="]).output().unwrap();
                let list = String::from_utf8_lossy(&list.stdout).to_string();
                let mine = list.lines().find_map(|l| {
                    let mut w = l.split_whitespace();
                    let (pid, parent) = (w.next()?, w.next()?);
                    (parent == me && l.contains("--user-data-dir=") && !l.contains("--type=")).then_some(pid)
                });
                let _ = Command::new("kill").args(["-9", mine.expect("a browser runs")]).status();
                ended += 1;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        readers.into_iter().for_each(|r| r.join().unwrap());
        let text = said.lock().unwrap().clone();
        (code, text)
    };
    let (code, text) = run(1);
    assert!(code == 0 && text.contains("the test begins again"), "{text}");
    let steps = newest_run(&dir)["steps"].as_array().unwrap().len();
    assert_eq!(steps, 4, "{text}");
    let (code, text) = run(2);
    let run = newest_run(&dir);
    assert!(code == 2 && text.contains("the browser was closed"), "{code}: {text}");
    assert_eq!(run["findings"].as_array().unwrap().len(), 0, "{text}");
}
