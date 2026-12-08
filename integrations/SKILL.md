---
name: graphine
description: Test the Android/iOS app on a device, emulator or simulator with graphine, and make PDFs from the results (test reports, release notes, QA sign-off). Simple verbs - /graphine test "<feature or steps>", /graphine pdf "<document>", explore, run, bug, findings, fix, devices. Use when the user invokes /graphine or $graphine, or asks to test, QA, verify, smoke-test or reproduce something in the mobile app, or wants a test report or release notes for a feature.
---

# graphine: test the mobile app and report on it

The user types `/graphine <verb> "<what>"`. Read the first word as the verb and the rest as what it applies to; quotes are optional. No verb means `test`. Words like "iOS", "iPhone", "Android" or "Pixel" choose the platform (`platform` in `graphine_start`); otherwise use the default device.

| The user types | Do |
|---|---|
| `/graphine` or `/graphine help` | Show this table as a short list of examples. Nothing else. |
| `/graphine test "<what>"` | Test it end to end. See **test** below. |
| `/graphine explore "<area>"` | `graphine_start {feature: area}` → `graphine_explore {focus: [area]}`, then look closely at the key screens yourself. |
| `/graphine run "<file or folder>"` | `graphine_start` → `graphine_run_flow {path}` (YAML flows or `.md` scenarios). |
| `/graphine bug "<what goes wrong>"` | Reproduce it: `graphine_start`, drive with `graphine_screen` / `graphine_act`, prove it with `graphine_assert`, and report it with `graphine_report_issue` if graphine did not flag it. |
| `/graphine pdf "<document>"` | Make a PDF. See **pdf** below. |
| `/graphine findings` | Summarise `findings.md` of the newest run in `test-findings/`. |
| `/graphine fix "<GF-xxx>"` | Fix a **client** issue using `fix-prompts/GF-xxx.md` from the newest run that has it, then re-test that step. Never patch the app to hide a **backend** issue. |
| `/graphine devices` | `graphine_devices`. |

Every testing verb ends with `graphine_finish {feature}`. Add `pdf: true` only when the user asked for a PDF or report.

Screenshots are saved only for failed steps and issues, which keeps runs fast. When the user asks for screenshots ("with screenshots", "screenshot each screen"), pass `screenshots: "every_step"` to `graphine_start`, or add a `screenshot` step where they want one.

## test

`"<what>"` is either steps or a feature name.

- **Steps** ("tap Sign in, enter qa@x.com into Email, verify Welcome is shown"): `graphine_start {feature}` → `graphine_test_scenario {scenario}`. Drive any step it cannot compile yourself.
- **A feature or flow** ("the checkout flow in the iOS app"):
  1. Name the feature in Title Case ("Checkout"). Pass it as `feature` everywhere, so findings and PDFs are grouped under it.
  2. Look for a matching test case in `graphine/flows/` or `graphine/scenarios/` (file name or `feature:`). If one exists, use `graphine_run_flow {path}`.
  3. If there is none, `graphine_start {feature, platform}` and test it yourself. Find the feature's entry point, walk its main path to the end, and try one or two obvious edge cases (empty input, back navigation). Then `graphine_explore {focus: [feature words], minutes: 3}` for anything you missed.
- Then tell the user: pass or fail, each issue with severity and `client`/`backend`, and the path to `findings.md`. Offer `/graphine pdf "test report for <feature>"` and, for client issues, `/graphine fix`.

## pdf

The PDF is built from the newest run that tested the feature; graphine finds it when you pass `feature`. If no run tested it, say so and offer to run `/graphine test "<feature>"` first. Do not invent results.

- **Test report** ("test report for Checkout", "QA report"): `graphine_report {feature}`. The layout comes from `report.pdf` in `graphine.yaml`.
- **Any other document** (release notes, QA sign-off, test summary, bug list for the API team, …):
  1. Read the run's `findings.md`, and `run.json` for steps and status. For release notes, also read what changed in the app: `git log` since the last tag or release branch, plus the changelog if there is one.
  2. Write the document in Markdown: `# <Title>`, then `## <Section>` blocks of short paragraphs and `-` bullets. Write it for its reader. Release notes, for example, are for users and product owners: what's new, improvements, fixes, known issues (open findings in plain words), and the tested platform and build. Leave out internal ids and file paths unless the reader is the dev or API team.
  3. `graphine_report {feature, doc: <markdown>}`. After the document, graphine adds the run's test status and known issues; pass `sections` to change that (e.g. `["cover", "custom"]` for the document alone, or add `"screenshots"`).
- Give the user the PDF path.

## Be quick

Each tool call costs model time, which is slower than graphine itself. Batch the steps you already know, and drive one action at a time only on screens you have not seen.

- Known steps (labels you can read on the current screen or remember from an earlier run) go in **one** call: `graphine_test_scenario` with clear steps, or `graphine_run_flow` with inline `yaml`. A wait is built in.
- `graphine_act` already returns the new screen, so do not call `graphine_screen` after it.
- Do not add `wait` steps or sleeps; graphine waits until the screen settles.

## PINs, passwords and OTPs

Never ask the user to paste a PIN, password or OTP into the chat, and never write one into a file (including MCP config `env` blocks). Use a variable name such as `APP_PIN` and pass the name: `graphine_act {action: "keypad", text: "${APP_PIN}"}` for an on-screen PIN pad, or `{action: "type", text: "${APP_PASSWORD}"}` for a field. graphine fills it in and masks it everywhere. If graphine says the variable is not set, ask the user to store it once in the macOS Keychain, which graphine reads on every use with no restart: `security add-generic-password -U -s graphine -a APP_PIN -w` (it prompts for the value without showing it). Then retry the same step. An `export` in a terminal does not reach a graphine that is already running. `keypad` also works on secure keypads whose keys are hidden from accessibility (it reads the screen). Only enter a PIN where the user asked for that step, and use test accounts and test environments.
- When a test case for the feature exists in `graphine/flows/`, run it instead of re-discovering the path. graphine saves every session you drive as `graphine/flows/<feature>.yaml` when it finishes, so tell the user the next run is a single `graphine_run_flow` (or `graphine run <file>` with no AI).
- If `graphine_run_flow` stops because a step's element is gone and could not be healed, look at the screen: if the control was renamed or moved, do that step with `graphine_act` on the right element (graphine updates the flow file), then continue with `graphine_run_flow {path, from_step}` as it says. If the control is really missing, report it as a bug.

## Driving the app yourself

1. `graphine_screen`: read the numbered element list. Add `screenshot: true` only when you need to see the screen (layout, images, something the list does not explain).
2. `graphine_act {action, element}`: every action is recorded with automatic crash, UI and API checks. It returns the new element list, plus a screenshot when the step failed or graphine found an issue.
3. `graphine_assert` for each expected result; failures become findings.
4. Check each result critically, and report anything wrong that graphine did not flag with `graphine_report_issue`:
   - `owner: backend` only when the evidence points at the server: a failing call in `graphine_network`, a 5xx, or wrong data from the API. graphine attaches the request and response logs.
   - graphine already reads the bodies of failed API calls and states why they failed (the server's message and code, and what the app sent for the fields involved) in the finding and in `graphine_network`. Use that explanation; do not guess.
   - Otherwise `owner: client`; graphine writes a fix prompt.

## Without MCP: the CLI

```sh
graphine test "tap 'Sign in', enter 'qa@x.com' into Email and verify 'Welcome' is shown" --feature Login --json
graphine run graphine/flows --json
graphine explore --focus "checkout" --feature "Checkout" --json
graphine pdf --feature "Checkout"                                   # test report from the newest run
graphine pdf --feature "Checkout" --doc release-notes.md            # a document, e.g. release notes
graphine devices
graphine inspect                                                    # numbered elements on the current screen
```
Add `-p ios` or `-p android` to pick the platform, and `--screenshots every-step` when the user wants a screenshot of every step. `--json` prints a machine-readable summary. Exit code 1 means issues were found, 2 means an error.
