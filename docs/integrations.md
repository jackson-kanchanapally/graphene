# AI harnesses, CI and team tools

graphene integrates two ways:

1. **MCP server** (`graphene mcp`, stdio). The harness's model is the tester: it reads numbered screen elements (and screenshots when a step fails or it asks for one), acts, asserts and reports what it sees. graphene adds evidence, automatic crash/UI/API detection, triage, fix prompts, backend logs and reports. No extra API key is needed.
2. **CLI with `--json`** for agents without MCP (pi, shell-only agents, CI). `AGENTS.md` tells them how to use it.

`graphene init` sets up both. Use `--harness claude,codex,…` to pick, `--harness antigravity` for Antigravity's global config, or `--harness none` for no AI agent at all. A config file with comments or trailing commas is left as it is: `init` prints the entry to add to it.

## Slash command

`graphene init` also adds a `/graphene` shortcut, so you can type `/graphene test the checkout flow` instead of explaining graphene every time:

| Harness | File | Type |
|---|---|---|
| Claude Code | `.claude/skills/graphene/SKILL.md` | `/graphene …` |
| Gemini CLI | `.gemini/commands/graphene.toml` (the request fills `{{args}}`) | `/graphene …` |
| OpenCode | `.opencode/commands/graphene.md` (the request fills `$ARGUMENTS`) | `/graphene …` |
| Cursor | `.cursor/commands/graphene.md` | `/graphene …` |
| Antigravity (app and CLI) | `--harness antigravity` writes the global skill `~/.gemini/config/skills/graphene/SKILL.md` (works in every folder) and the project skill `.agents/skills/graphene/SKILL.md` | `/graphene …` |
| Codex | `.agents/skills/graphene/SKILL.md` | `$graphene …` (Codex runs skills with `$`; `/skills` lists them) |

Every harness gets the same instructions, from `integrations/SKILL.md`. Existing files are kept unless you pass `--force`. Restart the harness, or run `/commands reload` in Gemini CLI, to pick up a new command.

## Manual setup

Claude Code:
```sh
claude mcp add graphene -- graphene mcp          # or commit .mcp.json:
```
```json
{ "mcpServers": { "graphene": { "type": "stdio", "command": "graphene", "args": ["mcp"] } } }
```

Codex (`~/.codex/config.toml` or project `.codex/config.toml`):
```toml
[mcp_servers.graphene]
command = "graphene"
args = ["mcp"]
tool_timeout_sec = 1800   # exploration and long flows can take minutes
```

OpenCode (`opencode.json`):
```json
{ "$schema": "https://opencode.ai/config.json", "mcp": { "graphene": { "type": "local", "command": ["graphene", "mcp"], "enabled": true } } }
```

Gemini CLI (`.gemini/settings.json`), Cursor (`.cursor/mcp.json`), Antigravity (`~/.gemini/antigravity/mcp_config.json` for the app, `~/.gemini/config/mcp_config.json` for the CLI), Windsurf, VS Code, Zed and others use the same shape:
```json
{ "mcpServers": { "graphene": { "command": "graphene", "args": ["mcp"] } } }
```

pi and other CLI agents read `AGENTS.md` and call `graphene test|run|explore … --json`.

## GitHub action

`jackson-kanchanapally/graphene` installs graphene, runs your saved tests, writes the results on the job's page and keeps the reports as an artifact. No AI and no account.

```yaml
name: Tests
on: [push, pull_request]
jobs:
  web:
    runs-on: ubuntu-latest            # has Chrome
    steps:
      - uses: actions/checkout@v4
      - run: npm ci
      - uses: jackson-kanchanapally/graphene@main
        with:
          tests: |                    # default: all
            Checkout
            login
          options: -d chrome-phone --pdf
        env:
          TEST_PASSWORD: ${{ secrets.TEST_PASSWORD }}
```

| Input | Default | |
|---|---|---|
| `tests` | `all` | One per line: a test's name, a feature, a tag, files and folders. Empty: only install graphene |
| `options` | – | More options of `graphene run` |
| `working-directory` | `.` | The folder with graphene's config |
| `version` | newest | Such as `v0.2.0` |
| `artifact` | `graphene-results` | Name of the artifact. Empty: none |

For an Android app, start an emulator first, for example with [`reactivecircus/android-emulator-runner`](https://github.com/ReactiveCircus/android-emulator-runner), and run `graphene run all` in its script. For iOS, use a macOS runner, boot a simulator with `xcrun simctl boot` and install idb. The config and the tests must be in git: `git add -f .graphene/graphene.yaml .graphene/flows`.

## Tools

| Tool | Purpose |
|---|---|
| `graphene_devices` | List devices |
| `graphene_start` | Start a session (run folder, crash watch, API capture) and launch the app. Returns the session id and the first screen |
| `graphene_screen` | Numbered elements and new findings; a screenshot with `screenshot: true` |
| `graphene_act` | tap / long_press / type / scroll / scroll_to / swipe / back / home / enter / wait / launch / stop / open_link, plus `network` (`offline`, `3g`, `fail:/path:503`, `online`) and `device` (`dark`, `large-text`, `landscape`, `default`…) |
| `graphene_assert` | Visible or not visible, or an API call made with a given status |
| `graphene_report_issue` | Record a defect the model saw (client → fix prompt, backend → logs attached) |
| `graphene_network` | Recent (failed) API calls |
| `graphene_test_scenario` | Plain-English scenario. Clear steps run directly; from the first unclear one, the rest comes back as a plan for the model to drive, with the current screen |
| `graphene_run_flow` | YAML flows (path, folder or inline). Steps that cannot find their element are listed for repair and the run goes on |
| `graphene_run_suite` | A folder of flows split between every booted device and run in parallel, with no session and no AI. Returns the status and the run's analysis |
| `graphene_explore` | Autonomous exploration; updates the screen map `.graphene/map.md` |
| `graphene_finish` | Record findings and fix prompts, add the run to `graphene-results.xlsx`, and return the analysis (root causes, new vs known, flows to repair), optional PDF. Says what changed since the previous run of the same test |
| `graphene_coverage` | What of a feature is tested and what is not: flows without a test, controls no test used, buttons in the code no test reached |
| `graphene_results` | A finished run's analysis, or one finding in full: details, steps to reproduce, evidence, API call, fix prompt |
| `graphene_report` | PDF for an existing run |
| `graphene_verify` | After a fix: replay the flow that found an issue and mark it verified or still present |
| `graphene_publish` | Send a run's findings to GitHub or Jira issues, or its summary to Slack |

### Several agents at once

graphene works the same whether parallel agents share one MCP server (subagents in Claude Code) or each have their own (Antigravity agents, Cursor, Codex, several windows, the CLI next to them):

- Every run claims its device in `~/.graphene/claims/`. A run with no device named takes a device nobody is using; naming a device that is in use is refused with the run that has it, never taken over. A claim whose process has ended (a crash, a closed harness) no longer counts.
- A busy proxy port moves to the next free one. iOS simulators share the Mac's proxy: the run that has it passes each other simulator's API calls on to the run testing that simulator, so every run captures its own.
- `graphene_devices` / `graphene devices` show which run is using each device (`in_use_by`).
- In one server, `graphene_start` returns a session id (`s1`, `s2`…) and the session tools (`graphene_screen`, `graphene_act`, `graphene_assert`, `graphene_report_issue`, `graphene_network`, `graphene_test_scenario`, `graphene_run_flow`, `graphene_explore`, `graphene_finish`) take it as `session`. It can be left out while only one session is active. Calls to different sessions run at the same time.

Prompts: `test_feature` (argument `scenario`, optional `pdf`) and `explore_app` (optional `focus`). In Claude Code they show up as `/mcp__graphene__test_feature`.

## Fix and verify

`/graphene fix GF-003` takes an issue from finding to verified:

1. The agent reads the finding and its fix prompt with `graphene_results {finding: "GF-003"}` (CLI: `graphene results GF-003`): repro steps, stack trace, element, likely source files. Then it fixes the code.
2. It rebuilds and reinstalls the app.
3. It calls `graphene_verify {finding: "GF-003"}` (CLI: `graphene verify GF-003`). graphene replays the flow that found the issue on the same device, with the same device setting if it came from a `--variants` pass, and compares:
   - **verified**: the steps ran past where the issue was and it did not come back;
   - **still present**: the same issue showed up again (the new run's id is given);
   - **not reached**: the replay stopped earlier, so the issue could not be checked.
4. The result is written onto the original finding, so its status in the workbook's Defects sheet becomes "Fixed (verified)" or "Still there after the fix".

Issues found by exploration or by a session that was not saved as a flow have nothing to replay: re-test those by hand, then use `graphene compare`.

## Team tools

```sh
graphene publish github                 # newest run; or --run .graphene/runs/<run>
graphene publish jira slack --min-severity high
graphene publish github --dry-run       # show what would be sent
graphene run .graphene/flows --publish github,slack
```

- **GitHub** uses the [`gh` CLI](https://cli.github.com) and its login (`gh auth login`), in `integrations.github_repo` or the repo of the current folder.
- **Jira** uses the REST API with an API token: `integrations.jira_url`, `jira_project`, `jira_email`, and the token in `JIRA_TOKEN`.
- **Slack** posts a summary (status, the changes since the last run, the top findings) to the incoming webhook in `SLACK_WEBHOOK_URL`.

Each issue carries the finding's description, steps, owner, the paths of its evidence, and a hidden `graphene-id` marker built from the finding (not its run-specific `GF-` number). When the same issue is found again in a later run, graphene comments on the open issue instead of creating a duplicate. Only findings at `integrations.min_severity` (default medium) or above become issues. Tokens are read from the environment or the macOS Keychain (service `graphene`), never from `graphene.yaml`. See [configuration](configuration.md#integrations).

## CI

Every run writes `junit.xml` (one test case per flow, failing at its first failed step, and one per finding, failing for critical and high ones), which GitHub Actions, GitLab, Jenkins and others show as test results. Use `--json` for a machine-readable summary on stdout. Exit codes: `0` passed, `1` issues found, `2` tool or setup error, `130` stopped before the end (Ctrl-C).

```yaml
# GitHub Actions (on a macOS runner with an emulator or simulator started)
- run: graphene run .graphene/flows --json --publish github
- uses: mikepenz/action-junit-report@v5
  if: always()
  with: { report_paths: ".graphene/runs/*/junit.xml" }
```

## Many devices at once

Give several devices to `-d`, separated by commas, or `all` for every booted one:

```sh
graphene run .graphene/flows -d "iPhone 17,iPad Air,emulator-5554" --pdf
graphene smoke -d all
```

Each device runs in its own process at the same time, with its output prefixed by the device name. The combined run is one row in the workbook, with every device's issues (each title names its device) and steps, plus a combined `junit.xml` and, with `--pdf`, one combined report. Each device's own run folder stays next to it. Every device captures its own API calls, iOS simulators included (they share the Mac's proxy, and the run that has it passes the others' calls on).

## What changed since the last run

Each run is compared with the previous run of the same test (same name, app and platform, the same device when there is one). The workbook's Changes sheet, the run's analysis and the end of the summary list:

- new issues (status "New since the last run" in the Defects sheet, 🆕 in the summary) and issues that are gone;
- steps that passed before and fail now, and the other way round;
- screens that look different (controls added or removed at a step);
- a slower launch, slower steps and slower API calls, and memory growth;
- API calls that are new or gone, or whose status or response shape changed.

`graphene compare` shows the same for the newest run, or `graphene compare <run> --against <other run>` for any two.

## Example requests to your agent

- "Use graphene to test signup with an invalid email and check the error is shown, then give me the PDF."
- "Explore the settings area with graphene and fix any client-side issues it finds."
- "Run .graphene/flows on the iOS simulator. For backend issues, summarise them for the API team with the log paths."
- "/graphene fix GF-003"
- "Run the login flow in dark mode and with the largest text, and tell me what breaks."
- "Test checkout with the network offline and with the payment API returning 503."
