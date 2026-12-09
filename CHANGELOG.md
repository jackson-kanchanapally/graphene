# Changelog

All notable changes are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [SemVer](https://semver.org/).

## [Unreleased]
### Added
- Fast runs with the AI only before and after them: the AI writes flows, graphene runs them with no AI, and the AI analyses one file afterwards.
  - `setup:` in a flow (`setup: logged-in`) names a setup flow (`graphene/setup/logged-in.yaml`) that runs once per run. graphene saves the app's data after it and puts it back before each flow that names it, so a login or onboarding is not repeated in every flow. The setup flow's last check is verified after each restore; the setup runs again when it fails (an expired session). Works on iOS simulators and Android debug builds (`run-as`); elsewhere the setup steps run before each flow. `flows.setup_dir` sets where setup flows live.
  - `graphene run <folder> --split` shares the flows between every booted device (or those named with `-d`), runs them in parallel and combines the results into one run folder. `graphene_run_suite` does the same from an AI harness in one call.
    - The devices take flows from a shared queue as they come free, so a slow device or a long flow does not hold up the rest.
    - The longest flows go first, by how long they took in earlier runs (by step count for a flow that has not run yet), so no device is left with one long flow at the end.
    - A flow that fails runs once more, on another device when one is free. If it passes there, it is reported as flaky (in the summary, `--json` `flaky`, `devices.md` and `analysis.md`) and its failure does not count against the run. `flows.retry` turns this off.
    - The split run is one result: flow names are not prefixed with the device, the status covers the whole suite, and it is compared with the last split run of the same suite. The same screen issue seen on two devices is one finding that names both.
  - A flow step whose element cannot be found (even by healing) no longer holds up anything: the flow stops, the run goes on, and the step is listed in the summary, the `--json` output (`stuck`) and `analysis.md` with the elements that were on screen, to repair afterwards.
  - `analysis.md` in every run folder: findings grouped by root cause (the same failing endpoint, a UI error caused by an API failure, the same kind of check on several elements), new versus already in the last run, flows to repair, failed steps, one screenshot per screen to look over, and the command that re-runs only what failed. `graphene_finish` and `--json` point to it.
  - The screen map: `graphene explore` (also `graphene map`) saves every screen it reached, the way there from launch and its elements to `graphene/map.json` and `graphene/map.md`, merged run after run, for writing flows without driving the app.
  - `graphene_test_scenario` runs the clear steps before the first unclear one itself and hands over only the rest, with the current screen.
  - `GRAPHENE_PROFILE=1` prints how long each part of each step took (action, settle, checks).
- What changed since the last run: UI and accessibility findings match by title whatever flow reached the screen first, so a different flow order does not show the same issue as new and fixed. Every run is compared with the previous run of the same test (same name, app and platform; the same device when there is one). `changes.md` / `changes.json`, the run summary, `graphene_finish` and the PDF list new issues (marked 🆕 regression) and fixed ones, steps that now fail or pass, screens whose controls changed, a slower launch, slower steps and API calls, memory growth, and API calls that are new, gone, or whose status or response shape changed. Each run saves `api.json` for this. `graphene compare [run] [--against run]` compares any two runs.
- `network:` steps (flows and `graphene_act`): `offline`, `slow`/`3g`, `2g`, `{ latency, kbps }`, `{ fail: "/path", status: 503 }` and `online`. Through the proxy, graphene closes connections, delays and throttles responses, or answers matching requests itself; injected responses are never reported as backend issues. Android without the proxy turns Wi-Fi and data off for `offline`.
- `device:` steps and `--variants`: dark mode, text size (smallest to largest) and landscape (Android), put back at the end of the run. `graphene run … --variants dark,large-text,landscape` runs everything once per setting, with the variant in each flow's name.
- Security checks (`checks.security`): secrets typed during the run, JWTs, bearer tokens, keys, `password=` pairs and valid card numbers in the app's own logs (Android logcat for the app's processes; iOS simulator unified log and console), plain HTTP to non-local hosts, secrets in URLs, and Android screens with a PIN or password field that do not set `FLAG_SECURE`.
- Performance checks: memory per launch (Android `dumpsys meminfo`, iOS simulator RSS), memory growth over a run (`checks.memory_growth_mb`) and slow screens (`checks.slow_screen_ms`).
- Several devices at once: `-d "iPhone 17,Pixel 9"` or `-d all` on `run`, `test`, `smoke` and `explore` runs each device in parallel and writes one combined run folder with `devices.md` (issues on every device versus only some), `findings.md`, `junit.xml` and, with `--pdf`, one report.
- `junit.xml` in every run folder for CI.
- `graphene publish github|jira|slack` (and `--publish` on runs, `graphene_publish` over MCP): findings as GitHub issues (via `gh`) or Jira issues, deduplicated across runs by a stable id (a finding seen again comments on its open issue), and a run summary to a Slack webhook. `--dry-run` shows what would be sent. Settings under `integrations`; tokens from the environment or the Keychain.
- `graphene verify GF-xxx` and `graphene_verify`: replays the flow that found an issue, on the same device and setting, and marks the finding verified, still present or not reached in `findings.md`. `/graphene fix GF-xxx` now fixes, rebuilds, and verifies.
- `graphene setup-capture`: one command to capture iOS simulator API calls. After it, every run on that simulator captures through graphene's proxy with no other settings. Only simulator connections are captured (other Mac apps pass straight through), and the Mac's proxy settings are saved and restored exactly, by a watchdog if graphene is killed, or by the next graphene command after a power loss. `graphene doctor` reports both.
- Record and replay: every session an AI drives over MCP, and every plain-English scenario, is saved as a flow in `graphene/flows/<feature>.yaml` when it finishes. Tapped elements are saved by stable selectors (id and text, or text, or a relative point), typed variables as `${VAR}` (never their values), and replays start from a fresh app launch. Replays need no AI. `flows.record` turns it off.
- Self-healing flows: when a replayed step's element is gone, graphene finds it by the step's other attributes or a close text match, uses it, and rewrites that step in the flow file (with a comment). When it cannot, `graphene_run_flow` asks the driving AI to redo that one step with `graphene_act`, updates the step from it, and continues with `from_step`. `flows.heal` turns it off.
- `/graphene <verb> "<what>"` in every harness: `test`, `explore`, `run`, `bug`, `pdf`, `findings`, `fix`, `devices`, `help`.
- `graphene pdf` (alias of `report`): defaults to the newest run (for `--feature`, the newest that tested it), and renders Markdown documents such as release notes with `--doc`, `--title` and `--sections`. The `graphene_report` MCP tool takes the same options.
- `graphene init` adds a `/graphene` shortcut for each harness: Gemini CLI, OpenCode and Cursor commands, and a shared `.agents/skills/graphene` skill for Antigravity (`/graphene`) and Codex (`$graphene`).
- `keypad` step (flows and `graphene_act`): taps each key on an on-screen keypad, including secure PIN pads that hide their keys from accessibility.
- Text recognition fallback (macOS Vision): when a text selector is not in the accessibility tree, graphene looks for the text in a screenshot. Missing digits of a standard phone keypad are placed from its grid. `GRAPHENE_OCR=0` turns it off.
- Secrets: `${VAR}` in `graphene_act` text is read from graphene's environment or, on macOS, the Keychain (service `graphene`, account `VAR`; works without restarting the harness), and text from variables named like PIN, PASSWORD, OTP or TOKEN, `keypad` steps and inputs with `secret: true` are masked in step names, findings and reports.

- graphene explains every failed API call: it reads the response body for the server's message and code (JSON, HTML error pages, plain text), finds the request fields the error names and shows what the app sent for them, and adds header hints (`WWW-Authenticate`, `Retry-After`). This goes into the finding ("Why it failed", and the title), `api/GF-xxx/why.txt` and `graphene_network`, and refines client/backend triage. Success responses whose body reports a failure (`success: false`, `status: "FAILURE"`, `errors: [...]`) are now findings too.

### Changed
- Stopping the app no longer waits for the home screen to settle or runs UI checks on it (about 1.3 s faster per `stop` on iOS, and no findings about the home screen).
- iOS: the macOS system proxy is no longer switched on and off blindly: the previous settings (servers, ports, state and bypass list) are restored exactly, on the active network service.
- Labels that wrap over several lines match their one-line text in selectors and recorded flows.
- Body fields named like secrets (`pin`, `password`, `otp`, `cvv`, `token`, …) are masked in saved request/response logs, `curl.sh` and `exchange.json`.
- Android runs are about 3x faster (a 4-step sample scenario: 11.9 s to 3.6 s, same findings). Screen reads go through a small helper that graphene pushes to the device (`/data/local/tmp`) and keeps connected to UiAutomation for the whole session: ~0.05 s a read instead of ~2.5 s for `uiautomator dump`, which starts a new process and waits a second for the UI to go idle every time. Slow reads also no longer inflate the measured launch time (false "slow app launch" findings). Falls back to `uiautomator dump` automatically; `GRAPHENE_HIERARCHY_SERVER=0` turns it off. The helper's source is in `src/device/android-helper/`.
- iOS runs are about 4x faster (an 11-step sample flow: 30 s to 7.5 s, same findings):
  - idb commands run in one long-lived Python process instead of a new `idb` process each time (~0.05 s instead of ~0.25 s a command). Falls back to the `idb` CLI automatically; `GRAPHENE_IDB_SERVER=0` turns it off.
  - Screen reads use one idb call (graphene passed `--nested=false`, which idb rejects, so every read ran twice).
  - Screenshots use idb (twice as fast as `simctl io screenshot`, same pixels).
  - The "app still running" check after each step uses the app's process id (milliseconds) instead of `launchctl` in the simulator (~0.8 s).
  - Starting a session skips the ~5 s physical-iPhone lookup when a simulator matches.
  - A step reuses the screen the previous step settled on instead of reading it again.
- Settling waits until the screen has been unchanged, positions included, for `timeouts.stable_ms` (default 500 ms), so a screen caught mid-transition no longer produces false "cut off" and "overlap" findings. Ticking timers and clocks do not count as changes. Once the screen has reacted to the action and no element sticks out past a side edge (a transition in progress), 30% of `stable_ms` is enough, and `timeouts.poll_ms` now defaults to 50 ms: together about 40% faster steps on iOS (a 9-step sample flow: 10.7 s to 5.5-5.7 s, same findings).
- MCP: screenshots go to the model as 1024 px JPEGs (~50 KB instead of 150-350 KB of PNG, and fewer image tokens), and `graphene_screen` / `graphene_act` reuse the screenshot the step just took while the screen is unchanged. On Android, `graphene_screen` went from 2.7 s to ~20 ms and `graphene_act` from 6.8 s to ~0.9 s.

- Screenshots are taken only when a step fails or graphene finds an issue (new default `evidence.screenshots: on_issue`; `on_failure` still works as its old name). `--screenshots every-step` (CLI) or `screenshots: "every_step"` (`graphene_start`) takes one for every step when you want them. Over MCP, `graphene_act` and `graphene_screen` return a screenshot only when the step failed or found an issue, or with `screenshot: true`, so the model handles fewer images.

### Fixed
- `graphene_act` with a `${VAR}` that is not set now stops with a message naming the variable and how to provide it, instead of recording a failed step ("no keys to enter").
- Text selectors match labels that wrap onto two lines: `tap: "Add to cart"` finds a button whose label is `Add to\ncart`. Line breaks and repeated spaces count as one space, and recorded flows save such labels on one line.
- iOS on Apple Silicon: graphene points idb at `idb_companion` in `/opt/homebrew/bin` (idb only looks in `/usr/local/bin`), and `doctor` checks for the companion as well as the client.

## [0.1.0] - 2026-12-08
### Added
- Android driver (adb) and iOS driver (simctl + idb).
- YAML flows, plain-English scenarios (rule compiler + optional AI agent), autonomous exploration and smoke tests.
- Screenshot evidence with annotations; UI, accessibility, crash/ANR, assertion and API checks.
- Client/backend triage, fix prompts for client issues, request/response logs and curl repro for backend issues.
- `findings.md` / `findings.json`, and a config-driven PDF report.
- MCP server; `graphene init` wiring for Claude Code, Codex, OpenCode, Gemini CLI, Cursor, Antigravity and AGENTS.md.
- API capture through the built-in HTTPS proxy or OkHttp logcat.
