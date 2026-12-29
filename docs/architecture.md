# Architecture

```
            ┌──────── CLI (main.rs) ────────┐      ┌──── MCP server (mcp.rs) ────┐
            │ test · run · explore · smoke  │      │  harness model drives steps │
            └──────────────┬────────────────┘      └──────────────┬──────────────┘
                           │                                      │
   scenario.rs (English→steps) · agent.rs (LLM loop) · flow.rs (YAML) · explore.rs (crawler)
                           │
                     session.rs  ← every action goes through Session::perform
       ┌───────────┬──────────┴──────┬──────────────┬──────────────┐
   device/*     checks.rs       network/*       evidence.rs     findings.rs
  (Device trait) (UI heuristics) (proxy, logcat,  (screenshots,   (triage, fix prompts,
                                   triage)         annotation)     run.json)
                                                                        │
                                                 workbook.rs (results.xlsx) · report/ (PDF)
```

Around a run:

| Module | Role |
|---|---|
| `compare.rs` | Compares a run with the previous run of the same test (findings by fingerprint, UI and accessibility ones by title alone; steps, screens, timings, API shapes) → `changes.json` |
| `security.rs` | Scans app logs and API traffic for secrets, card numbers, plain HTTP and secrets in URLs |
| `network/redact.rs` | Takes secrets and personal data (`network.redact_fields`) out of a call before it is saved or shown |
| `matrix.rs` | Runs one command on several devices as child processes and combines their runs; with `run --split`, combines them into one result (flaky flows, one compare for the whole suite) |
| `again.rs` | How each test went when it last ran, and what `graphene run --failed` runs |
| `menu.rs` | The menu of `graphene run` in a terminal |
| `term.rs` | The terminal's look: themes, painting a line by the sign it begins with, the row that moves while a step runs. `eprintln!` goes through it (`output.rs`). Only terminals get it: text is painted as it is written, never where it is made or kept |
| `mcp.rs` | The MCP server: sessions with ids, and tool calls on their own threads so agents on different devices run in parallel |
| `claim.rs` | Device claims shared by every graphene process (`~/.graphene/claims/`), so runs from different harnesses never drive the same device |
| `queue.rs` | The work queue of `run --split`: flows ordered longest first by earlier run times, taken by whichever device is free; a failed flow is queued once more for another device |
| `flowreport.rs` | One result file per test case of a run (`flows/NN-<test case>.json`), built from the same data as the workbook: status, steps, issues with evidence, API calls, steps to repair (`graphene results --flow`) |
| `analysis.rs` | The run's analysis for the AI: findings grouped by root cause, new vs known, flows to repair, what to re-run (returned by `graphene_finish`, `graphene_run_suite` and `graphene results`) |
| `workbook.rs` | The results workbook (`graphene-results.xlsx`: Test Cases, Defects, Runs, Run History, Changes), rebuilt from every run's `run.json` after each run; test-case ids it gives are kept in `.graphene/test-cases.json` |
| `xlsx.rs` | A small in-house `.xlsx` writer (zip of XML parts; text, numbers, links, a few styles) |
| `map.rs` | The screen map (`.graphene/map.json` and `map.md`) built by exploration: screens, elements, routes from launch |
| `publish.rs` | JUnit XML, GitHub (via `gh`) and Jira issues, Slack summaries |
| `coverage.rs` | What of a feature has no test: its list of flows, controls that were on screen and never used, buttons in the code that never appeared (`graphene coverage`, the end of a run, the PDF) |
| `rules.rs` | Where an expected result comes from: the rules in a feature's list, what people approved (`approved.json`) and the "not confirmed" label on results (`graphene rules`) |
| `device/web.rs` | Web apps: starts an installed browser with an empty profile and drives it over the DevTools protocol (`cdp.rs`, a small WebSocket client). `web.js` reads the page as the same elements a phone's screen gives |
| `verify.rs` | Replays the flow behind a finding and records whether it is fixed |
| `network/macproxy.rs` | Saves, sets and restores the Mac's proxy for iOS simulator capture, with a watchdog for crashes |

## `Session::perform`

For every action:
1. Execute it, waiting for elements with polling rather than fixed sleeps.
2. Wait until the hierarchy, positions included, has stopped changing (see `timeouts.stable_ms`, at most `settle_ms`). A web page is asked whether it is done (`Device::at_rest`), which ends the wait sooner; where it can't tell, the time decides.
3. Take a screenshot (annotated, encoded as JPEG on a background thread) if the step failed or `evidence.screenshots` is `every_step`; a step that gets a finding takes one then.
4. Poll captured API calls, triage them and record findings with logs.
5. Collect crash/ANR reports and check whether the app is still alive and in front.
6. Run UI checks once per distinct screen.
7. On failure, record a functional finding, attributed to the backend when an API failure explains it.
8. Record the screen's controls and the step's time (slow screens), and check sensitive screens (secure window flag).

`Session::finish` then samples memory, saves `api.json`, puts back every device setting the run changed, scans the app's logs and traffic (security), compares with the previous run, writes `run.json`, `changes.json` and `junit.xml`, and rebuilds the results workbook. With `report.markdown: true` it also writes the Markdown files of earlier versions.

Every mode (flows, scenarios, AI agent, explorer, MCP) shares this path, so behaviour and evidence are identical whichever way a test is driven.

## Adding a platform

Implement `device::Device` (hierarchy → `Vec<Element>`, screenshot → PNG, tap/swipe/text/keys, launch/stop, crash collection, proxy hooks; optionally memory, app logs, settings, offline mode and secure-window checks, which default to "not supported"), then:
- add a variant to `Platform`
- list its devices in `device::list_devices`
- construct it in `device::connect`

Element coordinates must use the same units as `tap()`. Return `screenshot_scale()` when screenshots use a different scale (as iOS points vs pixels do).

## Design constraints

- A single static binary with no runtime, and no test app to install on the device. On Android, graphene pushes a 4 KB helper to `/data/local/tmp` and runs it only during a session, for fast screen reads (`src/device/android-helper/`); everything else is plain `adb`. On iOS it uses `simctl` and idb.
- No telemetry, and no network calls except the ones the user configured.
- TLS uses `ring`, so no C toolchain is needed for most builds. The PDF and xlsx writers are in-house (standard fonts and JPEG images; inline strings and deflate from `miniz_oxide`).
