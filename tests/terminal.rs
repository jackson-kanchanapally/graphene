//! The themes from outside: what a program that reads graphene's output gets, and what a person's choice changes.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A project with one saved test, and a home of its own for the person's theme.
fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("terminal-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::write(dir.join("graphene.yaml"), "project: Shop\nflows:\n  dir: flows\n").unwrap();
    std::fs::write(dir.join("flows/cart.yaml"), "name: Add to the cart\nfeature: Cart\nsteps:\n  - launch\n").unwrap();
    dir
}

/// Its exit code, output and errors.
fn graphene(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphene"));
    for v in ["NO_COLOR", "GRAPHENE_COLOR", "GRAPHENE_THEME"] {
        cmd.env_remove(v);
    }
    cmd.args(args).current_dir(dir).env("GRAPHENE_HOME", dir.join("home")).env("TERM", "xterm-256color").env("COLORTERM", "truecolor");
    let out = cmd.envs(env.iter().copied()).output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (out.status.code().unwrap_or(-1), text(&out.stdout), text(&out.stderr))
}

const ALWAYS: (&str, &str) = ("GRAPHENE_COLOR", "always");

#[test]
fn what_a_program_reads_has_no_colour() {
    let dir = project("plain");
    let (code, out, _) = graphene(&dir, &["list"], &[]);
    assert_eq!(code, 0);
    assert!(out.starts_with("Saved tests:\n\n  cart  Add to the cart  [Cart]\n\nRun one:        graphene run <name>\n"), "{out}");
    let (code, out, err) = graphene(&dir, &["run", "wishlist"], &[]);
    assert!(code == 2 && out.is_empty() && err.starts_with("error: ") && !err.contains('\x1b'), "{err}");
    // Without a command a script gets the help, and is told that it is wrong.
    let (code, _, err) = graphene(&dir, &[], &[]);
    assert!(code == 2 && err.contains("Usage: graphene") && !err.contains('\x1b'), "{err}");
    // JSON stays JSON, also where colours are asked for.
    let (_, out, _) = graphene(&dir, &["rules", "--json"], &[ALWAYS]);
    assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok(), "{out}");
}

#[test]
fn a_theme_is_kept_for_the_person() {
    let dir = project("theme");
    let accent = |out: &str, codes: &str| out.contains(&format!("\x1b[{codes}mcart"));
    let list = |env: &[(&str, &str)]| graphene(&dir, &["list"], env).1;
    assert!(accent(&list(&[ALWAYS]), "38;2;74;130;196"), "{:?}", list(&[ALWAYS]));

    let (code, out, _) = graphene(&dir, &["theme", "midnight"], &[]);
    assert!(code == 0 && out.contains("The theme is now midnight"), "{out}");
    assert!(accent(&list(&[ALWAYS]), "38;2;138;180;248"));
    assert!(accent(&list(&[ALWAYS, ("GRAPHENE_THEME", "paper")]), "38;2;29;95;191"));
    assert!(accent(&list(&[ALWAYS, ("NO_COLOR", "1")]), "1"));

    let (code, _, err) = graphene(&dir, &["theme", "neon"], &[]);
    assert!(code == 2 && err.contains("there is no theme \"neon\": graphene, midnight"), "{err}");
    // A mistake in the file is said, and stops nothing.
    std::fs::write(dir.join("home/theme.yaml"), "colors:\n  accent: bluish\n").unwrap();
    let (code, out, err) = graphene(&dir, &["list"], &[]);
    assert!(code == 0 && out.contains("Add to the cart") && err.contains("\"bluish\" is no colour"), "{err}");
}

#[test]
fn a_saved_test_asked_for_as_steps_is_named() {
    let dir = project("hint");
    std::fs::write(dir.join("flows/check-cart.yaml"), "name: Look at the cart\nsteps:\n  - launch\n").unwrap();
    // (Before any device is looked for.)
    let (code, out, err) = graphene(&dir, &["test", "check cart'"], &[]);
    assert!(code == 2 && out.is_empty(), "{err}");
    assert!(
        err.starts_with("error: \"check cart\" is the name of a saved test, not steps. Run it with:\n  graphene run \"check cart\"\n"),
        "{err}"
    );
    // Without a terminal nobody is asked to choose.
    let (code, out, _) = graphene(&dir, &["run"], &[]);
    assert!(code == 2 && out.contains("Nothing was run: name what to run."), "{out}");
}
