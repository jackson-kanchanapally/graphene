<div align="center">

<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/graphene-logo-dark.svg" />
    <img src="assets/logo/graphene-logo-light.svg" alt="graphene" width="420" />
  </picture>
</p>

**Test your web, Android and iOS app by describing it. Get back the bugs, the proof, and the fix.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)
![Web](https://img.shields.io/badge/Web-Chrome%20%2B%20Edge-4285F4.svg)
![Android](https://img.shields.io/badge/Android-adb-3DDC84.svg)
![iOS](https://img.shields.io/badge/iOS-simctl%20%2B%20idb-black.svg)
![MCP](https://img.shields.io/badge/MCP-ready-8A2BE2.svg)

**Works without AI. Works better with it, if you want it.**

</div>

```text
$ graphene test "open the app, enter 'qa@example.com' into Email, tap Login and verify 'Welcome' is shown"

    1. Launch app
    2. Type "qa@example.com" into "Email"
    3. Tap "Login"
       ⚑ GF-001 [high|backend] Server error 500: GET /v1/feed
       ⚑ GF-002 [high|client]  Placeholder/unbound value rendered: "Welcome, null"
    4. Verify "Welcome" is visible

❌ FAILED — 4 steps, 2 findings (3.1s)
```

graphene drives your app in a browser or on an emulator, simulator or phone, and checks every step for crashes, broken API calls, UI glitches and accessibility gaps. Each issue comes with a screenshot and is sorted into **client** issues, which get a ready-to-paste fix prompt, and **backend** issues, which get the exact request and response.

It is one program of about 12 MB, with nothing to add to your app, no app to install on the device and no telemetry. It works with any app: native, React Native, Expo, Flutter, or a website made with anything.

## Contents

- [Do I need AI?](#do-i-need-ai)
- [Install and set up](#install-and-set-up)
- **[Using graphene without AI](#using-graphene-without-ai)**
- **[Using graphene with AI](#using-graphene-with-ai)**
- [The best of both](#the-best-of-both)
- [Reading the results](#reading-the-results)
- [What it catches](#what-it-catches)
- [What is not tested yet](#what-is-not-tested-yet)
- [Speed, compared with Maestro](#speed-compared-with-maestro)
- [Commands at a glance](#commands-at-a-glance)
- [When something does not work](#when-something-does-not-work)
- [More documentation](#more-documentation)

## Do I need AI?

No. Running tests, finding bugs, taking screenshots and writing the report never use AI. AI is an optional helper for the work around a test run.

| | Without AI | With AI |
|---|---|---|
| **Who writes the tests** | You do, in plain English or YAML | The AI writes them from your code and your app's screens |
| **How exact must steps be** | Clear: "tap Login", "verify Welcome is shown" | Loose is fine: "check that checkout works" |
| **Who runs them** | graphene | graphene, or the AI step by step for screens no test covers yet |
| **Finding bugs** | graphene's built-in checks | The same checks, plus what the AI notices on the screen |
| **Fixing bugs** | You read the issue and fix it | The AI can fix the code, and graphene tests it again |
| **Needs** | Nothing else | A coding agent such as Claude Code or Cursor, or an API key, or a local model |
| **Good for** | Regression tests, CI, repeatable runs | New features, first tests for an app, investigating a bug |

A test that AI helped you write is saved as an ordinary file. From then on it runs without AI.

## Install and set up

You do this once, whether you use AI or not.

**1. Install graphene:**

```sh
curl -fsSL https://raw.githubusercontent.com/jackson-kanchanapally/graphene/main/install.sh | sh          # macOS, Linux
```
```powershell
irm https://raw.githubusercontent.com/jackson-kanchanapally/graphene/main/install.ps1 | iex               # Windows
```

It is one file, checked against its SHA-256 sum. With [Rust](https://rustup.rs) you can build it yourself instead: `cargo install --git https://github.com/jackson-kanchanapally/graphene`.

**2. Install the tools for what you test:**

| To test | On | You need |
|---|---|---|
| Web | macOS, Linux, Windows | Chrome, Edge, Brave or Chromium. Nothing else |
| Android | macOS, Linux, Windows | [platform-tools](https://developer.android.com/tools/releases/platform-tools) (`adb`). If you have Android Studio, graphene finds the one it installed |
| iOS | macOS | Xcode, plus [idb](https://fbidb.io): `brew tap facebook/fb && brew install idb-companion && pipx install fb-idb` |

**3. Set up your project:**

```sh
cd your-app-repo
graphene init
```

This writes `.graphene/graphene.yaml` and fills in what it finds: your app's id, or for a web app its address and the command that starts it. Open the file and check it:

```yaml
app:
  android:
    package: com.example.app       # Android application id
  ios:
    bundle_id: com.example.app     # iOS bundle id
  web:
    url: http://localhost:3000     # address of a web app, or a path such as index.html
    start: npm run dev             # run when nothing answers there
```

Keep only the parts you need. More about web apps: [docs/web.md](docs/web.md).

**4. Check everything.** For a phone app, boot an emulator or simulator (or plug in a phone) and install your app on it. A web app needs nothing. Then:

```sh
graphene doctor      # what is installed, what is missing
graphene devices     # the devices and browsers graphene can see
graphene smoke       # opens your app and checks its first screen
```

If `graphene smoke` opens your app, you are ready. `doctor` may show an ✗ for the built-in AI agent. That is optional: ignore it unless you want it.

**5. iOS simulators only, optional:** to see your app's API calls, run this once for each simulator:

```sh
graphene setup-capture
```

---

## Using graphene without AI

There are five ways to test without AI. graphene needs no account, API key or internet connection for any of them.

### 1. Step by step, with graphene's help

The easiest way to start. You need no AI, no code and no names of buttons:

```sh
graphene new
```

graphene opens your app and lists what is on the screen with numbers. Type a number to use it, and `check` with a number for what the test must see:

```text
    1  Our products
    2  Search        field
    3  Desk lamp
    4  Add to cart   button

> 4
✓ Tap "Add to cart"
...
> check 5
✓ Check that "Cart (1)" is shown

> done
```

It saves the test in `.graphene/flows/` and offers to run it. Steps in plain words (below) work there too. `undo` takes the last step back, `help` shows the rest. A step that fails is not added, and a password is kept by name only, never its value, also when it is typed in words (`enter hunter2 into Password`).

### 2. Describe the test in plain English

Write the steps in quotes:

```sh
graphene test "open the app, tap 'General', tap 'About' and verify 'Model Name' is shown"
```

graphene turns each phrase into an action by itself. These phrases work:

| To | Write |
|---|---|
| Open or close the app | `open the app` · `open the app fresh` · `close the app` |
| Tap | `tap 'Sign in'` · `press the Save button` · `go to Orders` · `tap 'Add' twice` |
| Tap one of several | `tap the second 'Add to cart'` · `tap 'Add to cart' next to 'Mug'` |
| Type | `enter 'qa@example.com' into Email` · `search for 'shoes'` · `clear the Search field` |
| Check | `verify 'Welcome' is shown` · `make sure 'Error' is not shown` · `check total is $24.00` |
| Move | `scroll to 'Terms'` · `scroll down` · `swipe left` · `go back` |
| Wait | `wait for 'Home'` · `wait 2 seconds` · `refresh the page` |
| Check an API call | `check that the API /login returns 200` |

Put the exact text from the screen in quotes. If graphene does not understand a phrase, it does not guess: it stops before testing, names the phrase and shows how to write it. `check total` alone is such a phrase, as it may mean to look at it or to tick it.

For a longer test, use a text file such as `checkout.md` and run it with `graphene run checkout.md`:

```markdown
# Buy running shoes
Feature: Checkout

1. Open the app fresh
2. Tap "Shop"
3. Scroll to "Running shoes" and tap "Running shoes"
4. Tap "Add to cart"
5. Verify "Added" is shown
```

To keep a plain-English test, add `--save`: when it passes, it is saved as a YAML flow in `.graphene/flows/`, ready to run again.

### 3. Write a YAML flow

Use flows for tests you keep. They give you more control and run the same way every time. Save this as `.graphene/flows/login.yaml`:

```yaml
name: Sign in
feature: Login
tags: [smoke]
steps:
  - launch: { clear_state: true }
  - input: { into: "Email", text: "qa@example.com" }
  - input: { into: "Password", text: "${TEST_PASSWORD}" }
  - tap: "Sign in"
  - assert_visible: "Welcome"
  - expect_api: { url_contains: /login, status: 200 }
```

Run it:

```sh
graphene list           # list your tests
graphene run login      # run one: its file name, or a part of it that no other test has
graphene run "Cart"     # run every test of a feature (or with a tag)
graphene run all        # run them all
graphene run --failed   # run only what did not pass last time
graphene run            # choose from a menu
```

In the menu, type to search, press Tab to mark several tests and Enter to run them. Each test shows how it last went.

This uses no AI. If a part of a name fits several tests, graphene lists them and runs none. A path works too: `graphene run tests/login.yaml`.

`launch` opens the app where it was left. Put `- stop` before it to start from the app's first screen, or use `clear_state: true` to start as after a fresh install.

You do not need to add waits. graphene waits until the screen stops moving and the element is there.

**Choosing an element.** Text is usually enough. When it is not:

```yaml
  - tap: { id: login_button }                                  # by its id
  - tap: { text: "Buy", index: 1 }                             # the second "Buy"
  - tap: { text: "Delete", right_of: { text: "Order 7" } }     # next to something else
```

To see what is on the screen and what to call it, open that screen in your app and run `graphene inspect`.

**Passwords and PINs.** Never write them in a test. Use a name like `${TEST_PASSWORD}` and set the value outside the file:

```sh
export TEST_PASSWORD='...'                                             # macOS, Linux
$env:TEST_PASSWORD = '...'                                             # Windows PowerShell
security add-generic-password -U -s graphene -a TEST_PASSWORD -w       # macOS: kept in the Keychain
```

graphene shows such values as `••••••` in its output, logs and reports.

**Signing in once.** If most tests start with a login, put it in `.graphene/setup/logged-in.yaml` and add `setup: logged-in` to each test. graphene signs in once and restores that state for the other tests where the device allows it. See [setup flows](docs/flows.md#setup-flows-log-in-once-not-in-every-flow).

All steps, including conditions, loops, offline mode, video and screenshot comparison: [docs/flows.md](docs/flows.md).

### 4. Run the tests you already have

Tests written for [Maestro](https://maestro.dev) run as they are. Point graphene at their folder:

```sh
graphene run tests/
```

You do not convert or change the files, and Maestro does not have to be installed. [What is supported](docs/compatible-flows.md).

### 5. Let graphene explore

No tests yet? graphene can tap through the app on its own and report what it finds:

```sh
graphene explore                                   # up to 10 minutes or 60 actions
graphene explore --minutes 3 --focus "checkout"    # look at one area first
```

It avoids buttons such as log out, delete and pay. It also writes a map of your screens to `.graphene/map.md`, which helps when you write your own tests. Use a test account all the same.

### Useful options

```sh
graphene run all -d "iPhone 17"                 # on one device
graphene run all -d chrome-phone                # a web app in a window the size of a phone's
graphene run all --split                        # share the tests between all running devices
graphene run --tags smoke                       # only the tests with this tag
graphene run all --variants normal,dark,large-text   # once per device setting
graphene run all -e ENV=staging                 # pass a value to the tests
graphene run all --pdf                          # also write a PDF report
```

### In CI

graphene needs no AI in CI either. For a web app on GitHub, this is all:

```yaml
- uses: jackson-kanchanapally/graphene@main
```

It runs your saved tests, writes the results on the job's page and keeps the reports ([options](docs/integrations.md#github-action)). Your tests must be in git: `git add -f .graphene/graphene.yaml .graphene/flows`.

Anywhere else, graphene writes `junit.xml` for your CI's test page, and its exit code says how the run went: `0` passed, `1` problems found, `2` the test could not run, `130` it was stopped (Ctrl-C).

```yaml
# GitHub Actions, on a runner with an emulator or simulator started
- run: graphene run .graphene/flows --json
- uses: mikepenz/action-junit-report@v5
  if: always()
  with: { report_paths: ".graphene/runs/*/junit.xml" }
```

---

## Using graphene with AI

There are two ways. Most people want the first.

| | Coding agent (recommended) | Built-in AI |
|---|---|---|
| **What it is** | Claude Code, Codex, Cursor, Gemini CLI, OpenCode or Antigravity uses graphene as a tool | graphene itself asks a model what to do next |
| **API key** | None beyond the agent you already use | An API key, or a local model |
| **Can it** | Write tests, run them, explain bugs and fix your code | Carry out a loosely worded test |

### 1. With your coding agent

**Connect it once**, in your project folder:

```sh
graphene init                           # Claude Code, Codex, Cursor, Gemini CLI and OpenCode
graphene init --harness claude          # or only one of them
graphene init --harness antigravity     # Antigravity
graphene init --harness none            # no AI: only graphene's own files
```

Restart the agent so that it finds graphene. If it does not, see the [manual setup for each agent](docs/integrations.md#manual-setup).

**Then ask for what you want**, in your own words or with the `/graphene` shortcut (`$graphene` in Codex):

| You type | What happens |
|---|---|
| `/graphene test "the checkout flow on iOS"` | Reads your code, writes the tests, runs them and explains the results |
| `/graphene explore "settings"` | Looks around an area of the app for problems |
| `/graphene run ".graphene/flows"` | Runs your saved tests and explains the results |
| `/graphene bug "the total is wrong after removing an item"` | Reproduces the bug and collects proof |
| `/graphene fix GF-002` | Fixes the code, rebuilds the app and checks that the issue is gone |
| `/graphene findings` | Explains the issues of the last run, worst first |
| `/graphene pdf "test report for Checkout"` | Writes a PDF |

**Keep it fast.** An AI that looks at every screen before every tap is slow. Ask it to write all the tests first, run them in one go and read the results afterwards:

```text
Write graphene tests for the checkout feature: the normal path, an empty cart and a failed
payment. Run them all in one go, then tell me what is broken and whether it is the app or the server.
```

### 2. With the built-in AI

This lets `graphene test` carry out steps that are too loose for graphene alone. Choose a model:

```sh
export ANTHROPIC_API_KEY='...'          # Claude
```

Or use any service with an OpenAI-compatible API, or a model on your own computer. In `.graphene/graphene.yaml`:

```yaml
ai:
  provider: openai
  base_url: http://localhost:11434/v1    # for example Ollama
  model: your-model-name
```

Then run:

```sh
graphene test "check that a new user can finish the sign-up and that nothing looks broken"
```

graphene uses the AI only when it cannot work out every step itself. Add `--ai` to use it anyway.

### What the AI gets to see

- **Without AI**, nothing is sent to a model.
- **The built-in AI** gets your test, the text of the elements on the screen, the issues found and screenshots. Turn screenshots off with `ai.screenshots: false`.
- **A coding agent** gets the results graphene gives it, including screen text and some screenshots, and whatever else you let that agent read.

Use test accounts and test data. Never paste a PIN or password into a chat: store it as shown in [Passwords and PINs](#3-write-a-yaml-flow) and tell the AI its name, for example `${APP_PIN}`. graphene fills in the value without showing it to the AI.

---

## The best of both

Use AI to create tests, and graphene alone to run them:

1. **Create, with AI.** Ask your agent to write tests for a feature. They land in `.graphene/flows/`.
2. **Run, without AI.** `graphene run .graphene/flows --split` runs them on every device you have started, and again in CI on every change.
3. **Understand and fix, with AI.** When something breaks, `/graphene fix GF-002` takes the issue from report to checked fix.

If a button is only renamed, graphene finds it by its other details, goes on and updates that step in its own flow files. No AI is needed for that.

To share the tests with your team, add them to git once: `git add -f .graphene/flows`. The rest of `.graphene/` stays out of git.

## Reading the results

Open **`graphene-results.xlsx`** in your project folder. It has every test case and issue from all runs, with screenshots in the cells:

| Sheet | Shows |
|---|---|
| **Test Cases** | Each test with its latest result, what went wrong and a screenshot |
| **Defects** | Each issue once, with an id that stays the same in every run (`BUG-001`), severity, steps to reproduce, and whether it belongs to the app or the server |
| **Runs** and **Run History** | Every run, and when a test started to fail |
| **Changes** | What is new, fixed, slower or different since the last run |

Or stay in the terminal:

```sh
graphene results                 # what went wrong in the last run, grouped by cause
graphene results GF-002          # everything about one issue, with a prompt for fixing it
graphene verify GF-002           # after your fix: is it really gone?
graphene compare                 # what changed since the run before
graphene report                  # a PDF of the last run
graphene publish github --dry-run    # show the issues it would open; leave out --dry-run to open them
```

**`PASSED_WITH_ISSUES`** means that every step worked but graphene noticed something, such as a button that is too small.

Each run's screenshots, API logs and `junit.xml` are in `.graphene/runs/<date>-<name>/`. Git ignores both that folder and the workbook.

## What it catches

| | |
|---|---|
| **Crashes** | Crashes and ANRs with stack traces, and the app quietly dying |
| **API** | 5xx, 4xx, timeouts, bad JSON, slow calls, plus *why* each one failed, read from the response |
| **UI** | `null` and placeholder text, visible errors, overlapping or cut-off views, blank screens, endless spinners, buttons that do nothing |
| **Accessibility** | Unlabelled controls and small touch targets |
| **Conditions** | Offline, slow 3G, injected server errors, dark mode, largest text, landscape |
| **Security** | Secrets and card numbers in logs, plain HTTP, tokens in URLs |
| **Web pages** | JavaScript errors, missing files, images that do not load, pages wider than the window |
| **Design** | Where a screen differs from its Figma design: texts, alignment, margins, sizes, gaps, colours, and fonts on the web. graphene's free Figma plugin sends every screen at once, and each step finds its own frame ([`match_design`](docs/design.md)) |
| **Regressions** | New issues, steps that now fail, slower screens, API responses that changed shape |

## What is not tested yet

`graphene run "Cart"` runs every test of a feature and then names what they leave out, so a gap is never silent. You can also ask at any time, without a device and without AI:

```text
$ graphene coverage "Cart"
Cart: 4 flows, 2 passed, 1 failed, 1 without a test

  ✓ Add a product       passed   [cart-add]
  ✓ Change the amount   passed   [cart-amount]
  ✗ Remove a product    FAILED   [cart-remove]
  – Use a coupon        NO TEST

On screen during these tests, and never used by any test:
  after tap "Cart": "Save for later"

Buttons in the app's code for this, never on screen in any test (a screen or state no test reaches):
  src/cart/Cart.tsx: "Undo"
```

To say what the flows of a feature are, run `graphene coverage "Cart" --save` and correct the list it writes: [how it works](docs/flows.md#every-flow-of-a-feature).

## When the code itself is wrong

A test written from the app's code expects what the code does, also when that is a mistake. So say what is right, in plain words:

```sh
graphene rules "Cart" --add "A cart holds at most 10 of one item"
```

graphene asks which test checks it. A test whose rules come from you or from a requirement is confirmed. One whose rule comes only from the code is marked **not confirmed**, in the terminal and in the reports. Rules are optional: use them where a mistake is costly. `graphene rules "Cart"` shows the rules and asks you about the open ones; no AI can approve them for you: [how it works](docs/flows.md#rules-what-is-right-not-only-what-the-app-does).

## Speed, compared with Maestro

The same steps on the same device, from the command to its end. Each time is the median of 5 rounds in which the two took turns, after one round that does not count. Every test passed in every round with both.

| | Tests | graphene | Maestro | |
|---|---|---|---|---|
| **Web** (Chrome) | 3 | **6.4 s** | 38.2 s | 6.0x faster |
| | 1 | **3.4 s** | 14.9 s | 4.4x faster |
| **iPhone** (simulator) | 5 | **55.7 s** | 80.5 s | 1.4x faster |
| | 1 | **7.8 s** | 16.8 s | 2.2x faster |
| **Android** (emulator) | 3 | **64.0 s** | 87.3 s | 1.4x faster |
| | 1 | **33.5 s** | 45.6 s | 1.4x faster |

graphene 0.2.0 and Maestro 2.12.1 with their default settings, on an Apple M5 with 16 GB. The tests are short ones of the Settings, Contacts and Clock apps that come with the devices, and of the [example shop](examples/web). On phones both ran the same files. Maestro's web support is in beta.

This is our own measurement, and your app and computer will give other numbers. Times on phones varied between rounds: the 5 iPhone tests took graphene 42 to 73 s, and Maestro 75 to 103 s.

## Commands at a glance

| Command | What it does | Uses AI |
|---|---|---|
| `graphene init` | Sets up a project | No |
| `graphene doctor` | Checks that everything is installed | No |
| `graphene devices` | Lists devices | No |
| `graphene smoke` | Opens the app and checks the first screen | No |
| `graphene test "…"` | Runs a test written in plain English (`--save` keeps it) | Only if a step is unclear and you set up a model, or with `--ai` |
| `graphene new` | Helps you write a test step by step | No |
| `graphene list` | Lists your saved tests | No |
| `graphene run <name>` | Runs saved tests by name, feature or tag, `all` of them, or files and folders. `--failed` runs those that did not pass last time; without a name you choose from a menu | Only for unclear plain-English files with a model set up, or with `--ai` |
| `graphene explore` | Taps through the app by itself | No |
| `graphene inspect` | Lists what is on the screen | No |
| `graphene coverage` | Says what of a feature has no test yet | No |
| `graphene figma` | Sets up graphene's Figma plugin and keeps the screens it sends, for `match_design` (free) | No |
| `graphene rules` | Shows what is right by your rules, adds one (`--add "…"`), and asks you to approve or correct the open ones | No |
| `graphene results` | Shows the last run's issues | No |
| `graphene verify GF-…` | Checks whether an issue is fixed | No |
| `graphene compare` | Compares two runs | No |
| `graphene report` | Writes a PDF | No |
| `graphene theme` | Shows the terminal's colour themes, or keeps one: `graphene theme midnight` | No |
| `graphene publish` | Sends results to GitHub, Jira or Slack | No |
| `graphene mcp` | Lets a coding agent use graphene (the agent starts it) | The agent does |

`graphene` alone shows your project, its last run and what to do next. `graphene <command> --help` lists every option. The [terminal's colours](docs/configuration.md#the-terminals-look) are yours to choose.

## When something does not work

| You see | Try |
|---|---|
| `no devices found` | Start an emulator or simulator, or plug in a phone with USB debugging on. For a web app, set `app.web.url` or add `--app http://…`. Then `graphene devices` |
| `could not launch …: is it installed …?` | Install the app on that device and check its id in `.graphene/graphene.yaml` |
| An element was `not found` | The message lists what was on the screen. Use that text, or run `graphene inspect` |
| `graphene did not understand this step` | Write it as the message suggests (`tap 'Save'`), or [set up AI](#using-graphene-with-ai) |
| `… is not a setting of graphene` | A name in `graphene.yaml` is misspelled. The message has the closest one |
| `… has no value`, or `not set for graphene` | The test needs a variable: see [Passwords and PINs](#3-write-a-yaml-flow) |
| No API calls in the results (iOS) | Run `graphene setup-capture` once for that simulator |
| The device is in use by another run | Wait for that run, or choose another device with `-d` |
| The agent does not know `/graphene` | Run `graphene init` in that project and restart the agent |

`graphene doctor` is the first thing to run when you are not sure.

**Limits to know about:** iOS testing needs a Mac. Web testing uses Chrome and its relatives, not Firefox or Safari. On physical iPhones graphene cannot record video or clear an app's data. Text that an app hides from accessibility, such as some PIN pads, can be read only on macOS.

## More documentation

- [Testing web apps](docs/web.md)
- [All flow steps](docs/flows.md)
- [Comparing screens with their Figma design](docs/design.md)
- [Running Maestro tests](docs/compatible-flows.md)
- [Every setting](docs/configuration.md)
- [AI agents, CI and team tools](docs/integrations.md)
- [API capture and security checks](docs/network.md)
- [How graphene is built](docs/architecture.md)

## Contributing

PRs are welcome, see [CONTRIBUTING.md](CONTRIBUTING.md). Good first areas: more plain-English phrasings, more UI checks, more frameworks for `graphene init`, or a new platform (implement the `Device` trait).

## License

[MIT](LICENSE)
