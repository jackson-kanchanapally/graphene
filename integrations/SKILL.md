---
name: graphene
description: Test the web, Android or iOS app with graphene (in an installed browser, or on a device, emulator or simulator), and make PDFs from the results (test reports, release notes, QA sign-off), or find out what of a feature has no test yet. Simple verbs - /graphene test "<feature or steps>", /graphene pdf "<document>", explore, run, bug, findings, fix GF-xxx (fix, re-test and mark verified), compare, publish, devices. Use when the user invokes /graphene or $graphene, or asks to test, QA, verify, smoke-test or reproduce something in the app or website, or wants a test report or release notes for a feature.
---

# graphene: test the app and report on it

The user types `/graphene <verb> "<what>"`. Read the first word as the verb and the rest as what it applies to; quotes are optional. No verb means `test`. Words like "iOS", "iPhone", "Android", "Pixel", "web" or "Chrome" choose the platform (`platform` in `graphene_start`); otherwise use the default device. A web app runs in an installed browser: `device: "chrome"`, or `"chrome-phone"` for a phone-sized window.

| The user types | Do |
|---|---|
| `/graphene` or `/graphene help` | Show this table as a short list of examples. Nothing else. |
| `/graphene test "<what>"` | Test it end to end. See **test** below. |
| `/graphene explore "<area>"` | `graphene_start {feature: area}` → `graphene_explore {focus: [area]}`, then look closely at the key screens yourself. |
| `/graphene run "<file or folder>"` | A folder or the whole suite: `graphene_run_suite {path}` (every booted device in parallel, no session needed), then **analyse**. One file: `graphene_start` → `graphene_run_flow {path}` → `graphene_finish`. |
| `/graphene bug "<what goes wrong>"` | Reproduce it: `graphene_start`, drive with `graphene_screen` / `graphene_act`, prove it with `graphene_assert`, and report it with `graphene_report_issue` if graphene did not flag it. |
| `/graphene pdf "<document>"` | Make a PDF. See **pdf** below. |
| `/graphene findings` | `graphene_results` for the newest run, then **analyse**. |
| `/graphene fix "<GF-xxx>"` | Fix it, rebuild, and verify. See **fix** below. |
| `/graphene compare` | What changed since the previous run of the same test: `graphene compare` (CLI), or the start of `graphene_results`. |
| `/graphene publish "<github, jira or slack>"` | `graphene_publish {targets}` for the newest run. Do a `dry_run: true` first and show the user what would be sent, unless they already said to send it. |
| `/graphene coverage "<feature>"` | `graphene_coverage {feature}`: what is tested and what is not. Offer to write the missing tests. |
| `/graphene devices` | `graphene_devices`. |

Every testing verb ends with `graphene_finish {feature}`. Add `pdf: true` only when the user asked for a PDF or report.

Screenshots are saved only for failed steps and issues, which keeps runs fast. When the user asks for screenshots ("with screenshots", "screenshot each screen"), pass `screenshots: "every_step"` to `graphene_start`, or add a `screenshot` step where they want one.

Several tests at once (subagents or separate agents, one per device): each calls `graphene_start` with its own `device` (or none, and graphene takes a free one) and passes the `session` id it returns to every later call, `graphene_finish` included. A device another run is using, from any harness, is refused, never taken over; `graphene_devices` shows which are free. To run flows that already exist, `graphene_run_suite` is faster than subagents: it splits them between the devices with no AI at all.

The results workbook for people is `graphene-results.xlsx` in the project folder (test cases with status and evidence, defects, every run); git ignores it. graphene keeps its other files in the project's hidden `.graphene/` folder: runs in `.graphene/runs/`, recorded flows in `.graphene/flows/`, setup flows in `.graphene/setup/` and the screen map in `.graphene/map.md`. Git ignores that folder. Projects set up before it existed use `test-findings/`, `graphene/flows/` and `graphene/setup/` instead; use whichever exists. Don't create files elsewhere in the project for testing. Runs write no Markdown reports: get results from the tools (`graphene_finish`, `graphene_run_suite`, `graphene_results`), not by reading files, and point people to the workbook.

## test

Testing is fastest when you work **before** the run (plan) and **after** it (analyse), and graphene runs on its own in between. Every tool call you make during a run is model time that graphene would spend in milliseconds.

`"<what>"` is either steps or a feature name.

- **Steps** ("tap Sign in, enter qa@x.com into Email, verify Welcome is shown"): `graphene_start {feature}` → `graphene_test_scenario {scenario}`. graphene runs the clear steps itself and hands you the rest from the first step it cannot compile, with the current screen. Then `graphene_finish` and **analyse**.
- **A feature or flow** ("the checkout flow in the iOS app"):
  1. Name the feature in Title Case ("Checkout"). Pass it as `feature` everywhere, so findings and PDFs are grouped under it.
  2. Look for test cases in `.graphene/flows/` or `.graphene/scenarios/` (file name or `feature:`), and at `graphene_coverage {feature}` for flows without one. Write the missing ones (see **every flow of a feature**), then run them all: `graphene_start {feature, platform}` → `graphene_run_flow {path}` (a folder runs in one call) → `graphene_finish {feature}`. Then **analyse**. Maestro flows (usually in `.maestro/`) run the same way, as they are: do not convert them. `docs/compatible-flows.md` lists the few commands that are not supported.
  3. If there are none, **plan** them, run them, then **analyse**.

### every flow of a feature

When the user names a feature ("test the wallet"), they mean **all of it**. Only when they name one flow ("test adding money to the wallet") test that one alone.

1. **List the flows.** Read the feature's code, not only its screens: every button and row, every state it can be in (empty, not set up, active, paused, expired, failed) and what each state offers, every confirmation and its way back, the limits and errors, and what happens by itself (a renewal, a refill). Then `graphene_coverage {feature}` adds what was on screen and never used, and buttons in the code no test ever reached.
2. **Keep the list** in `.graphene/features/<feature>.yaml` (`graphene coverage "<feature>" --save` writes a first one). One entry per flow: `name`, `tests: [file names]`, and `skip: <reason>` for what cannot be tested here.
3. **Write a test for each.** A flow that needs a state (paused) starts by making it, or runs after the test that does. Tag the ones that pay, delete, send or change the account, and say so in `precondition`: run those only when the user agrees.
4. **Run them all**, then `graphene_coverage` again. In your answer name every flow that passed, failed or is **not tested**, with the reason. Never let "all passed" stand for a feature while flows have no test, and say how many of the tests that passed are **not confirmed**.

### plan (no device)

1. Read `.graphene/map.md`: each screen, the way there from launch, and its elements with labels and ids. If it is missing, or the feature's screens are not in it, run `graphene_start {feature}` → `graphene_explore {focus: [feature words], minutes: 3}` → `graphene_finish {save_flow: false}` once to build it.
2. Read the app's code for the feature: its screens, navigation, strings and accessibility ids, and the API calls it makes. That tells you what exists, not what is right: the code may be wrong.
   - **Expected results** (limits, totals, what a button leads to) come from requirements, designs, tickets or the user. Look for them in the repo, and ask the user when there are none. Keep them in the feature's list, `.graphene/features/<feature>.yaml`, as `rules:` with `id`, `rule` (plain words) and `source` (where it is written), and name them in each test: `checks: [R1]`.
   - What you know only from the code gets `source: code`. It is "not confirmed" until the user approves it in a terminal (`graphene rules "<feature>"`). Never approve it for them, and never write another source than the one you read it in.
   - Code that contradicts a rule is a bug: report it with file and line, and let the test expect what the rule says.
3. Write the flows as YAML in `.graphene/flows/` (`<feature>-<case>.yaml`), each a test case with `feature` (its module), and `precondition`, `expected` and `priority` when you know them (they fill the Test Cases sheet of the results workbook; graphene gives ids itself): the main path of every flow to the end, plus the edge cases that matter (empty or invalid input, back navigation, an API failure with a `network:` step). End each with the checks that prove it worked (`assert_visible`, `expect_api`). Use labels and ids exactly as the map or the code has them. Step syntax: `docs/flows.md`.
4. Steps several flows share (sign in, onboarding) go in a setup flow, `.graphene/setup/<name>.yaml`, ending with a check of the state it leaves (`assert_visible: "Home"`). Each flow names it with `setup: <name>`. graphene runs it once and restores the state before every other flow.
5. Run all of them in one call: `graphene_run_flow {path: ".graphene/flows"}` in a session, or `graphene_run_suite` to use every booted device. A step whose element is not found does not stop the run: fix the flows it lists by editing that step (the elements on screen are in the analysis), then run just those files again.

Drive the app yourself with `graphene_screen`/`graphene_act` only for a screen neither the map nor the code explains. graphene saves what you drove as a flow, so it is a one-time cost.

### analyse (after the run)

`graphene_finish` and `graphene_run_suite` return the run's analysis; for an earlier run call `graphene_results {run_dir}`. It has everything in one read: findings grouped by root cause, new versus already in the last run, flows to repair with the elements that were on screen, screens to look over, and the command that re-runs what failed.

1. Work through the root causes, worst first. For a `client` cause, find the code in this repo and say where it is (file and line), or fix it if the user asked (`/graphene fix`). A `backend` cause goes to the API team with its logs; never hide it in the app.
2. Repair flows that were only out of date (an element renamed) by editing the step; a control that is really gone is a bug.
3. If the run had screenshots of every step, look over the listed screens for visual problems the checks miss.
4. Tell the user: pass or fail, each root cause with severity and `client`/`backend`, what is new since the last run, and that every run is in `graphene-results.xlsx`. Offer `/graphene pdf "test report for <feature>"` and, for client issues, `/graphene fix`.

## fix

1. `graphene_results {finding: "GF-xxx"}` (newest run, or `run_dir` for the one the user names): the issue, steps to reproduce, evidence, the API call and, for a **client** issue, its fix prompt (stack trace, element, likely source files).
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
- Design: when the user asks whether a screen matches its Figma design, add a `match_design` step (no value) to a flow on that screen. It compares with the closest of the screens the user sent from Figma with graphene's free plugin, kept in `.graphene/figma/`; if there are none, ask the user to run `graphene figma` and follow what it prints (select the screens in Figma, run the graphene plugin). A frame exported as SVG (`match_design: designs/<screen>.svg`) or a link to a frame (needs a Figma token) also work. Texts that are sample data go in `ignore`. It names each difference without AI. See docs/design.md.
- Several devices: the CLI takes `-d "iPhone 17,Pixel 9"` or `-d all` and writes one combined report.

`graphene_finish` also says what changed since the previous run of the same test (new 🆕 and fixed issues, broken steps, slower or changed API calls). Mention it in your summary.

## pdf

The PDF is built from the newest run that tested the feature; graphene finds it when you pass `feature`. If no run tested it, say so and offer to run `/graphene test "<feature>"` first. Do not invent results.

- **Test report** ("test report for Checkout", "QA report"): `graphene_report {feature}`. The layout comes from `report.pdf` in `graphene.yaml`.
- **Any other document** (release notes, QA sign-off, test summary, bug list for the API team, …):
  1. `graphene_results {run_dir}` for the findings, and the run's `run.json` for steps and status. For release notes, also read what changed in the app: `git log` since the last tag or release branch, plus the changelog if there is one.
  2. Write the document in Markdown: `# <Title>`, then `## <Section>` blocks of short paragraphs and `-` bullets. Write it for its reader. Release notes, for example, are for users and product owners: what's new, improvements, fixes, known issues (open findings in plain words), and the tested platform and build. Leave out internal ids and file paths unless the reader is the dev or API team.
  3. `graphene_report {feature, doc: <markdown>}`. After the document, graphene adds the run's test status and known issues; pass `sections` to change that (e.g. `["cover", "custom"]` for the document alone, or add `"screenshots"`).
- Give the user the PDF path.

## Be quick: prepare, run once, evaluate

Each tool call costs model time, which is slower than graphene itself: driving step by step spends most of a test waiting for the model, while graphene runs a whole flow in seconds. So keep yourself out of the loop while the app is tested:

1. **Prepare.** Decide the test cases before touching the device: the saved ones `graphene_start` lists, flows you write from the map, the code or an earlier run, and the steps of the scenario the user described.
2. **Run once.** Run them all in one call: `graphene_run_flow {paths: [...]}` (or a folder), or `graphene_run_suite` to split them across every booted device. Do not look at screens or step in while they run: a step that fails does not stop the others.
3. **Evaluate at the end.** `graphene_finish`, then read the result file of each test case (`graphene_results {flow: <number>}`): status, the failed step with the elements on screen, issues with evidence, the API calls it made, steps to repair. Judge each one, and report what graphene missed with `graphene_report_issue`.

Drive by hand (below) only what no flow covers yet: a new feature, or a path the user wants explored. That session is saved as a flow when every step passed, so the next run is a replay. A replay checks only what its flow checks, so add `assert_visible` steps for what matters (a balance shown, no error text) when you write one.

- `graphene_start` lists saved test cases that may cover what you are testing, with the call that runs them.
- Write flows and run them in one call instead of driving step by step. Known steps (from the map, the code, the current screen or an earlier run) go in **one** call: `graphene_run_flow` with a path or inline `yaml`, or `graphene_test_scenario` with clear steps. A wait is built in.
- Many flows: `graphene_run_suite` splits them between every booted device and runs them in parallel.
- `graphene_act` already returns the new screen, so do not call `graphene_screen` after it.
- Do not add `wait` steps or sleeps; graphene waits until the screen settles.
- Never write a `point` for something that has an element: after a redesign another button is there. For an unlabelled check box or icon use the text beside it (`{ class: Button, left_of: { contains: "Remember me" } }`), and `hide_keyboard` for the keyboard's Done.
- Analyse from the analysis in one read, not finding by finding.

## PINs, passwords and OTPs

Never ask the user to paste a PIN, password or OTP into the chat, and never write one into a file (including MCP config `env` blocks). Use a variable name such as `APP_PIN` and pass the name: `graphene_act {action: "keypad", text: "${APP_PIN}"}` for an on-screen PIN pad, or `{action: "type", text: "${APP_PASSWORD}"}` for a field. graphene fills it in and masks it everywhere. If graphene says the variable is not set: on macOS, ask the user to store it once in the Keychain, which graphene reads on every use with no restart: `security add-generic-password -U -s graphene -a APP_PIN -w` (it prompts for the value without showing it), then retry the same step. On Linux and Windows, ask them to set it as an environment variable where the AI harness is started, and restart the harness. An `export` in a terminal does not reach a graphene that is already running. `keypad` also works on secure keypads whose keys are hidden from accessibility (it reads the screen). When the pad has its own submit key (DONE, CHECK, PAY right of 0), add `submit: true` instead of tapping it by coordinates. Only enter a PIN where the user asked for that step, and use test accounts and test environments.
- When a test case for the feature exists in `.graphene/flows/`, run it instead of re-discovering the path. graphene saves every session you drive as `.graphene/flows/<feature>.yaml` when it finishes, so tell the user the next run is a single `graphene_run_flow` (or `graphene run <file>` with no AI).
- If a step's element is gone and could not be healed, that flow stops and the others still run. Repair the flows afterwards from the analysis (*Flows to repair* lists the elements that were on screen) by editing the step, then re-run just those files. For the last such step you can instead redo it on the device with `graphene_act` (graphene updates the flow file) and continue with `graphene_run_flow {path, from_step}`. If the control is really missing, report it as a bug.

## Driving the app yourself

1. `graphene_screen`: read the numbered element list. Add `screenshot: true` only when you need to see the screen (layout, images, something the list does not explain).
2. `graphene_act {action, element}`: every action is recorded with automatic crash, UI and API checks. It returns the new element list, plus a screenshot when the step failed or graphene found a serious issue (layout findings such as small touch targets come as text: ask for `screenshot: true` to judge one).
3. `graphene_assert` for each expected result; failures become findings.
4. Check each result critically, and report anything wrong that graphene did not flag with `graphene_report_issue`:
   - `owner: backend` only when the evidence points at the server: a failing call in `graphene_network`, a 5xx, or wrong data from the API. graphene attaches the request and response logs.
   - graphene already reads the bodies of failed API calls and states why they failed (the server's message and code, and what the app sent for the fields involved) in the finding and in `graphene_network`. Use that explanation; do not guess.
   - Otherwise `owner: client`; graphene writes a fix prompt.

## Without MCP: the CLI

```sh
graphene test "tap 'Sign in', enter 'qa@x.com' into Email and verify 'Welcome' is shown" --feature Login --json
graphene run .graphene/flows --json
graphene run .graphene/flows --split --json                          # every booted device in parallel; a failed flow reruns once on another device (flaky if it passes)
graphene explore --focus "checkout" --feature "Checkout" --json     # also updates .graphene/map.md
graphene pdf --feature "Checkout"                                   # test report from the newest run
graphene pdf --feature "Checkout" --doc release-notes.md            # a document, e.g. release notes
graphene coverage "Checkout"                                         # flows without a test, controls no test used
graphene devices
graphene inspect                                                    # numbered elements on the current screen
graphene run .graphene/flows --variants dark,large-text              # once per device setting
graphene smoke -d "iPhone 17,emulator-5554"                         # several devices, one report
graphene results                                                    # the newest run's analysis; `graphene results GF-003` for one issue and its fix prompt
graphene verify GF-003                                              # after a fix: verified or still present
graphene compare                                                    # what changed since the previous run
graphene publish github slack --dry-run                             # issues and a summary for the team
graphene setup-capture                                              # once: capture iOS simulator API calls
```
Add `-p ios`, `-p android` or `-p web` to pick the platform, and `--screenshots every-step` when the user wants a screenshot of every step. `--json` prints a machine-readable summary. Exit code 1 means issues were found, 2 means an error.
