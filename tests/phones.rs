//! graphene against a real app on a simulator and an emulator, on your own computer:
//!
//!     GRAPHENE_TEST_PHONES=ios,android cargo test --test phones -- --nocapture --test-threads=1
//!
//! `ios` is the newest iOS that is installed, `ios-26-5` a certain one, `android` the first virtual device. The tests
//! make a simulator of their own and delete it, and start an emulator that forgets everything: devices that are in use
//! are left alone. Without the variable they are skipped, as starting a phone takes minutes and a few gigabytes.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// What the variable asks for, of one kind of phone.
fn wanted(kind: &str) -> Vec<String> {
    let all = std::env::var("GRAPHENE_TEST_PHONES").unwrap_or_default();
    let of: Vec<String> = all.split(',').map(str::trim).filter(|p| p.starts_with(kind)).map(str::to_string).collect();
    if of.is_empty() {
        eprintln!("skipped: GRAPHENE_TEST_PHONES does not name {kind}");
    }
    of
}

fn said(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    let (text, err) = (String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string());
    if out.status.success() { Ok(text) } else { Err(text + &err) }
}

fn simctl(args: &[&str]) -> Result<String, String> {
    said(Command::new("xcrun").arg("simctl").args(args))
}

/// A phone of the tests' own, which goes when the test ends, however it ends.
struct Phone {
    id: String,
    emulator: Option<(Child, PathBuf)>,
}

impl Phone {
    fn iphone(which: &str) -> Phone {
        let mut args = vec!["create", "graphene test", "com.apple.CoreSimulator.SimDeviceType.iPhone-16"];
        let runtime = which.strip_prefix("ios-").map(|v| format!("com.apple.CoreSimulator.SimRuntime.iOS-{v}"));
        args.extend(runtime.as_deref());
        let id = simctl(&args).unwrap_or_else(|e| panic!("no simulator for `{which}`: {e}")).trim().to_string();
        let phone = Phone { id, emulator: None };
        phone.boot();
        phone
    }

    fn boot(&self) {
        let _ = simctl(&["boot", &self.id]);
        simctl(&["bootstatus", &self.id]).expect("the simulator starts");
    }

    fn android() -> Phone {
        let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].iter().find_map(std::env::var_os).map(PathBuf::from);
        let home = PathBuf::from(std::env::var_os("HOME").expect("a home folder"));
        let sdk = sdk.unwrap_or_else(|| home.join(if cfg!(target_os = "macos") { "Library/Android/sdk" } else { "Android/Sdk" }));
        let (emulator, adb) = (sdk.join("emulator/emulator"), sdk.join("platform-tools/adb"));
        let list = said(Command::new(&emulator).arg("-list-avds")).expect("the Android emulator is installed");
        let avd = list.lines().find(|l| !l.contains(' ') && !l.is_empty()).expect("a virtual device: make one in Android Studio");
        // (A port of its own, and a copy of the device that is thrown away: another emulator may be running.)
        let quiet = ["-port", "5582", "-read-only", "-no-snapshot", "-no-window", "-no-audio", "-no-boot-anim"];
        let mut cmd = Command::new(&emulator);
        let child = cmd.args(["-avd", avd]).args(quiet).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let phone = Phone { id: "emulator-5582".into(), emulator: Some((child, adb.clone())) };
        let until = Instant::now() + Duration::from_secs(240);
        let ready = || said(Command::new(&adb).args(["-s", "emulator-5582", "shell", "getprop sys.boot_completed; pm path android"]));
        while !ready().is_ok_and(|t| t.starts_with('1') && t.contains("package:")) {
            assert!(Instant::now() < until, "the emulator did not start within 4 minutes");
            std::thread::sleep(Duration::from_secs(2));
        }
        phone
    }

    /// Switched off in the middle of things, as by somebody who closes its window.
    fn switch_off(&mut self) {
        match &mut self.emulator {
            None => {
                let _ = simctl(&["shutdown", &self.id]);
            }
            Some((child, adb)) => {
                let _ = said(Command::new(adb).args(["-s", &self.id, "emu", "kill"]));
                let until = Instant::now() + Duration::from_secs(20);
                while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(200));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        self.switch_off();
        if self.emulator.is_none() {
            let _ = simctl(&["delete", &self.id]);
        }
    }
}

/// The example shop in a folder of its own, built for this phone.
fn shop(kind: &str) -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/phone");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("phone-{kind}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::copy(from.join("graphene.yaml"), dir.join("graphene.yaml")).unwrap();
    for f in std::fs::read_dir(from.join("flows")).unwrap().flatten() {
        std::fs::copy(f.path(), dir.join("flows").join(f.file_name())).unwrap();
    }
    said(Command::new("sh").arg(from.join("build.sh")).arg(kind).arg(dir.join("build"))).unwrap_or_else(|e| panic!("the shop: {e}"));
    dir
}

struct Run {
    code: i32,
    text: String,
    json: serde_json::Value,
}

impl Run {
    /// Title and owner of what was found, but for the minor things.
    fn found(&self) -> Vec<String> {
        let all = self.json["findings"].as_array().cloned().unwrap_or_default();
        let serious = all.iter().filter(|f| f["severity"] == "critical" || f["severity"] == "high");
        serious.map(|f| format!("{} ({})", f["title"].as_str().unwrap_or(""), f["owner"].as_str().unwrap_or(""))).collect()
    }
}

fn graphene(dir: &Path, phone: &Phone, args: &[&str]) -> Run {
    let begun = Instant::now();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    cmd.arg("run").args(args).args(["-d", &phone.id]).current_dir(dir).stdin(Stdio::null());
    let out = cmd.output().expect("graphene runs");
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let newest = std::fs::read_dir(dir.join(".graphene/runs")).into_iter().flatten().flatten().map(|d| d.path()).max();
    let json = newest.and_then(|d| std::fs::read_to_string(d.join("run.json")).ok()).unwrap_or_default();
    let code = out.status.code().unwrap_or(-1);
    eprintln!("  {:>5.1}s  exit {code}  graphene run {}", begun.elapsed().as_secs_f64(), args.join(" "));
    Run { code, text, json: serde_json::from_str(&json).unwrap_or_default() }
}

/// Writes a test beside the others, to be run by its path.
fn write(dir: &Path, name: &str, steps: &str) -> String {
    std::fs::create_dir_all(dir.join("more")).unwrap();
    std::fs::write(dir.join(format!("more/{name}.yaml")), format!("name: {name}\ncontinue_on_failure: true\nsteps:\n{steps}")).unwrap();
    format!("more/{name}.yaml")
}

fn everything(kind: &str, mut phone: Phone) {
    let dir = shop(kind);

    // What works passes, and nothing serious is said about it.
    let good = graphene(&dir, &phone, &["all", "--install"]);
    assert_eq!((good.code, good.found()), (0, vec![]), "{}", good.text);

    // Checks of what is not so: not one of them passes.
    let wrong = [
        "assert_visible: { text: Unicorn, timeout: 1s }",
        "assert_not_visible: { text: Products, timeout: 1s }",
        "assert_visible: { text: Coffee mug, says: $13, timeout: 1s }",
        "tap: { text: Buy now, next_to: Coffee mug }",
        "scroll_to: { target: Unicorn, max: 6 }",
        "tap: Settings",
        "assert_visible: { text: Email me offers, checked: true, timeout: 1s }",
        "assert_not_visible: { text: Offers are off, timeout: 1s }",
        "assert_visible: { text: Offers are on, timeout: 1s }",
        "tap: Cart (0)",
        "assert_visible: { text: Place order, enabled: true, timeout: 1s }",
        "assert_visible: { text: Total $64, timeout: 1s }",
        "tap: { text: Place order }",
    ];
    let steps: String = ["launch: { clear_state: true }"].iter().chain(&wrong).map(|s| format!("  - {s}\n")).collect();
    let run = graphene(&dir, &phone, &[&write(&dir, "wrong", &steps)]);
    let passed: Vec<&str> =
        run.json["steps"].as_array().unwrap().iter().filter(|s| s["status"] == "passed").filter_map(|s| s["action"].as_str()).collect();
    assert_eq!(passed, ["Launch app (fresh state)", "Tap \"Settings\"", "Tap \"Cart (0)\""], "{}", run.text);

    // Every planted bug is found, and is the app's.
    let bugs = [
        ("total", "Step failed: Verify \"Total $24\" is visible (client)"),
        ("null", "Placeholder/unbound value rendered: \"null\" (client)"),
        ("dead", "Step failed: Verify \"Add to the cart?\" is visible"),
        ("crash", if kind == "ios" { "App closed unexpectedly" } else { "Crash: IllegalStateException" }),
    ];
    for (bug, expected) in bugs {
        let to = match bug {
            "total" => {
                "  - tap: { text: Add, next_to: Coffee mug }\n  - tap: { text: Add, next_to: Coffee mug }\n  - tap: Cart (2)\n  - assert_visible: Total $24\n"
            }
            _ => "  - tap: Coffee mug\n  - tap: Buy now\n  - assert_visible: Add to the cart?\n",
        };
        let steps = format!("  - launch: {{ clear_state: true, arguments: {{ bug: \"{bug}\" }} }}\n{to}");
        let run = graphene(&dir, &phone, &[&write(&dir, bug, &steps)]);
        let found = run.found();
        // (iOS writes why an app crashed some time later, and the finding then says that.)
        let hit = found.iter().any(|f| f.starts_with(expected) || bug == "crash" && f.contains("rash"));
        assert!(run.code == 1 && hit, "{bug}: {found:?}\n{}", run.text);
    }

    // An app that is not there, and a phone that goes away, are no bugs of the app.
    let run = graphene(&dir, &phone, &["buy", "--app", "com.example.notthere"]);
    assert!(run.code == 2 && run.found().is_empty() && run.text.contains("nstalled"), "{:?}\n{}", run.found(), run.text);
    let slow = write(&dir, "gone", "  - launch\n  - wait: 12s\n  - assert_visible: Products\n  - tap: Settings\n");
    let run = std::thread::scope(|s| {
        let (id, emulator) = (phone.id.clone(), phone.emulator.as_ref().map(|(_, adb)| adb.clone()));
        s.spawn(move || {
            std::thread::sleep(Duration::from_secs(9));
            match emulator {
                None => simctl(&["shutdown", &id]),
                Some(adb) => said(Command::new(adb).args(["-s", &id, "emu", "kill"])),
            }
        });
        graphene(&dir, &phone, &[&slow])
    });
    assert!(run.code == 2 && run.found().is_empty(), "{:?}\n{}", run.found(), run.text);
    phone.switch_off();
}

#[test]
fn the_shop_on_an_iphone() {
    for which in wanted("ios") {
        eprintln!("{which}");
        everything("ios", Phone::iphone(&which));
    }
}

#[test]
fn the_shop_on_an_android_phone() {
    for _ in wanted("android") {
        everything("android", Phone::android());
    }
}
