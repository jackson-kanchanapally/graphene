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

To try changes against a real app, the quickest is the example shop: `cd examples/web && cargo run -- run all`. For phones, start an emulator or simulator and run `graphene doctor`, then `graphene smoke`.

graphene must work for every app. Do not tune a check, a word list or a default to one app or one kind of business, and keep names and data of private apps out of code, tests and examples.

## Where things live

| Area | File |
|---|---|
| CLI | `src/main.rs` |
| Device drivers (`Device` trait) | `src/device/` |
| Web driver | `src/device/web.rs`, `web.js` (reads the page), `cdp.rs` (DevTools protocol) |
| Device helpers | `src/device/android-helper/` (rebuild `graphene-hierarchy.jar` with its `build.sh` after changing the Java), `src/device/idb_server.py`, `src/device/ocr.swift` |
| Step execution, evidence, triage | `src/session.rs` |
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
- **False positives are bugs.** A new check needs a test proving it doesn't fire on ordinary screens.
- Keep CLI output short. Detail belongs in `findings.md`.
- Commit messages: imperative mood, with a short "why" in the body.

## Reporting issues

Please include `graphene --version`, `graphene doctor` output, the platform/OS version and, where possible, the run's `run.json` (check it for sensitive data first).

## Code of conduct

This project follows the [Code of Conduct](CODE_OF_CONDUCT.md).
