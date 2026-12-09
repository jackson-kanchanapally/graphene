---
name: graphene
description: Test the Android/iOS app on a device, emulator or simulator with graphene, and make PDFs from the results (test reports, release notes, QA sign-off). Simple verbs - /graphene test "<feature or steps>", /graphene pdf "<document>", explore, run, bug, findings, fix GF-xxx (fix, re-test and mark verified), compare, publish, devices. Use when the user invokes /graphene or $graphene, or asks to test, QA, verify, smoke-test or reproduce something in the mobile app, or wants a test report or release notes for a feature.
---

# graphene: test the mobile app and report on it

The user types `/graphene <verb> "<what>"`. Read the first word as the verb and the rest as what it applies to; quotes are optional. No verb means `test`. Words like "iOS", "iPhone", "Android" or "Pixel" choose the platform (`platform` in `graphene_start`); otherwise use the default device.

| The user types | Do |
|---|---|
| `/graphene` or `/graphene help` | Show this table as a short list of examples. Nothing else. |
| `/graphene test "<what>"` | Test it end to end. See **test** below. |
| `/graphene explore "<area>"` | `graphene_start {feature: area}` → `graphene_explore {focus: [area]}`, then look closely at the key screens yourself. |
| `/graphene run "<file or folder>"` | `graphene_start` → `graphene_run_flow {path}` (YAML flows or `.md` scenarios). |
| `/graphene bug "<what goes wrong>"` | Reproduce it: `graphene_start`, drive with `graphene_screen` / `graphene_act`, prove it with `graphene_assert`, and report it with `graphene_report_issue` if graphene did not flag it. |
| `/graphene pdf "<document>"` | Make a PDF. See **pdf** below. |
| `/graphene findings` | Summarise `findings.md` of the newest run in `test-findings/`. |
| `/graphene fix "<GF-xxx>"` | Fix it, rebuild, and verify. See **fix** below. |
| `/graphene compare` | What changed since the previous run of the same test: read `changes.md` of the newest run (CLI: `graphene compare`). |
| `/graphene publish "<github, jira or slack>"` | `graphene_publish {targets}` for the newest run. Do a `dry_run: true` first and show the user what would be sent, unless they already said to send it. |
| `/graphene devices` | `graphene_devices`. |

Every testing verb ends with `graphene_finish {feature}`. Add `pdf: true` only when the user asked for a PDF or report.

Screenshots are saved only for failed steps and issues, which keeps runs fast. When the user asks for screenshots ("with screenshots", "screenshot each screen"), pass `screenshots: "every_step"` to `graphene_start`, or add a `screenshot` step where they want one.

## test

`"<what>"` is either steps or a feature name.

- **Steps** ("tap Sign in, enter qa@x.com into Email, verify Welcome is shown"): `graphene_start {feature}` → `graphene_test_scenario {scenario}`. Drive any step it cannot compile yourself.
- **A feature or flow** ("the checkout flow in the iOS app"):
  1. Name the feature in Title Case ("Checkout"). Pass it as `feature` everywhere, so findings and PDFs are grouped under it.
  2. Look for a matching test case in `graphene/flows/` or `graphene/scenarios/` (file name or `feature:`). If one exists, use `graphene_run_flow {path}`.
  3. If there is none, `graphene_start {feature, platform}` and test it yourself. Find the feature's entry point, walk its main path to the end, and try one or two obvious edge cases (empty input, back navigation). Then `graphene_explore {focus: [feature words], minutes: 3}` for anything you missed.
- Then tell the user: pass or fail, each issue with severity and `client`/`backend`, and the path to `findings.md`. Offer `/graphene pdf "test report for <feature>"` and, for client issues, `/graphene fix`.

## fix

1. Find the issue: the newest run in `test-findings/` whose `findings.md` has the id (or the run the user names). Read the finding, and for a **client** issue its `fix-prompts/GF-xxx.md` (repro steps, stack trace, element, likely source files).
2. A **backend** issue is the server's to fix: never patch the app to hide it. Summarise it for the API team with the paths of its `api/GF-xxx/` logs, and stop there unless the app also mishandles the failure.
3. Fix the code. Keep the change to what the issue needs.
4. Rebuild the app and install it on the same device (the project's own build command, e.g. Gradle `installDebug`, or `xcodebuild` then `xcrun simctl install booted <app>`).
5. `graphene_verify {finding: "GF-xxx"}`. It replays the flow that found the issue on the same device and settings, and records the result on the finding:
   - `verified`: tell the user it is fixed, with the new run's folder.
   - `still_present`: read the new finding, fix again, and verify again (at most twice more, then report what you tried).
   - `not_reached`: the replay stopped earlier. Look at that step; it may be a different bug.
6. If `graphene_verify` says there is no flow to replay (the issue came from exploration), re-test the step yourself with `graphene_start`, `graphene_act` and `graphene_finish`. The summary then says whether the issue is gone.

## Checks beyond the screen

When the user asks how the app behaves on a bad network, with other device settings, or about security or performance, add these to the steps you drive:

- Network: `graphene_act {action: "network", text: "offline"}`, `"3g"`, `"2g"`, `"fail:/path:503"` (answers matching API calls with that status), and `"online"` to end it. Check the app shows a clear message and recovers. Slow and failed responses need API capture through the proxy.
- Device settings: `graphene_act {action: "device", text: "dark"}`, `"large-text"`, `"landscape"` (Android), and `"default"`. graphene puts every setting back at the end. Then look at the screens again: cut-off or overlapping text is the usual bug.
- Security and performance are checked automatically at `graphene_finish`: secrets or card numbers in the app's logs, plain HTTP, tokens in URLs, sensitive screens not hidden in the app switcher, slow launch and screens, memory growth.
- Several devices: the CLI takes `-d "iPhone 17,Pixel 9"` or `-d all` and writes one combined report.

`graphene_finish` also says what changed since the previous run of the same test (new 🆕 and fixed issues, broken steps, slower or changed API calls). Mention it in your summary.

## pdf

The PDF is built from the newest run that tested the feature; graphene finds it when you pass `feature`. If no run tested it, say so and offer to run `/graphene test "<feature>"` first. Do not invent results.

- **Test report** ("test report for Checkout", "QA report"): `graphene_report {feature}`. The layout comes from `report.pdf` in `graphene.yaml`.
- **Any other document** (release notes, QA sign-off, test summary, bug list for the API team, …):
  1. Read the run's `findings.md`, and `run.json` for steps and status. For release notes, also read what changed in the app: `git log` since the last tag or release branch, plus the changelog if there is one.
  2. Write the document in Markdown: `# <Title>`, then `## <Section>` blocks of short paragraphs and `-` bullets. Write it for its reader. Release notes, for example, are for users and product owners: what's new, improvements, fixes, known issues (open findings in plain words), and the tested platform and build. Leave out internal ids and file paths unless the reader is the dev or API team.
  3. `graphene_report {feature, doc: <markdown>}`. After the document, graphene adds the run's test status and known issues; pass `sections` to change that (e.g. `["cover", "custom"]` for the document alone, or add `"screenshots"`).
- Give the user the PDF path.

## Be quick

Each tool call costs model time, which is slower than graphene itself. Batch the steps you already know, and drive one action at a time only on screens you have not seen.

- Known steps (labels you can read on the current screen or remember from an earlier run) go in **one** call: `graphene_test_scenario` with clear steps, or `graphene_run_flow` with inline `yaml`. A wait is built in.
- `graphene_act` already returns the new screen, so do not call `graphene_screen` after it.
- Do not add `wait` steps or sleeps; graphene waits until the screen settles.

## PINs, passwords and OTPs

Never ask the user to paste a PIN, password or OTP into the chat, and never write one into a file (including MCP config `env` blocks). Use a variable name such as `APP_PIN` and pass the name: `graphene_act {action: "keypad", text: "${APP_PIN}"}` for an on-screen PIN pad, or `{action: "type", text: "${APP_PASSWORD}"}` for a field. graphene fills it in and masks it everywhere. If graphene says the variable is not set, ask the user to store it once in the macOS Keychain, which graphene reads on every use with no restart: `security add-generic-password -U -s graphene -a APP_PIN -w` (it prompts for the value without showing it). Then retry the same step. An `export` in a terminal does not reach a graphene that is already running. `keypad` also works on secure keypads whose keys are hidden from accessibility (it reads the screen). Only enter a PIN where the user asked for that step, and use test accounts and test environments.
- When a test case for the feature exists in `graphene/flows/`, run it instead of re-discovering the path. graphene saves every session you drive as `graphene/flows/<feature>.yaml` when it finishes, so tell the user the next run is a single `graphene_run_flow` (or `graphene run <file>` with no AI).
- If `graphene_run_flow` stops because a step's element is gone and could not be healed, look at the screen: if the control was renamed or moved, do that step with `graphene_act` on the right element (graphene updates the flow file), then continue with `graphene_run_flow {path, from_step}` as it says. If the control is really missing, report it as a bug.

## Driving the app yourself

1. `graphene_screen`: read the numbered element list. Add `screenshot: true` only when you need to see the screen (layout, images, something the list does not explain).
2. `graphene_act {action, element}`: every action is recorded with automatic crash, UI and API checks. It returns the new element list, plus a screenshot when the step failed or graphene found an issue.
3. `graphene_assert` for each expected result; failures become findings.
4. Check each result critically, and report anything wrong that graphene did not flag with `graphene_report_issue`:
   - `owner: backend` only when the evidence points at the server: a failing call in `graphene_network`, a 5xx, or wrong data from the API. graphene attaches the request and response logs.
   - graphene already reads the bodies of failed API calls and states why they failed (the server's message and code, and what the app sent for the fields involved) in the finding and in `graphene_network`. Use that explanation; do not guess.
   - Otherwise `owner: client`; graphene writes a fix prompt.

## Without MCP: the CLI

```sh
graphene test "tap 'Sign in', enter 'qa@x.com' into Email and verify 'Welcome' is shown" --feature Login --json
graphene run graphene/flows --json
graphene explore --focus "checkout" --feature "Checkout" --json
graphene pdf --feature "Checkout"                                   # test report from the newest run
graphene pdf --feature "Checkout" --doc release-notes.md            # a document, e.g. release notes
graphene devices
graphene inspect                                                    # numbered elements on the current screen
graphene run graphene/flows --variants dark,large-text              # once per device setting
graphene smoke -d "iPhone 17,emulator-5554"                         # several devices, one report
graphene verify GF-003                                              # after a fix: verified or still present
graphene compare                                                    # what changed since the previous run
graphene publish github slack --dry-run                             # issues and a summary for the team
graphene setup-capture                                              # once: capture iOS simulator API calls
```
Add `-p ios` or `-p android` to pick the platform, and `--screenshots every-step` when the user wants a screenshot of every step. `--json` prints a machine-readable summary. Exit code 1 means issues were found, 2 means an error.
