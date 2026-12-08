# AI harness integration

graphene integrates two ways:

1. **MCP server** (`graphene mcp`, stdio). The harness's model is the tester: it reads numbered screen elements (and screenshots when a step fails or it asks for one), acts, asserts and reports what it sees. graphene adds evidence, automatic crash/UI/API detection, triage, fix prompts, backend logs and reports. No extra API key is needed.
2. **CLI with `--json`** for agents without MCP (pi, shell-only agents, CI). `AGENTS.md` tells them how to use it.

`graphene init` sets up both. Use `--harness claude,codex,…` to pick, or `--harness antigravity` for Antigravity's global config.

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

## Tools

| Tool | Purpose |
|---|---|
| `graphene_devices` | List devices |
| `graphene_start` | Start a session (run folder, crash watch, API capture) and launch the app. Returns the first screen |
| `graphene_screen` | Numbered elements and new findings; a screenshot with `screenshot: true` |
| `graphene_act` | tap / long_press / type / scroll / scroll_to / swipe / back / home / enter / wait / launch / stop / open_link |
| `graphene_assert` | Visible or not visible, or an API call made with a given status |
| `graphene_report_issue` | Record a defect the model saw (client → fix prompt, backend → logs attached) |
| `graphene_network` | Recent (failed) API calls |
| `graphene_test_scenario` | Plain-English scenario. Clear steps run directly, unclear ones come back as a plan for the model to drive |
| `graphene_run_flow` | YAML flows (path or inline) |
| `graphene_explore` | Autonomous exploration |
| `graphene_finish` | Write findings and fix prompts, optional PDF |
| `graphene_report` | PDF for an existing run |

Prompts: `test_feature` (argument `scenario`, optional `pdf`) and `explore_app` (optional `focus`). In Claude Code they show up as `/mcp__graphene__test_feature`.

## Example requests to your agent

- "Use graphene to test signup with an invalid email and check the error is shown, then give me the PDF."
- "Explore the settings area with graphene and fix any client-side issues it finds."
- "Run graphene/flows on the iOS simulator. For backend issues, summarise them for the API team with the log paths."
