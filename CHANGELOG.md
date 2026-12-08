# Changelog

All notable changes are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [SemVer](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-08
### Added
- Android driver (adb) and iOS driver (simctl + idb).
- YAML flows, plain-English scenarios (rule compiler + optional AI agent), autonomous exploration and smoke tests.
- Screenshot evidence with annotations; UI, accessibility, crash/ANR, assertion and API checks.
- Client/backend triage, fix prompts for client issues, request/response logs and curl repro for backend issues.
- `findings.md` / `findings.json`, and a config-driven PDF report.
- MCP server; `graphine init` wiring for Claude Code, Codex, OpenCode, Gemini CLI, Cursor, Antigravity and AGENTS.md.
- API capture through the built-in HTTPS proxy or OkHttp logcat.
