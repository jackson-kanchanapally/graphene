# Contributing to graphene

Thanks for helping! graphene aims to stay **small, fast and dependency-light**. Please keep that in mind when proposing changes.

## Development

```sh
cargo build
cargo test                      # runs without any device; the example web shop is tested when a browser is installed
cargo clippy --all-targets -- -D warnings
cargo fmt
```

Most logic is pure and unit-tested without a device: hierarchy parsing, selectors, UI checks, triage, the logcat parser, the proxy's HTTP handling, scenario compilation and the PDF writer. When you fix a bug, add a test next to the code (`#[cfg(test)] mod tests`).

Two suites say whether results can be trusted. Run them when you change how elements are found, how steps are done or what counts as an issue:

```sh
cargo test --test truth         # over a hundred right and wrong steps in real browsers, about two minutes
GRAPHENE_TEST_PHONES=ios,android cargo test --test phones -- --nocapture --test-threads=1
```

- **`tests/truth`**: each line of `steps.txt` is a step on `index.html` that must pass (`yes`) or must fail (`no`). For every wrong result somebody reports, add a line first and then fix it. `GRAPHENE_TEST_LINES=89,140` runs only these lines.
- **`tests/phones.rs`** builds the example app (`examples/phone`), runs it on a simulator of its own and on an emulator, and plants bugs that have to be found. It takes 5 to 10 minutes a phone, and is skipped unless you ask for it. `ios-26-5` chooses an iOS version.
- **`src/session/fake.rs`** is a phone made of plain data, for tests of a session without any device: an app that crashes, a phone that is switched off, a screen that comes late.

To try changes against a real app, the quickest is the example shop: `cd examples/web && cargo run -- run all`. For phones, start an emulator or simulator and run `graphene doctor`, then `graphene smoke`.

graphene must work for every app. Do not tune a check, a word list or a default to one app or one kind of business, and keep names and data of private apps out of code, tests and examples.

## Where things live

| Area | File |
|---|---|
| CLI | `src/main.rs` |
| Device drivers (`Device` trait) | `src/device/` |
| Web driver | `src/device/web.rs`, `web.js` (reads the page), `cdp.rs` (DevTools protocol) |
| Device helpers | `src/device/android-helper/` (rebuild `graphene-hierarchy.jar` with its `build.sh` after changing the Java), `src/device/idb_server.py`, `src/device/ocr.swift` |
| A session: steps, evidence, triage | `src/session/`: `mod.rs` (start, `perform`), `act.rs` (what each step does), `find.rs` (finding the element), `screen.rs` (reading the screen, waiting), `triage.rs` (crashes, API problems, findings), `pictures.rs`, `recording.rs` (saved flows, healing), `end.rs`, `run.rs` (`run.json`) |
| Flow format | `src/flow.rs` |
| Plain-English compiler | `src/scenario.rs` |
| Built-in AI agent | `src/agent.rs` |
| Exploration | `src/explore.rs` |
| What is not tested | `src/coverage.rs` |
| Rules and what is not confirmed | `src/rules.rs` |
| UI heuristics | `src/checks.rs` |
| Network capture & triage | `src/network/` |
| Findings, fix prompts, findings.md | `src/findings.rs` |
| PDF | `src/report/` |
| Terminal look and themes | `src/term.rs` |
| MCP server | `src/mcp.rs` |
| `graphene init` | `src/integrate.rs`, `integrations/` |

See [docs/architecture.md](docs/architecture.md) for the design and for how to add a platform.

## Guidelines

- **Dependencies:** justify every new crate in the PR. Prefer std and small crates, and avoid anything that needs a C toolchain.
- **No telemetry and no network calls** except the ones the user configures (API capture, the optional AI agent).
- **Never weaken redaction.** Saved logs must not leak credentials.
- **A test that passes and should not have is the worst bug there is.** When graphene is not sure, the step fails and says why; it never presses something similar instead.
- **False positives are bugs.** A new check needs a test proving it doesn't fire on ordinary screens.
- Keep CLI output short. Detail belongs in `findings.md`.
- Commit messages: imperative mood, with a short "why" in the body.

## Reporting issues

For a result that was wrong (a test that passed on a broken app, a false alarm), use the *Wrong result* form. [docs/try-it.md](docs/try-it.md) is a guide for trying graphene on your own app.

For anything else, please include `graphene --version`, `graphene doctor` output, the platform/OS version and, where possible, the run's `run.json` (check it for sensitive data first).

## Code of conduct

This project follows the [Code of Conduct](CODE_OF_CONDUCT.md).
