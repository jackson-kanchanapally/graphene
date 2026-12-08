# AI harness integration

graphine integrates two ways:

1. **MCP server** (`graphine mcp`, stdio). The harness's model is the tester: it reads numbered screen elements (and screenshots when a step fails or it asks for one), acts, asserts and reports what it sees. graphine adds evidence, automatic crash/UI/API detection, triage, fix prompts, backend logs and reports. No extra API key is needed.
2. **CLI with `--json`** for agents without MCP (pi, shell-only agents, CI). `AGENTS.md` tells them how to use it.

`graphine init` sets up both. Use `--harness claude,codex,…` to pick, or `--harness antigravity` for Antigravity's global config.

## Slash command

`graphine init` also adds a `/graphine` shortcut, so you can type `/graphine test the checkout flow` instead of explaining graphine every time:

| Harness | File | Type |
|---|---|---|
| Claude Code | `.claude/skills/graphine/SKILL.md` | `/graphine …` |
| Gemini CLI | `.gemini/commands/graphine.toml` (the request fills `{{args}}`) | `/graphine …` |
| OpenCode | `.opencode/commands/graphine.md` (the request fills `$ARGUMENTS`) | `/graphine …` |
| Cursor | `.cursor/commands/graphine.md` | `/graphine …` |
| Antigravity (app and CLI) | `--harness antigravity` writes the global skill `~/.gemini/config/skills/graphine/SKILL.md` (works in every folder) and the project skill `.agents/skills/graphine/SKILL.md` | `/graphine …` |
| Codex | `.agents/skills/graphine/SKILL.md` | `$graphine …` (Codex runs skills with `$`; `/skills` lists them) |

Every harness gets the same instructions, from `integrations/SKILL.md`. Existing files are kept unless you pass `--force`. Restart the harness, or run `/commands reload` in Gemini CLI, to pick up a new command.

## Manual setup

Claude Code:
```sh
claude mcp add graphine -- graphine mcp          # or commit .mcp.json:
```
```json
{ "mcpServers": { "graphine": { "type": "stdio", "command": "graphine", "args": ["mcp"] } } }
```

Codex (`~/.codex/config.toml` or project `.codex/config.toml`):
```toml
[mcp_servers.graphine]
command = "graphine"
args = ["mcp"]
tool_timeout_sec = 1800   # exploration and long flows can take minutes
```

OpenCode (`opencode.json`):
```json
{ "$schema": "https://opencode.ai/config.json", "mcp": { "graphine": { "type": "local", "command": ["graphine", "mcp"], "enabled": true } } }
```

Gemini CLI (`.gemini/settings.json`), Cursor (`.cursor/mcp.json`), Antigravity (`~/.gemini/antigravity/mcp_config.json` for the app, `~/.gemini/config/mcp_config.json` for the CLI), Windsurf, VS Code, Zed and others use the same shape:
```json
{ "mcpServers": { "graphine": { "command": "graphine", "args": ["mcp"] } } }
```

pi and other CLI agents read `AGENTS.md` and call `graphine test|run|explore … --json`.

## Tools

| Tool | Purpose |
|---|---|
| `graphine_devices` | List devices |
| `graphine_start` | Start a session (run folder, crash watch, API capture) and launch the app. Returns the first screen |
| `graphine_screen` | Numbered elements and new findings; a screenshot with `screenshot: true` |
| `graphine_act` | tap / long_press / type / scroll / scroll_to / swipe / back / home / enter / wait / launch / stop / open_link |
| `graphine_assert` | Visible or not visible, or an API call made with a given status |
| `graphine_report_issue` | Record a defect the model saw (client → fix prompt, backend → logs attached) |
| `graphine_network` | Recent (failed) API calls |
| `graphine_test_scenario` | Plain-English scenario. Clear steps run directly, unclear ones come back as a plan for the model to drive |
| `graphine_run_flow` | YAML flows (path or inline) |
| `graphine_explore` | Autonomous exploration |
| `graphine_finish` | Write findings and fix prompts, optional PDF |
| `graphine_report` | PDF for an existing run |

Prompts: `test_feature` (argument `scenario`, optional `pdf`) and `explore_app` (optional `focus`). In Claude Code they show up as `/mcp__graphine__test_feature`.

## Example requests to your agent

- "Use graphine to test signup with an invalid email and check the error is shown, then give me the PDF."
- "Explore the settings area with graphine and fix any client-side issues it finds."
- "Run graphine/flows on the iOS simulator. For backend issues, summarise them for the API team with the log paths."
