<div align="center">

# graphene

**Test your Android and iOS app by describing it. Get back the bugs, the proof, and the fix.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)
![Android](https://img.shields.io/badge/Android-adb-3DDC84.svg)
![iOS](https://img.shields.io/badge/iOS-simctl%20%2B%20idb-black.svg)
![MCP](https://img.shields.io/badge/MCP-ready-8A2BE2.svg)

</div>

```text
$ graphene test "open the app, enter 'qa@example.com' into Email, tap Login and verify 'Welcome' is shown"

    1. Launch app
    2. Type "qa@example.com" into "Email"
    3. Tap "Login"
       ⚑ GF-001 [high|backend] Server error 500: GET /v1/feed
       ⚑ GF-002 [high|client]  Placeholder/unbound value rendered: "Welcome, null"
    4. Verify "Welcome" is visible

❌ FAILED — 4 steps, 2 findings (3.1s)
  GF-001 high  BACKEND  Server error 500: GET /v1/feed          → logs: api/GF-001/request.http
  GF-002 high  client   Placeholder/unbound value rendered…    → fix prompt: graphene results GF-002

results:  graphene-results.xlsx
```

graphene drives your app on an emulator, simulator or phone, and checks every step for crashes, broken API calls, UI glitches and accessibility gaps. Each issue comes with a screenshot and is sorted into **client** issues, which get a ready-to-paste fix prompt, and **backend** issues, which get the exact request and response.

One ~6 MB Rust binary. Nothing to install on the device. No telemetry.

## Why it's different

- 🗣️ **Plain English in, test out.** Clear steps compile straight to actions, with no LLM involved.
- 🎥 **Record once, replay forever.** Every session becomes a YAML flow that replays without AI and fixes itself when a button is renamed.
- 🧭 **No test cases? It explores.** It taps through every screen and maps the app as it goes.
- ⚡ **The AI works before and after the run, not during it.** The run itself goes at device speed.
- 🔀 **Client or backend, decided for you.** A "Something went wrong" on screen is traced back to the 500 that caused it.
- 🤖 **Works with your coding agent.** Claude Code, Codex, Cursor, Gemini CLI, OpenCode, Antigravity, or anything that speaks MCP.

## Install

```sh
cargo install --git https://github.com/jackson-kanchanapally/graphene
```

Then add the device tooling you need:

- **Android** (macOS, Linux or Windows): [platform-tools](https://developer.android.com/tools/releases/platform-tools) (`adb`). graphene finds it on PATH or in the Android SDK (`ANDROID_HOME`, or where Android Studio installs it on each OS).
- **iOS** (macOS only, as Xcode is): Xcode, plus [idb](https://fbidb.io): `brew tap facebook/fb && brew install idb-companion && pipx install fb-idb`. Reading text that is not in the accessibility tree (secure PIN pads) uses macOS's own text recognition.

`graphene doctor` checks everything. Once a version is tagged, prebuilt binaries for macOS, Linux and Windows appear under [Releases](../../releases).

## 60-second start

```sh
cd your-app-repo
graphene init        # config with your app ids detected, example flows, AI wiring
graphene smoke       # launch and health check
graphene test "tap 'Sign in', enter 'qa@x.com' into Email and verify 'Home' is shown"
graphene explore     # no test cases at all
```

From your coding agent:

```text
/graphene test "the checkout flow on iOS"
/graphene fix GF-002
/graphene pdf "test report for Checkout"
```

## Four ways to test

**Say it.** Plain English, as a command or a `.md` file:

```sh
graphene test "Open the app fresh. Tap 'Shop', scroll to 'Running shoes' and tap it. Tap 'Add to cart' and verify 'Added' is shown."
```

**Write it.** YAML flows, replayed the same way every time:

```yaml
name: Add to cart
setup: logged-in            # log in once per run, not once per flow
steps:
  - tap: "Shop"
  - tap: "Add to cart"
  - assert_visible: "Added"
  - expect_api: { url_contains: /cart, status: 200 }
```

**Bring it.** Already have [Maestro](https://maestro.dev) flows? `graphene run .maestro/` runs them unchanged, with graphene's checks and evidence on top ([what is supported](docs/compatible-flows.md)).

**Skip it.** `graphene explore` taps through the app on its own, staying away from log out, delete and pay. It also leaves you a screen map (`.graphene/map.md`) to write flows from.

## Built for speed

An AI that taps through an app one step at a time spends most of its time waiting for the model. graphene keeps the model out of the run:

| | Who | What happens |
|---|---|---|
| **1. Plan** | AI | Writes flows from your code and the screen map, with no device needed |
| **2. Run** | graphene | `graphene run .graphene/flows --split` shares the flows between every booted device, logs in once per device, and keeps going past broken steps |
| **3. Analyse** | AI | Gets the run's analysis in one read from `graphene_finish` (or `graphene results`): issues grouped by root cause, what's new since the last run, flows to repair, and what to re-run. Then it evaluates the run one test case at a time from each test case's result file |

## What you get

All results go into **one Excel workbook**, `graphene-results.xlsx` in your project folder, laid out like a hand-written test-case sheet (bold header row, borders, wrapped text, filters) and rebuilt after every run. It sits in plain view but stays out of git: graphene lists it in the clone's `.git/info/exclude` (local, never committed), so your `.gitignore` is not changed.

| Sheet | One row per | Columns |
|---|---|---|
| **Test Cases** | test case (flow or scenario), with its latest result | Test Case ID · Module · Scenario · Pre-Condition · Test Steps · Expected Result · Priority · Status (Pass, Fail, Flaky, Blocked) · Actual Result · **Evidence** (the screenshot, in the cell) · Defects · Executed On · Device · Earlier Results |
| **Defects** | issue, once however many runs found it | Defect ID · Test Case ID · Summary · Severity · Status (open, new, fixed and verified, still there after a fix, not seen in the latest run) · Times Seen · Owner (client or backend) · Details · Steps to Reproduce · Fix Prompt · API Call · Evidence (screenshot) · API Logs |
| **Runs** | run | status, device, test cases passed and failed, defects, new and fixed since the last run |
| **Run History** | test case run | every execution, so you can see when a test case started failing |
| **Changes** | change since the last run | new and fixed defects, broken steps, changed screens, slower calls, changed API responses |

Flows fill the test-case columns with `id`, `precondition`, `expected` and `priority` (all optional). Without them, graphene numbers test cases per module (`CO_001` for Checkout) and takes the expected results from the flow's checks. Passing flows save a screenshot of the screen they end on, so every test case has evidence. Screenshots show in the Evidence cells (on Run History, for the newest 100 rows; older rows link to them), and a click on one opens the full-size file.

Everything else is in the hidden `.graphene/` folder, which git ignores:

```
graphene-results.xlsx                  ← open this
.graphene/
├── test-cases.json                    ← the ids graphene gave test cases
└── runs/20261208-184024-checkout/
    ├── screenshots/                   ← the tapped element boxed on every failure
    ├── api/GF-001/                    ← backend issues: request, response, curl.sh
    ├── flows/01-checkout.json         ← one result file per test case, for an AI to evaluate
    ├── run.json                       ← the run's data (comparisons, PDF, verify)
    ├── junit.xml                      ← for CI
    └── report-checkout.pdf            ← with --pdf, branded your way
```

Your AI agent gets the same results from graphene's tools: `graphene_finish` returns the analysis, `graphene results GF-002` (MCP: `graphene_results`) gives one issue with its fix prompt, and `graphene results --flow 3` (MCP: `graphene_results {flow}`) gives one test case's result file.

Each result file (`flows/NN-<test case>.json` in the run folder) says what the Test Cases sheet says about one test case, and everything behind it, so an AI can judge a run it did not drive: status and the Actual Result first, then the failed step with the elements on screen, every step (time, screen, error, screenshot), its issues with evidence and API logs, the API calls it made, and the steps to repair. Paths are absolute. PINs and passwords stay masked. `report.markdown: true` brings back the per-run Markdown files of earlier versions.

Exit codes: `0` passed · `1` issues found · `2` setup error.

Everything graphene writes stays in the hidden `.graphene/` folder: the workbook, runs, recorded flows, the screen map and its config. The folder ignores itself in git, so your project tree and `git status` stay clean. To share recorded flows with your team, run `git add -f .graphene/flows` once.

## What it catches

| | |
|---|---|
| **Crashes** | Crashes and ANRs with stack traces, and the app quietly dying |
| **API** | 5xx, 4xx, timeouts, bad JSON, slow calls, plus *why* each one failed, read from the response |
| **UI** | `null` and placeholder text, visible errors, overlapping or cut-off views, blank screens, endless spinners, buttons that do nothing |
| **Accessibility** | Unlabelled controls and small touch targets |
| **Conditions** | Offline, slow 3G, injected server errors, dark mode, largest text, landscape |
| **Security** | Secrets and card numbers in logs, plain HTTP, tokens in URLs |
| **Regressions** | New issues, steps that now fail, slower screens, API responses that changed shape |

Then send the results where your team works: GitHub or Jira issues, a Slack summary, and `graphene verify GF-003` to confirm a fix.

## Docs

[Flow steps](docs/flows.md) · [Maestro flows](docs/compatible-flows.md) · [Configuration](docs/configuration.md) · [AI harnesses, CI & team tools](docs/integrations.md) · [Network capture & triage](docs/network.md) · [Architecture](docs/architecture.md)

## Contributing

PRs welcome, see [CONTRIBUTING.md](CONTRIBUTING.md). Good first areas: more plain-English phrasings, more UI checks, new report sections, or a new platform (implement the `Device` trait).

## License

[MIT](LICENSE)
