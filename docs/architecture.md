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
                                   triage)         annotation)     findings.md/json)
                                                                        │
                                                                   report/ (PDF)
```

## `Session::perform`

For every action:
1. Execute it, waiting for elements with polling rather than fixed sleeps.
2. Wait until the hierarchy is stable (two identical reads, or `settle_ms`).
3. Take a screenshot (annotated, encoded as JPEG on a background thread).
4. Poll captured API calls, triage them and record findings with logs.
5. Collect crash/ANR reports and check whether the app is still alive and in front.
6. Run UI checks once per distinct screen.
7. On failure, record a functional finding, attributed to the backend when an API failure explains it.

Every mode (flows, scenarios, AI agent, explorer, MCP) shares this path, so behaviour and evidence are identical whichever way a test is driven.

## Adding a platform

Implement `device::Device` (hierarchy → `Vec<Element>`, screenshot → PNG, tap/swipe/text/keys, launch/stop, crash collection, proxy hooks), then:
- add a variant to `Platform`
- list its devices in `device::list_devices`
- construct it in `device::connect`

Element coordinates must use the same units as `tap()`. Return `screenshot_scale()` when screenshots use a different scale (as iOS points vs pixels do).

## Design constraints

- A single static binary with no runtime and no on-device agent.
- No telemetry, and no network calls except the ones the user configured.
- TLS uses `ring`, so no C toolchain is needed for most builds. The PDF writer is in-house (standard fonts, JPEG images).
