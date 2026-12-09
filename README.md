# graphene

**Lightweight, AI-native testing for Android & iOS apps.** Describe a scenario in plain English, run YAML test cases, or let graphene explore the app on its own. You get screenshot evidence for every failure, issues triaged as *client* (with a ready-to-paste fix prompt) or *backend* (with the exact request/response logs), a `findings.md`, and a PDF report in your own format.

One ~5 MB Rust binary. No test app to install on the device, no runtime, no telemetry. Works with every AI coding harness through MCP, and from plain shell scripts and CI.

```text
$ graphene test "open the app, enter 'qa@example.com' into Email, tap Login and verify 'Welcome' is shown" --pdf

    1. Launch app
    2. Type "qa@example.com" into "Email"
    3. Tap "Login"
       ⚑ GF-001 [high|backend] Server error 500: GET /v1/feed
       ⚑ GF-002 [high|client]  Placeholder/unbound value rendered: "Welcome, null"
       ⚑ GF-003 [medium|backend] Error message shown: "Feed failed to load"
    4. Verify "Welcome" is visible

❌ FAILED — 4 steps, 3 findings (3.1s)
  GF-001 high    BACKEND  Server error 500: GET /v1/feed           → logs: api/GF-001/request.http
  GF-002 high    client   Placeholder/unbound value rendered…     → fix prompt: fix-prompts/GF-002.md
  GF-003 medium  BACKEND  Error message shown: "Feed failed…"     → logs: api/GF-001/request.http
```

## Features

| | |
|---|---|
| **Three ways to test** | Plain-English scenarios · YAML flows (test cases) · autonomous exploration (no test cases) |
| **Record once, replay forever** | Every session an AI (or a plain-English scenario) drives is saved as a flow in `graphene/flows/`. Replays need no AI, run the same steps every time, and heal themselves when a button is renamed or moved |
| **Android + iOS** | Android through `adb` (emulators and devices). iOS simulators through `simctl` plus [`idb`](https://fbidb.io) for UI, physical iPhones through `idb` |
| **Finds** | Crashes and ANRs (with stack traces), failed assertions, API failures (5xx, 4xx, timeouts, invalid JSON, slow calls), UI problems (`null`/placeholder text, visible errors, overlapping or cut-off elements, blank screens), accessibility gaps (unlabelled controls, small touch targets) |
| **Triage** | Each issue is labelled `client` or `backend`. A UI symptom caused by a failing call is linked to that call |
| **Client issues** | Get a fix prompt with the repro steps, stack trace, element and likely source files, ready for Claude Code, Codex and others |
| **Backend issues** | Highlighted for the API team with `request.http`, `response.http`, `curl.sh` and `exchange.json` (secrets redacted) |
| **Evidence** | An annotated screenshot for every failed step and finding (the tapped element is boxed); every step with `--screenshots every-step` |
| **Reports** | `findings.md` and `findings.json` per run, plus a PDF per feature whose sections, fields, branding and text come from config |
| **AI harnesses** | MCP server for Claude Code, Codex, OpenCode, Antigravity, Gemini CLI, Cursor and more. A CLI with `--json` and an AGENTS.md section for pi and other agents without MCP |
| **What changed since the last build** | Every run is compared with the previous run of the same test: new issues (marked 🆕 regression), fixed issues, steps that now fail, screens that look different, slower launch, steps and API calls, and API responses whose shape changed. `changes.md` per run, `graphene compare` for any two runs |
| **Checks no screenshot can show** | Network: offline, slow 3G/2G and injected server errors (`network:` steps). Device settings: dark mode, largest text, landscape (`device:` steps, or `--variants dark,large-text` to run everything once per setting). Security: secrets and card numbers in app logs, plain HTTP, tokens in URLs, sensitive Android screens not hidden in the app switcher. Performance: launch time, slow screens, memory growth |
| **Many devices at once** | `-d "iPhone 17,Pixel 9"` (or `-d all`) runs on each device in parallel and writes one combined report: issues on every device versus only some |
| **Results where the team works** | GitHub and Jira issues (deduplicated across runs), a Slack summary, `junit.xml` in every run for CI, and `graphene verify GF-003` (`/graphene fix GF-003`) to re-test a fix and mark the issue verified |
| **Fast** | Runs need no AI: the AI plans before and analyses after. Log in once per run (`setup:`), split a suite between devices (`--split`), and never stop for a broken step. Smart waits, screen-settle detection, screenshots encoded in the background |

## Install

```sh
# from source (Rust 1.85+)
cargo install --git https://github.com/<org>/graphene     # or: cargo install --path .
```
Prebuilt binaries for macOS, Linux and Windows are attached to each [release](../../releases).

**Device tooling** (install what you need):
- Android: [platform-tools](https://developer.android.com/tools/releases/platform-tools) (`adb`)
- iOS simulators: Xcode. For UI automation also install idb: `brew tap facebook/fb && brew install idb-companion && pipx install fb-idb` (newer Homebrew may first ask you to run `brew trust --formula facebook/fb/idb-companion`)

Run `graphene doctor` to check everything.

## Quick start

```sh
cd your-app-repo
graphene init            # graphene.yaml (app ids auto-detected), examples, AI-harness wiring
graphene smoke           # launch + health check
graphene test "tap 'Sign in', enter 'qa@x.com' into Email, enter 'secret' into Password, tap Continue and verify 'Home' is shown"
graphene run graphene/flows --pdf --feature Authentication
graphene explore --focus checkout --minutes 5
graphene run graphene/flows --variants dark,large-text   # once per device setting
graphene run graphene/flows --split                      # share the flows between every booted device
graphene smoke -d "iPhone 17,emulator-5554"              # several devices, one report
graphene verify GF-003                                   # after a fix: re-test and mark it verified
graphene publish github slack                            # issues for the team, summary to Slack
```

Each run writes a folder under `test-findings/`:

```
test-findings/20261208-184024-login/
├── findings.md            # the issue list (open this first)
├── analysis.md            # for the AI after the run: root causes, new vs known, flows to repair, what to re-run
├── findings.json
├── run.json               # full run data (used to rebuild reports)
├── changes.md             # what changed since the previous run of the same test
├── junit.xml              # for CI test reporting
├── api.json               # every API call: endpoint, status, time, response shape
├── report-login.pdf       # with --pdf
├── screenshots/001-launch-app.jpg …
├── fix-prompts/GF-002.md  # client issues: paste into your coding agent
└── api/GF-001/            # backend issues: hand to the API team
    ├── request.http
    ├── response.http
    ├── curl.sh
    └── exchange.json
```

Exit codes: `0` passed · `1` issues found · `2` tool or setup error.

## The three modes

### 1. Plain-English scenarios
```sh
graphene test "Open the app fresh. Tap 'Shop', scroll down to 'Running shoes' and tap it. Tap 'Add to cart' and verify 'Added' is shown."
graphene run graphene/scenarios/checkout.md        # .md/.txt files work too
```
Clear instructions (tap, enter/type into, verify … is shown or not shown, scroll to, swipe, wait, go back, open link, check the API returns 200 …) compile straight into steps. That path is deterministic, takes milliseconds and needs no LLM.

Vaguer steps ("complete onboarding with any valid details") need interpretation:
- **From an AI harness** (recommended): the harness's own model drives those steps through MCP. No API key is needed.
- **Standalone**: graphene's built-in agent drives them. Set it up with `ant auth login` (or `ANTHROPIC_API_KEY`). Any OpenAI-compatible endpoint, including local models, also works through `ai.provider: openai` and `ai.base_url`.

### 2. Flows (test cases)
```yaml
name: Login — happy path
feature: Authentication
env: { EMAIL: qa@example.com }
steps:
  - launch: { clear_state: true }
  - tap: "Sign in"                       # text, content-description or id
  - input: { into: { id: email }, text: "${EMAIL}" }
  - input: { into: "Password", text: "${TEST_PASSWORD}" }
  - tap: "Continue"
  - wait_for: { text: "Home", timeout: 15s }
  - expect_api: { url_contains: /auth/login, status: 200 }
  - assert_not_visible: "Something went wrong"
  - scroll_to: "Settings"
  - check_ui
```
All steps are listed in [docs/flows.md](docs/flows.md).

### 3. Exploration (no test cases)
`graphene explore` fingerprints each screen and taps every untried control, focus keywords first. It fills inputs, backtracks using the routes it has learned, relaunches after crashes and never touches dangerous controls (log out, delete, pay… configurable). Every action is checked like any other step.

Each exploration also updates the screen map, `graphene/map.md`: every screen it reached, the way there from launch, and its buttons, fields and texts with their ids. `graphene map` is the same command.

## Fast: AI before and after the run, not during it

An AI that drives the app one step at a time spends most of the run waiting for the model. graphene splits the work so the run itself needs no AI:

1. **Plan** (AI, no device): the AI writes YAML flows from the app's code and `graphene/map.md`, with shared login or onboarding steps in a setup flow (`setup: logged-in`).
2. **Run** (no AI): `graphene run graphene/flows --split` splits the flows between every booted device and runs them in parallel. Each device logs in once and restores that state before each flow. A step whose element is gone is noted and skipped, and the run goes on.
3. **Analyse** (AI, one read): every run writes `analysis.md`: findings grouped by root cause, new versus already known, flows to repair with the elements that were on screen, screens to look over, and the command that re-runs only what failed.

```sh
graphene map --minutes 5                      # once: the screen map the flows are written from
graphene run graphene/flows --split --json    # every booted emulator and simulator, in parallel
```

More devices make it faster: start more emulators of the same image with `emulator -avd <name> -read-only`, or clone a simulator with `xcrun simctl clone <device> <name>` and boot it. From an AI harness, `graphene_run_suite` does step 2 in one call. Set `GRAPHENE_PROFILE=1` to print how long each part of each step takes.

## Using it from AI harnesses

`graphene init` writes the config for every supported harness in your repo:

| Harness | Wiring | Shortcut |
|---|---|---|
| Claude Code | `.mcp.json` + skill `.claude/skills/graphene/SKILL.md` | `/graphene` |
| Codex | `.codex/config.toml` + `AGENTS.md` + skill `.agents/skills/graphene/SKILL.md` | `$graphene` |
| OpenCode | `opencode.json` + `AGENTS.md` + command `.opencode/commands/graphene.md` | `/graphene` |
| Gemini CLI | `.gemini/settings.json` + command `.gemini/commands/graphene.toml` | `/graphene` |
| Cursor | `.cursor/mcp.json` + command `.cursor/commands/graphene.md` | `/graphene` |
| Antigravity | `graphene init --harness antigravity`: global MCP config for the app and CLI + global skill `~/.gemini/config/skills/graphene/SKILL.md` | `/graphene` |
| pi & other CLI agents | `AGENTS.md` → `graphene … --json` | |

Any other MCP client works too: `{"command": "graphene", "args": ["mcp"]}`.

Then use `/graphene` (`$graphene` in Codex) with a verb and what it applies to:

```text
/graphene test "the checkout flow in the iOS app"
/graphene test "tap Sign in, enter qa@x.com into Email and verify Welcome is shown"
/graphene explore "checkout"
/graphene bug "the Pay button does nothing on Android"
/graphene pdf "test report for Checkout"
/graphene pdf "release notes for Checkout"
/graphene findings
/graphene fix "GF-002"
/graphene compare
/graphene publish github
/graphene help
```

`pdf` builds from the newest run that tested the feature. A test report uses the `report.pdf` layout; any other document (release notes, a QA sign-off, a bug list for the API team) is written by your agent from the findings and rendered in the same branded PDF, followed by the test status and known issues. Plain requests work too: *"Test the checkout flow with graphene on the Android emulator, report issues and give me the PDF."*

MCP tools: `graphene_start`, `graphene_screen` (numbered elements, screenshot on request), `graphene_act`, `graphene_assert`, `graphene_report_issue`, `graphene_network`, `graphene_test_scenario`, `graphene_run_flow`, `graphene_run_suite`, `graphene_explore`, `graphene_finish`, `graphene_report`, `graphene_verify`, `graphene_publish`, `graphene_devices`. Prompts: `test_feature`, `explore_app`. See [docs/integrations.md](docs/integrations.md).

## API capture: client vs backend

| Mode | Setup | Captures |
|---|---|---|
| `logcat` (Android default) | Enable OkHttp `HttpLoggingInterceptor` (`Level.BODY`) in debug builds | Requests, responses and bodies from OkHttp/Retrofit apps |
| `proxy` | Android: `graphene ca --install -p android` and trust user CAs in the debug build. iOS simulators: `graphene setup-capture` once (see [docs/network.md](docs/network.md)) | All HTTP(S) traffic with full bodies, any platform |

On iOS simulators, capture turns on by itself after `graphene setup-capture`. Only simulator traffic goes through graphene; other Mac apps are passed straight through, and the Mac's proxy settings are put back when the run ends, even if graphene is killed.

Triage rules (excerpt):

| Status | Owner |
|---|---|
| 5xx, timeouts, invalid JSON, HTML instead of JSON, 429, slow responses | backend |
| 400/422 validation errors, 405, malformed URLs (`/users/null`), missing auth header, TLS or cleartext policy errors | client |
| A UI error message or failed step while a backend call failed | backend, linked to that call |
| A success status whose body reports a failure (`success: false`, `status: "FAILURE"`, `errors: [...]`) | from the server's message |

graphene reads the bodies of every failed call and says why it failed: the server's message and code, and the request fields involved with what the app sent ("The request did not include deliveryAddress"). See [docs/network.md](docs/network.md#why-it-failed).

Sensitive headers (`authorization`, `cookie`, …) and body fields named like secrets (`pin`, `password`, `otp`, `token`, …) are redacted in every saved log.

## PDF reports

The PDF layout comes from `report.pdf` in `graphene.yaml`:

```yaml
report:
  pdf:
    title: "{{feature}} — Test Report"
    company: Acme Inc.
    logo: assets/logo.png
    primary_color: "#4F46E5"
    sections: [cover, summary, environment, custom, test_steps, findings, backend_issues, fix_prompts, screenshots, sign_off]
    finding_fields: [description, steps, evidence, backend, fix_prompt]
    step_screenshots: true
    custom_sections:
      - { title: Scope, body: "Functional and API verification of {{feature}}." }
    sign_off: [Tested by, Reviewed by, Date]
```
To build a PDF for a feature from the newest run that tested it: `graphene pdf --feature Checkout` (or `graphene report test-findings/<run> --feature Checkout` for a given run).

Any Markdown document can be rendered the same way, e.g. release notes: `graphene pdf --feature Checkout --doc release-notes.md`. Its `# Title` becomes the PDF title and each `## Section` a section; by default the run's summary and known issues follow it (`--sections cover,custom` for the document alone).

## Docs
- [Configuration reference](docs/configuration.md)
- [Flow steps](docs/flows.md)
- [AI harnesses, CI and team tools](docs/integrations.md)
- [Network capture & triage](docs/network.md)
- [Architecture & adding a platform](docs/architecture.md)

## Contributing
Issues and PRs are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Good first areas: more scenario phrasings, more UI checks, new platform drivers (the `Device` trait), and new report sections.

## License
[MIT](LICENSE)
