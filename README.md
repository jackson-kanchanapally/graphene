# graphine

**Lightweight, AI-native testing for Android & iOS apps.** Describe a scenario in plain English, run YAML test cases, or let graphine explore the app on its own. You get screenshot evidence for every step, issues triaged as *client* (with a ready-to-paste fix prompt) or *backend* (with the exact request/response logs), a `findings.md`, and a PDF report in your own format.

One ~5 MB Rust binary. No on-device agent, no runtime, no telemetry. Works with every AI coding harness through MCP, and from plain shell scripts and CI.

```text
$ graphine test "open the app, enter 'qa@example.com' into Email, tap Login and verify 'Welcome' is shown" --pdf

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
| **Android + iOS** | Android through `adb` (emulators and devices). iOS simulators through `simctl` plus [`idb`](https://fbidb.io) for UI, physical iPhones through `idb` |
| **Finds** | Crashes and ANRs (with stack traces), failed assertions, API failures (5xx, 4xx, timeouts, invalid JSON, slow calls), UI problems (`null`/placeholder text, visible errors, overlapping or cut-off elements, blank screens), accessibility gaps (unlabelled controls, small touch targets) |
| **Triage** | Each issue is labelled `client` or `backend`. A UI symptom caused by a failing call is linked to that call |
| **Client issues** | Get a fix prompt with the repro steps, stack trace, element and likely source files, ready for Claude Code, Codex and others |
| **Backend issues** | Highlighted for the API team with `request.http`, `response.http`, `curl.sh` and `exchange.json` (secrets redacted) |
| **Evidence** | An annotated screenshot for every step (the tapped element is boxed) |
| **Reports** | `findings.md` and `findings.json` per run, plus a PDF per feature whose sections, fields, branding and text come from config |
| **AI harnesses** | MCP server for Claude Code, Codex, OpenCode, Antigravity, Gemini CLI, Cursor and more. A CLI with `--json` and an AGENTS.md section for pi and other agents without MCP |
| **Fast** | Smart waits (no fixed sleeps), screen-settle detection, cached hierarchy reads, screenshots encoded in the background |

## Install

```sh
# from source (Rust 1.85+)
cargo install --git https://github.com/<org>/graphine     # or: cargo install --path .
```
Prebuilt binaries for macOS, Linux and Windows are attached to each [release](../../releases).

**Device tooling** (install what you need):
- Android: [platform-tools](https://developer.android.com/tools/releases/platform-tools) (`adb`)
- iOS simulators: Xcode. For UI automation also install idb: `brew tap facebook/fb && brew install idb-companion && pip3 install fb-idb`

Run `graphine doctor` to check everything.

## Quick start

```sh
cd your-app-repo
graphine init            # graphine.yaml (app ids auto-detected), examples, AI-harness wiring
graphine smoke           # launch + health check
graphine test "tap 'Sign in', enter 'qa@x.com' into Email, enter 'secret' into Password, tap Continue and verify 'Home' is shown"
graphine run graphine/flows --pdf --feature Authentication
graphine explore --focus checkout --minutes 5
```

Each run writes a folder under `test-findings/`:

```
test-findings/20261208-184024-login/
├── findings.md            # the issue list (open this first)
├── findings.json
├── run.json               # full run data (used to rebuild reports)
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
graphine test "Open the app fresh. Tap 'Shop', scroll down to 'Running shoes' and tap it. Tap 'Add to cart' and verify 'Added' is shown."
graphine run graphine/scenarios/checkout.md        # .md/.txt files work too
```
Clear instructions (tap, enter/type into, verify … is shown or not shown, scroll to, swipe, wait, go back, open link, check the API returns 200 …) compile straight into steps. That path is deterministic, takes milliseconds and needs no LLM.

Vaguer steps ("complete onboarding with any valid details") need interpretation:
- **From an AI harness** (recommended): the harness's own model drives those steps through MCP. No API key is needed.
- **Standalone**: graphine's built-in agent drives them. Set it up with `ant auth login` (or `ANTHROPIC_API_KEY`). Any OpenAI-compatible endpoint, including local models, also works through `ai.provider: openai` and `ai.base_url`.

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
`graphine explore` fingerprints each screen and taps every untried control, focus keywords first. It fills inputs, backtracks using the routes it has learned, relaunches after crashes and never touches dangerous controls (log out, delete, pay… configurable). Every action is checked like any other step.

## Using it from AI harnesses

`graphine init` writes the config for every supported harness in your repo:

| Harness | Wiring |
|---|---|
| Claude Code | `.mcp.json` + skill `.claude/skills/graphine/SKILL.md` |
| Codex | `.codex/config.toml` + `AGENTS.md` |
| OpenCode | `opencode.json` + `AGENTS.md` |
| Gemini CLI | `.gemini/settings.json` |
| Cursor | `.cursor/mcp.json` |
| Antigravity | `graphine init --harness antigravity` (global `~/.gemini/antigravity/mcp_config.json`) |
| pi & other CLI agents | `AGENTS.md` → `graphine … --json` |

Any other MCP client works too: `{"command": "graphine", "args": ["mcp"]}`.

Then just ask: *"Test the checkout flow with graphine on the Android emulator, report issues and give me the PDF."*

MCP tools: `graphine_start`, `graphine_screen` (numbered elements plus screenshot), `graphine_act`, `graphine_assert`, `graphine_report_issue`, `graphine_network`, `graphine_test_scenario`, `graphine_run_flow`, `graphine_explore`, `graphine_finish`, `graphine_report`, `graphine_devices`. Prompts: `test_feature`, `explore_app`. See [docs/integrations.md](docs/integrations.md).

## API capture: client vs backend

| Mode | Setup | Captures |
|---|---|---|
| `logcat` (Android default) | Enable OkHttp `HttpLoggingInterceptor` (`Level.BODY`) in debug builds | Requests, responses and bodies from OkHttp/Retrofit apps |
| `proxy` | `graphine ca --install` and trust user CAs in the debug build (see [docs/network.md](docs/network.md)) | All HTTP(S) traffic with full bodies, any platform |

Triage rules (excerpt):

| Status | Owner |
|---|---|
| 5xx, timeouts, invalid JSON, HTML instead of JSON, 429, slow responses | backend |
| 400/422 validation errors, 405, malformed URLs (`/users/null`), missing auth header, TLS or cleartext policy errors | client |
| A UI error message or failed step while a backend call failed | backend, linked to that call |

Sensitive headers (`authorization`, `cookie`, …) are redacted in every saved log.

## PDF reports

The PDF layout comes from `report.pdf` in `graphine.yaml`:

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
To build a PDF for one feature of an earlier run: `graphine report test-findings/<run> --feature Checkout`.

## Docs
- [Configuration reference](docs/configuration.md)
- [Flow steps](docs/flows.md)
- [AI harness integration](docs/integrations.md)
- [Network capture & triage](docs/network.md)
- [Architecture & adding a platform](docs/architecture.md)

## Contributing
Issues and PRs are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Good first areas: more scenario phrasings, more UI checks, new platform drivers (the `Device` trait), and new report sections.

## License
[MIT](LICENSE)
