---
name: graphine
description: Test the Android/iOS app on a device, emulator or simulator with graphine — run flows, plain-English scenarios or autonomous exploration; collect screenshot evidence, triage issues as client (with fix prompts) or backend (with request/response logs), and produce findings files and PDF reports. Use when asked to test, QA, verify, smoke-test or reproduce something in the mobile app.
---

# Testing the mobile app with graphine

graphine is available as MCP tools (`graphine_*`) and as a CLI (`graphine`).

## Pick the mode

| The user… | Do |
|---|---|
| describes a scenario in words | `graphine_start` → `graphine_test_scenario` (drive any step it can't compile yourself) |
| has YAML flows / test cases | `graphine_start` → `graphine_run_flow {path}` |
| wants the whole app / a feature tested without test cases | `graphine_start` → `graphine_explore {focus}` → then inspect key screens yourself |
| wants to reproduce a bug | `graphine_start` → drive with `graphine_screen` / `graphine_act`, assert with `graphine_assert` |

Always end with `graphine_finish` (add `pdf: true` when a report/PDF was requested, and `feature` to scope it).

## Driving manually

1. `graphine_screen` → read the numbered element list and look at the screenshot.
2. `graphine_act {action, element}` — every action is recorded with screenshot evidence and automatic crash/UI/API checks.
3. `graphine_assert` to verify each expected result (failures become findings).
4. Look critically at every screenshot. Report anything wrong that graphine did not already flag with `graphine_report_issue`:
   - `owner: backend` only when evidence points at the server (failing API call in `graphine_network`, 5xx, wrong data from the API). graphine attaches the request/response logs.
   - otherwise `owner: client`; graphine writes a fix prompt.

## After the run

Read `findings.md` in the run folder. For **client** issues, offer to apply the fix using the prompt in `fix-prompts/GF-xxx.md`. For **backend** issues, do not change app code; point the user to `api/GF-xxx/request.http`, `response.http` and `curl.sh` for the API team.

## CLI equivalents (no MCP)

```sh
graphine test "open the app, tap 'Sign in', enter 'qa@x.com' into Email and verify 'Welcome' is shown" --json
graphine run graphine/flows --pdf --json
graphine explore --focus checkout --json
graphine report test-findings/<run> --feature Checkout
graphine inspect            # numbered elements on the current screen
```
`--json` prints a machine-readable summary (status, findings, fix prompt files, backend log paths). Exit code 1 = issues found, 2 = error.
