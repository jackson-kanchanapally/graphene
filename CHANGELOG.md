# Changelog

All notable changes are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [SemVer](https://semver.org/).

## [Unreleased]
### Added
- Record and replay: every session an AI drives over MCP, and every plain-English scenario, is saved as a flow in `graphine/flows/<feature>.yaml` when it finishes. Tapped elements are saved by stable selectors (id and text, or text, or a relative point), typed variables as `${VAR}` (never their values), and replays start from a fresh app launch. Replays need no AI. `flows.record` turns it off.
- Self-healing flows: when a replayed step's element is gone, graphine finds it by the step's other attributes or a close text match, uses it, and rewrites that step in the flow file (with a comment). When it cannot, `graphine_run_flow` asks the driving AI to redo that one step with `graphine_act`, updates the step from it, and continues with `from_step`. `flows.heal` turns it off.
- `/graphine <verb> "<what>"` in every harness: `test`, `explore`, `run`, `bug`, `pdf`, `findings`, `fix`, `devices`, `help`.
- `graphine pdf` (alias of `report`): defaults to the newest run (for `--feature`, the newest that tested it), and renders Markdown documents such as release notes with `--doc`, `--title` and `--sections`. The `graphine_report` MCP tool takes the same options.
- `graphine init` adds a `/graphine` shortcut for each harness: Gemini CLI, OpenCode and Cursor commands, and a shared `.agents/skills/graphine` skill for Antigravity (`/graphine`) and Codex (`$graphine`).
- `keypad` step (flows and `graphine_act`): taps each key on an on-screen keypad, including secure PIN pads that hide their keys from accessibility.
- Text recognition fallback (macOS Vision): when a text selector is not in the accessibility tree, graphine looks for the text in a screenshot. Missing digits of a standard phone keypad are placed from its grid. `GRAPHINE_OCR=0` turns it off.
- Secrets: `${VAR}` in `graphine_act` text is read from graphine's environment or, on macOS, the Keychain (service `graphine`, account `VAR`; works without restarting the harness), and text from variables named like PIN, PASSWORD, OTP or TOKEN, `keypad` steps and inputs with `secret: true` are masked in step names, findings and reports.

- graphine explains every failed API call: it reads the response body for the server's message and code (JSON, HTML error pages, plain text), finds the request fields the error names and shows what the app sent for them, and adds header hints (`WWW-Authenticate`, `Retry-After`). This goes into the finding ("Why it failed", and the title), `api/GF-xxx/why.txt` and `graphine_network`, and refines client/backend triage. Success responses whose body reports a failure (`success: false`, `status: "FAILURE"`, `errors: [...]`) are now findings too.

### Changed
- Body fields named like secrets (`pin`, `password`, `otp`, `cvv`, `token`, …) are masked in saved request/response logs, `curl.sh` and `exchange.json`.
- Android runs are about 3x faster (a 4-step sample scenario: 11.9 s to 3.6 s, same findings). Screen reads go through a small helper that graphine pushes to the device (`/data/local/tmp`) and keeps connected to UiAutomation for the whole session: ~0.05 s a read instead of ~2.5 s for `uiautomator dump`, which starts a new process and waits a second for the UI to go idle every time. Slow reads also no longer inflate the measured launch time (false "slow app launch" findings). Falls back to `uiautomator dump` automatically; `GRAPHINE_HIERARCHY_SERVER=0` turns it off. The helper's source is in `src/device/android-helper/`.
- iOS runs are about 4x faster (an 11-step sample flow: 30 s to 7.5 s, same findings):
  - idb commands run in one long-lived Python process instead of a new `idb` process each time (~0.05 s instead of ~0.25 s a command). Falls back to the `idb` CLI automatically; `GRAPHINE_IDB_SERVER=0` turns it off.
  - Screen reads use one idb call (graphine passed `--nested=false`, which idb rejects, so every read ran twice).
  - Screenshots use idb (twice as fast as `simctl io screenshot`, same pixels).
  - The "app still running" check after each step uses the app's process id (milliseconds) instead of `launchctl` in the simulator (~0.8 s).
  - Starting a session skips the ~5 s physical-iPhone lookup when a simulator matches.
  - A step reuses the screen the previous step settled on instead of reading it again.
- Settling waits until the screen has been unchanged, positions included, for `timeouts.stable_ms` (default 500 ms), so a screen caught mid-transition no longer produces false "cut off" and "overlap" findings. Ticking timers and clocks do not count as changes. Once the screen has reacted to the action and no element sticks out past a side edge (a transition in progress), 30% of `stable_ms` is enough, and `timeouts.poll_ms` now defaults to 50 ms: together about 40% faster steps on iOS (a 9-step sample flow: 10.7 s to 5.5-5.7 s, same findings).
- MCP: screenshots go to the model as 1024 px JPEGs (~50 KB instead of 150-350 KB of PNG, and fewer image tokens), and `graphine_screen` / `graphine_act` reuse the screenshot the step just took while the screen is unchanged. On Android, `graphine_screen` went from 2.7 s to ~20 ms and `graphine_act` from 6.8 s to ~0.9 s.

- Screenshots are taken only when a step fails or graphine finds an issue (new default `evidence.screenshots: on_issue`; `on_failure` still works as its old name). `--screenshots every-step` (CLI) or `screenshots: "every_step"` (`graphine_start`) takes one for every step when you want them. Over MCP, `graphine_act` and `graphine_screen` return a screenshot only when the step failed or found an issue, or with `screenshot: true`, so the model handles fewer images.

### Fixed
- `graphine_act` with a `${VAR}` that is not set now stops with a message naming the variable and how to provide it, instead of recording a failed step ("no keys to enter").
- Text selectors match labels that wrap onto two lines: `tap: "Add to cart"` finds a button whose label is `Add to\ncart`. Line breaks and repeated spaces count as one space, and recorded flows save such labels on one line.
- iOS on Apple Silicon: graphine points idb at `idb_companion` in `/opt/homebrew/bin` (idb only looks in `/usr/local/bin`), and `doctor` checks for the companion as well as the client.

## [0.1.0] - 2026-12-08
### Added
- Android driver (adb) and iOS driver (simctl + idb).
- YAML flows, plain-English scenarios (rule compiler + optional AI agent), autonomous exploration and smoke tests.
- Screenshot evidence with annotations; UI, accessibility, crash/ANR, assertion and API checks.
- Client/backend triage, fix prompts for client issues, request/response logs and curl repro for backend issues.
- `findings.md` / `findings.json`, and a config-driven PDF report.
- MCP server; `graphine init` wiring for Claude Code, Codex, OpenCode, Gemini CLI, Cursor, Antigravity and AGENTS.md.
- API capture through the built-in HTTPS proxy or OkHttp logcat.
