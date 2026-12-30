# Flow steps

A flow is YAML with `name`, optional `feature`, `env`, `continue_on_failure` and `steps`. `tags: [smoke, payments]` lets `graphene run <folder> --tags smoke --exclude-tags slow` pick flows. `graphene run login` runs the saved flow `login.yaml`, `graphene run all` every one, and `graphene list` lists them. A bare list of steps also works. `${VAR}` is expanded from `env:` first, then from `graphene run -e VAR=value`, then from the process environment. Tests in plain words take `${VAR}` and `graphene test -e VAR=value` the same way. `graphene new` writes a flow with you, step by step and without AI. Maestro flow files run too: see [Running Maestro flows](compatible-flows.md).

## Failures a test makes on purpose

A negative test makes the server refuse something: a coupon that has expired, a declined card. Name those calls by
a part of their address, or of what the server said, and their failures are named in the run as expected instead of
being reported as issues:

```yaml
name: An expired coupon is refused
expected_failures: ["/coupons/apply"]   # or the server's words: ["Coupon expired"]
steps: [...]
```

Only failures are left out: a slow answer is still reported, and so is a failure of any other call.

## Test-case fields

Each flow is one row of the **Test Cases** sheet in `graphene-results.xlsx`. These optional keys fill its columns:

```yaml
name: Pay a bill with a saved card     # Scenario
feature: Payments                      # Module (`module:` works too)
id: PAY_001                            # Test Case ID
precondition: Signed in, a test card is saved
expected:                              # Expected Result (a string or a list)
  - The payment confirmation is shown
  - The bill is marked as paid
priority: High
checks: [R1, R4]                       # the rules of the feature it checks, see "Rules" below
steps: [...]
```

Without them, graphene fills the row itself: an id numbered per module (`PAY_001`, `PAY_002`…, kept in `.graphene/test-cases.json` so it stays the same between runs), the setup flow as the precondition, and the expected results from the flow's checks (`assert_visible`, `wait_for`, `expect_api`). Scenario files take the same fields as lines: `ID:`, `Module:`, `Precondition:`, `Expected:`, `Priority:` and `Checks:`.

The Status column says Pass, Fail, Flaky (failed, then passed when run again) or Blocked (not run because its setup failed). Evidence shows the screenshot of the failed step, or for a passed test case the screen it ended on; click it for the full-size file.

## Selectors

Anywhere a step targets an element:

| Form | Matches |
|---|---|
| `"Login"` | text, content-description or id equal to it (case-insensitive), then *contains*, then id containing it |
| `{ text: "Login" }` | exact text |
| `{ id: login_button }` | resource-id / accessibilityIdentifier (`com.app:id/` prefix optional) |
| `{ desc: "Close" }` | content-description / accessibility label |
| `{ contains: "cart" }` | text, desc or id containing it |
| `{ class: Button }` | class name suffix |
| `{ text: "Buy", index: 1 }` | second match |
| `{ point: "50%,80%" }` | screen coordinates (absolute or %). Only for what has no element: see [Fixed positions](#fixed-positions) |
| `{ matches: "Order \\d+" }` | a regular expression that the whole text or description matches (`id_matches` for the id) |
| `{ text: "Delete", right_of: { text: "Order 7" } }` | the nearest one `above`, `below`, `left_of` or `right_of` another element, or inside it (`child_of`). `left_of` and `right_of` are in the same row: `{ class: Button, left_of: { contains: "Remind me" } }` is the check box beside that text. The other element can be plain text, as a step takes it: `{ text: "$50", below: "Gift card" }` |
| `{ any: "Add to cart", next_to: "Mug" }` | the one in the same card or row as another element. A card without one (sold out) has none: the step fails, and the next card's button is not pressed |
| `{ any: "Total", says: "$24.00" }` | an element with this value, in its own text or beside its name. `24` is the same as `$24.00`, and not the same as `$24.50`. When it has another value the error says which, and the issue is the app's |
| `{ text: "Pay", enabled: true }` | only in that state: `enabled`, `checked`, `selected`, `focused` |

A plain text is found inside a longer one only as whole numbers and words: `"2 items"` is not in "12 items", `"Total $15"` not in "Total $15.50" (it is in "Total $15.00"), and `"Paid"` not in "Unpaid". The end of a word may be missing: `"Pay"` finds "Payment". `contains` takes any part, letter by letter.

Quotes match however they are written: `"It's here"` finds “It’s here”. A key graphene does not know (`txt` for `text`) stops the test before it starts, with the closest one that exists. So does a `timeout` that is no time.

## Steps

| Step | Example |
|---|---|
| launch | `- launch` · `- launch: { clear_state: true }` · `- launch: { arguments: { mock: true, user: "qa" } }` (intent extras on Android, launch arguments on iOS) · `- launch: { app: com.example.other }` (another app; the next `- launch` returns to yours) |
| stop | `- stop` |
| install | `- install: app/build/app.apk` |
| tap | `- tap: "Sign in"` |
| long_press | `- long_press: { id: message }` |
| input / type | `- type: "hello"` (the focused field, else the only field on the screen) · `- input: { into: "Email", text: "a@b.c", clear: true, enter: false }` · `secret: true` masks the text. On an iPhone simulator, text no key has (`é`, `ß`, `नमस्ते`, 😀) is pasted, and the clipboard is put back; a physical iPhone can't take it |
| keypad | `- keypad: "${APP_PIN}"` taps each key on an on-screen keypad (PIN pads, calculators). `- keypad: { keys: "${APP_PIN}", submit: true }` then taps the pad's submit key, the labelled key right of "0" (DONE, CHECK, PAY…) |
| swipe | `- swipe: up` (finger direction) · `- swipe: { from: "50%,80%", to: "50%,20%", duration: 300 }` |
| scroll | `- scroll: down` (content direction) |
| scroll_to | `- scroll_to: "Privacy policy"` · `{ target: …, direction: down, max: 40 }`. Goes on while a list loads more, and into lists that scroll by themselves inside the screen. `max` is how often it scrolls at the most |
| back / home / enter | `- back` |
| press | `- press: delete` · `tab` · `lock` · `volume up` (Android) |
| wait | `- wait: 2s` · `- wait: 500ms` |
| wait_for | `- wait_for: { text: "Home", timeout: 15s }` |
| assert_visible | `- assert_visible: "Welcome"` |
| assert_not_visible | `- assert_not_visible: { contains: "error", timeout: 2s }` |
| expect_api | `- expect_api: { url_contains: /login, method: POST, status: 200 }` |
| check_ui | `- check_ui` (runs every UI check now, even on a screen already checked) |
| screenshot | `- screenshot: "cart with 2 items"` |
| match_design | `- match_design` (the closest of the screens sent from Figma with graphene's plugin, `graphene figma`), `- match_design: designs/home.svg` (one frame exported as SVG), or a link to a frame · `{ figma: …, dark: …, ignore: ["Jane Doe"], strict: true }`. Names every place the screen differs from its Figma design: texts, places, sizes, colours, and fonts on the web. Free, no token: [Comparing screens with their design](design.md) |
| compare_screenshot | `- compare_screenshot: shots/home.png` · `{ path: shots/total.png, crop: { id: total }, least: 98 }` (percent that must look the same, 95 unless said). `graphene run … --update-screenshots` takes the pictures |
| start_recording / stop_recording | `- start_recording: checkout` films until `- stop_recording` or the end of the flow |
| open_link | `- open_link: "myapp://orders/42"` · web: `- open_link: /orders/42` or a whole address |
| double_tap | `- double_tap: "Photo"` |
| hover | `- hover: "Account"` (web: menus that open under the pointer) |
| select | `- select: { option: "Express", from: "Delivery" }` (a drop-down) |
| drag | `- drag: { from: "Task A", to: "Done" }` (elements or positions) |
| hide_keyboard / erase_text | `- hide_keyboard` · `- erase_text: 10` |
| wait_still | `- wait_still` (until nothing moves, at most 15 s; taps already wait for their target) |
| clear_state | `- clear_state` (removes everything the app has stored) |
| permissions | `- permissions: { all: allow }` · `{ camera: deny }` (before `launch`) |
| location | `- location: { latitude: 12.97, longitude: 77.59 }` (simulators and emulators) |
| note | `- note: "Starting guest checkout"` |
| network | `- network: offline` · `slow` / `3g` (400 ms + 50 KB/s) · `2g` (1.5 s + 10 KB/s) · `{ latency: 800ms, kbps: 100 }` · `{ fail: "/v1/feed", status: 503 }` · `{ answer: "/v1/feed", body: { items: [] } }` · `online` |
| device | `- device: dark` · `light` · `large-text` · `larger-text` · `small-text` · `landscape` · `portrait` · `default` · `{ appearance: dark, text_size: largest, orientation: landscape }` |

### Steps made of other steps

```yaml
steps:
  - run: login.yaml                       # another flow's steps, relative to this file
  - run: { file: login.yaml, env: { WHO: admin } }
  - if: { visible: "Rate this app", steps: [{ tap: "Not now" }], else: [{ note: "no popup" }] }
  - tap: "Skip tour"
    optional: true                        # goes on when it is not there
  - repeat: { while: { visible: "Load more" }, times: 5, steps: [{ tap: "Load more" }] }
  - retry: { times: 2, steps: [{ tap: "Refresh" }, { assert_visible: "Updated" }] }
finally:                                  # runs whether the flow passed or not
  - tap: "Sign out"
```

Conditions are `visible`, `not_visible` and `platform` (`ios` or `android`). `platform` can also be `web`. They are decided once the screen has been still for 1.5 s. Use `setup:` (below) rather than `run:` for signing in: it is done once per run instead of once per flow.

### PINs, passwords and other secrets

Keep them out of flow files: reference a variable, e.g. `keypad: "${APP_PIN}"` or `input: { into: Password, text: "${APP_PASSWORD}" }`. graphene looks for `${NAME}` in the flow's `env:`, then its own environment, then (macOS) the Keychain item with service `graphene` and account `NAME`. A name without a value is reported before the flow's first step, so a payment never stops halfway for want of a PIN. The Keychain is the easiest place for a PIN: store it once with `security add-generic-password -U -s graphene -a APP_PIN -w` (it prompts for the value), and it works even in an AI harness that started graphene before you set anything. Typed text whose variable name contains PIN, PASS, SECRET, OTP, TOKEN, KEY or CVV is masked as `••••••` in step names, findings, fix prompts and reports, and so is every `keypad` step. Add `secret: true` to mask any other input.

### Screens hidden from accessibility

Some UI is not in the accessibility tree: secure PIN pads, games, canvases, some cross-platform views. When a text selector finds nothing there, graphene looks for the text in a screenshot with macOS text recognition (Vision) before waiting it out. On phone-style keypads, digits it cannot read are placed from the keypad grid, but only when the digits it did read sit on the standard 1-2-3 layout; shuffled keypads are never guessed. The first recognition on a machine loads the model (~30-50 s, done in the background when a session starts); after that a read takes ~0.2 s. `GRAPHENE_OCR=0` turns it off.

### Network conditions

`network:` changes the network for the steps after it, until the next `network:` step or the end of the run.

- `offline` cuts every connection. Through the capture proxy the app sees its requests fail. On Android without the proxy, Wi-Fi and mobile data are turned off (and back on at the end).
- `slow`, `3g`, `2g` and `{ latency, kbps }` delay each response and limit its speed. They need the capture proxy.
- `{ fail: "/path", status: 503 }` answers every request whose URL contains `/path` with that status, without reaching the server. Use it to check the app's error handling. The injected responses are not reported as backend issues.
- `{ answer: "/path", body: { items: [] } }` answers those requests with what the test says (`status:` 200 unless given), or with a file beside the flow: `{ answer: "/path", file: empty-feed.json }`. Use it for what one person on one device can't bring about: an invitation from somebody else, an account with nothing in it, a plan that has expired. Of two answers for the same address the later one counts. Give the answer before the step that asks for it. Such a test checks the app, not the server: test what you can against the real one too.

```yaml
steps:
  - launch
  - network: { fail: /v1/feed, status: 503 }
  - tap: "Refresh"
  - assert_visible: "Couldn't load the feed"
  - assert_not_visible: "null"
  - network: offline
  - tap: "Refresh"
  - assert_visible: { contains: "offline" }
  - network: online
```

### Device settings

`device:` changes a setting of the device: appearance (`light`, `dark`), text size (`smallest`, `default`, `larger`, `largest`) and orientation (`portrait`, `landscape`, Android only). Every setting graphene changes is put back when the run ends. Every UI check (cut-off text, overlap, small targets) then runs in that setting.

To run whole flows once per setting, use `--variants`:

```sh
graphene run .graphene/flows --variants normal,dark,large-text,landscape
```

That runs every flow once in each setting named (`normal` is the device as it is). Steps and findings carry the variant in their flow name (`Login [dark]`), so an issue that only shows in dark mode is easy to spot.

On failure the remaining steps are skipped (marked `skipped`), unless `continue_on_failure: true`.

## Recorded flows

When an AI drives graphene over MCP, or you run a plain-English scenario with `graphene test … --save`, the session is saved as a flow when it finishes with every step passed: `.graphene/flows/<feature>.yaml` (or the run name, `--name`). When another test has that name, the new one gets a number (`cart-2.yaml`). A session with a failed step is kept only in its run folder, as `recorded-flow.yaml`. The next run is `graphene run .graphene/flows/<feature>.yaml`: no AI, the same steps every time, and a few seconds instead of minutes.

- Each tapped element is saved by a selector that finds it again: its id and text together when it has both, otherwise its text or description. One without a label is saved by the text beside it (`{ class: Button, left_of: { contains: "Remember me" } }`), and only where there is none by its position. Text with digits (amounts, counts, dates) is left out when there is an id. An element you name by its place (`tap 'Add' next to 'Mug'`) is saved with that place, so it is still the right one when a row is added above it.
- Text typed from a variable is saved as the variable (`${APP_PIN}`), never its value. A secret typed without a variable is saved as `${APP_SECRET}`, and a keypad entry as `${APP_PIN}`. The file's header says which to set.
- Recordings start with `stop` and `launch`, so a replay begins from a fresh app start (data and logins are kept).
- An existing flow is never overwritten: the recording is then kept as `recorded-flow.yaml` in the run folder.
- Exploration and smoke tests are not recorded. Turn recording off with `flows.record: false`, or per session with `graphene_finish {save_flow: false}`.

## Every flow of a feature

Testing a feature means all of its flows, not only the main one. `graphene run "Cart"` runs every test whose `feature` is Cart, and ends with what they do not cover. `graphene coverage "Cart"` says the same at any time (`graphene coverage` for the whole app), without a device and without AI. It looks at three things:

1. **The list of the feature's flows**, `.graphene/features/cart.yaml`, when there is one. Each flow passed, failed, was not run, or has no test.
2. **What was on the screen.** Buttons and fields that appeared while the feature was tested and that no test ever used. Controls that the tests of other features show too, such as tabs, are left out.
3. **The app's code** (`source_dirs`). Buttons in the feature's own files that no test ever got to see: a screen or a state, such as a paused subscription, that is never reached. It is a search for texts, so a few may not be buttons.

`graphene coverage "Cart" --save` writes the list with the tests there are and everything found without one. Correct it by hand:

```yaml
# .graphene/features/cart.yaml
feature: Cart
flows:
  - Add a product                    # tested by the test whose name has these words
  - name: Remove a product
    tests: [cart-remove, cart-undo]  # or by the ones it names
  - name: Pay with a real card
    skip: it moves real money        # left out on purpose, with the reason
```

Where the flows folder is not in `.graphene/`, the list is in a `features/` folder beside it.

`graphene run "Cart"` runs the tests in the order of the list, so write it as a person goes through the feature: open an account, use it, close it. A test that only makes sense after another says so, by file name, id or name:

```yaml
name: Close the account
feature: Account
needs: open-account                  # or a list: [open-account, sign-in]
```

What a test needs runs before it. When that did not pass, the test is not run, and the run, `junit.xml` and the workbook say so: it has neither passed nor failed. Asked for by itself (`graphene run close-account`), it runs as it is. Tests that need each other can't be shared out with `--split`.

At the end, the run and its PDF have every flow of the feature with its result: passed, failed, not run, no test, or left out and why. `graphene run all` does the same for the whole app.

### Only what failed

`graphene run --failed` runs the tests that did not pass when they last ran, whichever runs that was in: a test stays among them until it passes. So after three failures you can mend and run one alone, and the other two are still known. It says why each is run:

```text
$ graphene run --failed
Running again:
  cart-remove    failed
  close-account  not run, as what it needs had failed
  open-account   needed by close-account
```

What a test `needs` runs before it also when it had passed. A test that failed with a device setting (`--variants dark`) runs with it again. `graphene run "Cart" --failed` and `--tags smoke --failed` look among those tests only. When nothing failed, nothing is run and the exit code is 0.

## Rules: what is right, not only what the app does

A test written from the app's code expects what the code does. If the code is wrong, so is the test, and it passes. So write down what is right, in plain words, in the feature's list:

```yaml
# .graphene/features/cart.yaml
feature: Cart
rules:
  - id: R1
    rule: "A cart holds at most 10 of one item"
    source: Requirements, page 4
  - id: R2
    rule: "Delivery is free above $50"
    source: code               # only the app says so
flows:
  - Add a product
```

and name the rules in the tests that check them:

```yaml
name: Most of one item
feature: Cart
checks: [R1]
steps:
  - launch
  # …
  - assert_visible: "You can buy 10 of these"
```

(A Maestro flow, which graphene does not change, is named by the rule instead: `tests: [cart-max]`. In a plain-English scenario it is a line, `Checks: R1`.)

You do not have to write YAML for the rules. Type one as a sentence, and graphene asks which test checks it:

```
$ graphene rules "Cart" --add "A cart holds at most 10 of one item"
The tests of Cart, and what each expects:
   1  cart-add: "Total $101.00" is shown
   2  cart-max: "You can buy 10 of these" is shown
Which of them checks exactly this rule? Numbers (1,3), or Enter for none yet: 2
Added to Cart: R1  A cart holds at most 10 of one item
Checked by cart-max
```

graphene does not read the sentence: the test's steps do the checking. So name a test that checks exactly this, with exact values.

A test is **confirmed** when it has a step that checks something, and each of its rules comes from a requirement or was typed or approved by a person. Otherwise it is **not confirmed**: it can pass because the app and the test are wrong in the same way. The end of a run, the PDF, the workbook, the JSON output and the analysis say which those are.

Rules are optional, and best kept for what is costly to get wrong: money, limits, cancelling. Where none of the tests that ran names a rule, the run says so in one line and the reports leave it out.

```
$ graphene run Cart
…
3 tests passed, 1 of them not confirmed: nobody has said that what they expect is right, so a mistake in the app's code can pass.
  - Free delivery: R2 comes from the app's code and nobody approved it
```

| | |
|---|---|
| `graphene rules` | Every rule, the tests that check it, and the tests without one |
| `graphene rules "Cart"` | The same for one feature. In a terminal it then asks about each rule that is not confirmed: approve, correct or skip |
| `graphene rules "Cart" --add "…"` | Adds a rule in your own words (`--source "Requirements, page 4"` says where it is written). From an agent or a script, without a source, it is not confirmed |
| `graphene rules "Cart" --save` | Writes what tests without a rule expect now as rules with `source: code`, to correct or approve |
| `graphene rules "Cart" --approve R1,R2` | Approves several at once (or `all`). Only in a terminal: an AI agent or a script cannot |
| `graphene run Cart --require-confirmed` | Exits with 1 when a test is not confirmed, for CI |

An approval is kept in `approved.json` beside the lists, with what the tests checked at that time. When the rule or those checks change, the test is not confirmed again. Other steps can change: a renamed button needs no new approval. After you correct a rule, its tests stay not confirmed until what they check is changed too.

graphene cannot know a rule that nobody wrote down, and does not judge one that was approved. `graphene coverage "Cart"` also names the rules no test checks. None of this uses AI, and it adds nothing to the time a step takes: a test's rules are read once, when it starts.

## Setup flows: log in once, not in every flow

Most flows start the same way: log in, finish onboarding, pick an account. Put those steps in a setup flow and name it with `setup:`:

```yaml
# .graphene/setup/logged-in.yaml
name: Logged in
steps:
  - launch: { clear_state: true }
  - input: { into: "Email", text: "${TEST_EMAIL}" }
  - input: { into: "Password", text: "${TEST_PASSWORD}" }
  - tap: "Sign in"
  - assert_visible: "Home"        # the last check: what a good state shows
```

```yaml
# .graphene/flows/cart.yaml
name: Add to cart
setup: logged-in
steps:
  - tap: "Shop"
  - tap: "Add to cart"
  - assert_visible: "Added"
```

The first flow that names `logged-in` runs the setup flow. graphene then saves the app's data (sign-in, settings, local database) and, before each later flow that names it, puts that data back and launches the app, which skips every setup step. A run of 30 flows that each start with a 40-second login does the login once.

- Setup flows are looked up as `<name>.yaml` in a `setup/` folder next to the flow, then in `flows.setup_dir` (default `.graphene/setup`). `setup: path/to/file.yaml` works too. Files in a `setup/` folder are not run as tests by `graphene run <folder>`.
- After putting the data back, graphene checks the setup flow's last `assert_visible` or `wait_for`. If that is not on screen (a session that expired), it runs the setup flow again and saves the new state.
- The flow starts with the app open in the setup's state, so `stop` and `launch` steps at the start of the flow are skipped.
- If the setup flow fails, the flows that need it are skipped with that reason, without trying it again.
- Saved states only live for the run. Each device of a split run (`--split`) makes its own.
- Saving app data works on iOS simulators (the app's data folder and its settings) and on Android for debug builds (through `run-as`). On release builds and physical iPhones, graphene says so and runs the setup steps before each flow instead.
- On iOS simulators the app's keychain items are saved and put back too (the items of its own access groups, `<TEAM>.<bundle id>`), so a flow that signs out does not sign out the flows after it. Items in a keychain group shared with other apps under another name are not included.

## Self-healing

When a replayed step's element is not on the screen (a label or id changed), graphene waits up to 2.5 s for it, then looks for it by the step's other attributes (an id that stayed while the text changed, or the other way round) or a close text match ("Accesibility" → "Accessibility"). If there is exactly one clear candidate, it taps that, and rewrites that one step in the flow file, keeping the rest of the file and its comments as they are:

```yaml
  # healed by graphene on 2026-12-09: was text="Sign in" id=login
  - tap: { text: "Log in", id: "login" }
```

Only taps, long presses and typing into a field are healed. Assertions never are: a changed text there may be the bug.

### Renamed buttons

"Add" and "Put in basket" have nothing in common as texts, so a close match cannot find a button that was renamed like that. graphene tells it, without AI, from two things:

1. **The last run that passed.** When a flow passes, graphene keeps what each step touched and which other controls were on that screen (`.graphene/known/`). If "Add" is gone later, most of the screen is as it was, and one new button of the same kind is in its place or of its size, that is the button.
2. **The app's git history.** For a flow that never passed here, graphene looks for the change that took the text out of the code (`git log -S`, in `source_dirs` or the project) and for the text that was put in its place. If one button on the screen has that text, that is the button.

With two candidates graphene does not guess: the step fails and the report lists what is on the screen. What was already on the screen beside the old button is never taken for it ("Add to list" is not the renamed "Add"), and neither is the opposite ("Check out" is not a close match of "Check in").

A renamed button that pays, sends, deletes or the like (graphene knows the words in the most common languages; `explore.avoid` adds yours) is not pressed either way: it may do at once what the old one only led to ("Pay now" opened a choice, "Pay $10" pays). The step fails and its error names the new button, so that you can change the step.

After an intended rename, run the flow once and look at the change graphene made to the file. `git diff` shows it, with the old name in a comment.

### Fixed positions

`tap: { point: "11%,60%" }` says where to touch, not what. After a redesign another button may be there. So graphene keeps what was at the position when the flow last passed, and on the next runs:

- the same control is still there: it is touched;
- it has moved: graphene touches it where it is now, and names it in the flow file instead of the position;
- it is gone, and a different control is at the position: the step fails with both names, and nothing is touched.

A flow that has not passed yet has nothing to compare with. The log then says what is at the position (`at this position: "Delete"`), and if the next step fails, so does its error. Name the element wherever it has one. For the keyboard use `hide_keyboard`.

When graphene cannot find a clear candidate, that flow stops there and the run goes on with the next flow: nothing waits for a person or an AI. The step is listed in the run summary and in the run's analysis (`graphene results`) under *Flows to repair*, with the elements that were on screen and a screenshot, so the flow can be fixed afterwards by editing that one step (or reported as a bug if the control is really gone). The analysis ends with the command that re-runs just those files.

An AI driving over MCP can also repair the last such step on the device: it performs it with `graphene_act` on the right element, graphene writes that element into the step, and the flow continues with `graphene_run_flow {path, from_step}`. `flows.heal: false` turns healing off.

## Plain-English scenarios

Files ending in `.md` or `.txt` are scenarios. `# Title`, `Feature: X` and `Scenario: Y` lines set metadata. Every other line, numbered item, sentence, or clause joined by "then", ", and" or "and <verb>" becomes a step. Phrases that compile without AI include:

- open / launch the app (fresh) · close the app
- tap / click / press / select **X** (`X button`, `the X tab` …)
- the first / second / third **X** · **X** next to **Y** · **X** twice · **X** 3 times
- go to **X** · open **X** · go to the **X** page (a tap on it)
- enter / type **"text"** into **Field** · fill **Field** with **"text"** · set **Field** to **"text"** · clear **Field** · search for **x** (a single word or an address needs no quotes)
- verify / check / make sure **X** is shown / visible / displayed · I should see **X** · the screen shows **X**
- verify / check **total** is **$24.00** · the **cart** shows **1 item** · **X** is disabled / enabled / checked / selected
- **X** is not shown · make sure I don't see **X** · verify no errors are shown
- scroll down / up · scroll (down) to **X** · swipe left/right
- wait 2 seconds · wait for **X** (to appear)
- go back · go home · press enter
- take a screenshot (of **name**) · open link **url**
- check that the API **/path** returns **200**

Quote exact UI text (`'Sign in'`) for the most reliable matching.
