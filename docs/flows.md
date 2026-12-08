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
| input / type | `- type: "hello"` (focused field) · `- input: { into: "Email", text: "a@b.c", clear: true, enter: false }` |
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

On failure the remaining steps are skipped (marked `skipped`), unless `continue_on_failure: true`.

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
