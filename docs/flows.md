# Flow steps

A flow is YAML with `name`, optional `feature`, `env`, `continue_on_failure` and `steps`. A bare list of steps also works. `${VAR}` is expanded from `env:` first, then from the process environment.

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
| `{ point: "50%,80%" }` | screen coordinates (absolute or %) |

## Steps

| Step | Example |
|---|---|
| launch | `- launch` · `- launch: { clear_state: true }` |
| stop | `- stop` |
| install | `- install: app/build/app.apk` |
| tap | `- tap: "Sign in"` |
| long_press | `- long_press: { id: message }` |
| input / type | `- type: "hello"` (focused field) · `- input: { into: "Email", text: "a@b.c", clear: true, enter: false }` · `secret: true` masks the text |
| keypad | `- keypad: "${APP_PIN}"` taps each key on an on-screen keypad (PIN pads, calculators) |
| swipe | `- swipe: up` (finger direction) · `- swipe: { from: "50%,80%", to: "50%,20%", duration: 300 }` |
| scroll | `- scroll: down` (content direction) |
| scroll_to | `- scroll_to: "Privacy policy"` · `{ target: …, direction: down, max: 10 }` |
| back / home / enter | `- back` |
| press | `- press: delete` |
| wait | `- wait: 2s` · `- wait: 500ms` |
| wait_for | `- wait_for: { text: "Home", timeout: 15s }` |
| assert_visible | `- assert_visible: "Welcome"` |
| assert_not_visible | `- assert_not_visible: { contains: "error", timeout: 2s }` |
| expect_api | `- expect_api: { url_contains: /login, method: POST, status: 200 }` |
| check_ui | `- check_ui` (runs every UI check now, even on a screen already checked) |
| screenshot | `- screenshot: "cart with 2 items"` |
| open_link | `- open_link: "myapp://orders/42"` |
| note | `- note: "Starting guest checkout"` |

### PINs, passwords and other secrets

Keep them out of flow files: reference a variable, e.g. `keypad: "${APP_PIN}"` or `input: { into: Password, text: "${APP_PASSWORD}" }`. graphine looks for `${NAME}` in the flow's `env:`, then its own environment, then (macOS) the Keychain item with service `graphine` and account `NAME`. The Keychain is the easiest place for a PIN: store it once with `security add-generic-password -U -s graphine -a APP_PIN -w` (it prompts for the value), and it works even in an AI harness that started graphine before you set anything. Typed text whose variable name contains PIN, PASS, SECRET, OTP, TOKEN, KEY or CVV is masked as `••••••` in step names, findings, fix prompts and reports, and so is every `keypad` step. Add `secret: true` to mask any other input.

### Screens hidden from accessibility

Some UI is not in the accessibility tree: secure PIN pads, games, canvases, some cross-platform views. When a text selector finds nothing there, graphine looks for the text in a screenshot with macOS text recognition (Vision) before waiting it out. On phone-style keypads, digits it cannot read are placed from the keypad grid, but only when the digits it did read sit on the standard 1-2-3 layout; shuffled keypads are never guessed. The first recognition on a machine loads the model (~30-50 s, done in the background when a session starts); after that a read takes ~0.2 s. `GRAPHINE_OCR=0` turns it off.

On failure the remaining steps are skipped (marked `skipped`), unless `continue_on_failure: true`.

## Recorded flows

When an AI drives graphine over MCP, or you run a plain-English scenario, the session is saved as a flow when it finishes: `graphine/flows/<feature>.yaml` (or the run name). The next run is `graphine run graphine/flows/<feature>.yaml`: no AI, the same steps every time, and a few seconds instead of minutes.

- Each tapped element is saved by a selector that finds it again: its id and text together when it has both, otherwise its text or description, or a relative point for unlabelled icons. Text with digits (amounts, counts, dates) is left out when there is an id.
- Text typed from a variable is saved as the variable (`${APP_PIN}`), never its value. A secret typed without a variable is saved as `${APP_SECRET}`, and a keypad entry as `${APP_PIN}`. The file's header says which to set.
- Recordings start with `stop` and `launch`, so a replay begins from a fresh app start (data and logins are kept).
- An existing flow is never overwritten: the recording is then kept as `recorded-flow.yaml` in the run folder.
- Exploration and smoke tests are not recorded. Turn recording off with `flows.record: false`, or per session with `graphine_finish {save_flow: false}`.

## Self-healing

When a replayed step's element is not on the screen (a label or id changed), graphine waits up to 2.5 s for it, then looks for it by the step's other attributes (an id that stayed while the text changed, or the other way round) or a close text match ("Accesibility" → "Accessibility"). If there is exactly one clear candidate, it taps that, and rewrites that one step in the flow file, keeping the rest of the file and its comments as they are:

```yaml
  # healed by graphine on 2026-12-09: was text="Sign in" id=login
  - tap: { text: "Log in", id: "login" }
```

Only taps, long presses and typing into a field are healed. Assertions never are: a changed text there may be the bug.

When graphine cannot find a clear candidate and an AI is driving over MCP, `graphine_run_flow` stops there and tells it which step to redo. The AI performs that step with `graphine_act` on the right element, graphine writes that element into the step, and the flow continues with `graphine_run_flow {path, from_step}`. If the control is really gone, it is a bug, and the flow stays as it is. `flows.heal: false` turns healing off.

## Plain-English scenarios

Files ending in `.md` or `.txt` are scenarios. `# Title`, `Feature: X` and `Scenario: Y` lines set metadata. Every other line, numbered item, sentence, or clause joined by "then", ", and" or "and <verb>" becomes a step. Phrases that compile without AI include:

- open / launch the app (fresh) · close the app
- tap / click / press / select **X** (`X button`, `the X tab` …)
- enter / type **"text"** into **Field** · fill **Field** with **"text"** · search for **x**
- verify / check / make sure **X** is shown / visible / displayed · I should see **X** · the screen shows **X**
- **X** is not shown · make sure I don't see **X** · verify no errors are shown
- scroll down / up · scroll (down) to **X** · swipe left/right
- wait 2 seconds · wait for **X** (to appear)
- go back · go home · press enter
- take a screenshot (of **name**) · open link **url**
- check that the API **/path** returns **200**

Quote exact UI text (`'Sign in'`) for the most reliable matching.
