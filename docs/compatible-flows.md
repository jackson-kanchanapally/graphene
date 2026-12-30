# Running Maestro flows

graphene runs [Maestro](https://maestro.dev) flow files as they are. Nothing is converted and the files are not changed, so a team can keep its suite, run it with either tool, and compare.

```sh
graphene run .maestro/                          # the folder's flows, as `maestro test .maestro/` picks them
graphene run .maestro/login.yaml -d "iPhone 17"
graphene run .maestro/ -e USERNAME=qa@example.com -e ENV=staging
graphene run .maestro/ --split                  # share the flows between every booted device, or copies of a browser for a website
```

No `graphene.yaml` is needed: the app is the flow's `appId`, or the website its `url` (`--app` overrides it). Every run also gets what graphene adds to any run: crash triage, API capture, UI, accessibility and security checks, screenshots as evidence, the results workbook and fix prompts.

Maestro and graphene flows can sit in the same project. A file is read as a Maestro flow when it has a header, a `---` line and a list of commands.

## What works

| | |
|---|---|
| **App** | `launchApp` (`appId`, `arguments`, `clearState`, `clearKeychain`, `stopApp`, `permissions`), `stopApp`, `killApp`, `clearState`, `clearKeychain`, `setPermissions`, `openLink` |
| **Touch** | `tapOn` (`repeat`, `delay`, `point`, also inside an element), `doubleTapOn`, `longPressOn`, `swipe` (direction, points, `from` an element), `scroll`, `scrollUntilVisible`, `back`, `pressKey` (all of Maestro's keys; volume and TV remote keys on Android only) |
| **Text** | `inputText`, `inputRandomText` / `Number` / `Email` / `PersonName` / `CityName` / `CountryName` / `ColorName`, `eraseText`, `copyTextFrom`, `pasteText`, `setClipboard`, `hideKeyboard` |
| **Checks and waits** | `assertVisible`, `assertNotVisible`, `assertTrue`, `extendedWaitUntil`, `waitForAnimationToEnd`, `takeScreenshot`, `assertScreenshot` (`cropOn`, `thresholdPercentage`), `startRecording`, `stopRecording`, `assertNoDefectsWithAI` (runs graphene's own checks, without a model) |
| **Flow control** | `runFlow` (file or `commands`, `env`, `when`), `repeat` (`times`, `while`), `retry`, `evalScript`, `optional`, `label`, `onFlowStart`, `onFlowComplete` |
| **JavaScript** | `runScript` (`env`, `when`), `evalScript`, any expression in `${…}`, `output` (functions too), `http`, `json()`, `console.log`, `maestro.copiedText`, `maestro.platform`, and the common kinds of `faker` data |
| **Device** | `setLocation`, `travel`, `setOrientation`, `setAirplaneMode`, `toggleAirplaneMode` (through the capture proxy), `addMedia` |
| **Selectors** | `text` and `id` (regular expressions), `index`, `point`, `enabled`, `checked`, `selected`, `focused`, `above`, `below`, `leftOf`, `rightOf`, `childOf`, `containsChild`, `containsDescendants`, `width`, `height`, `tolerance`, `traits` |
| **Workspace** | `config.yaml`: `flows` patterns, `includeTags`, `excludeTags`, `executionOrder.flowsOrder` |
| **Variables** | `env`, `-e`, the process environment, `${X \|\| "default"}`, `output.x`, `maestro.copiedText`, `maestro.platform`, `MAESTRO_FILENAME`, `MAESTRO_DEVICE_UDID` |

## What does not

A flow that uses one of these is refused with the name of the command, before its first step runs (so is one with a mistake in its JavaScript):

- `assertWithAI`, `extractTextWithAI`, the `css` selector.
- Websites (`url:`).

On a physical iPhone the screen cannot be filmed and app data, permissions and the keychain cannot be changed; such a step fails and says so.

## Scripts

Each `runScript` file runs on its own; what it puts on `output` is there for the rest of the flow, including functions. A script may take up to two minutes, and an HTTP request up to one. `faker` covers names, internet, address, number, phone, finance, company, lorem, commerce and a few more; a kind it does not know is an error that names it.

## Comparing with a picture

`assertScreenshot` looks for the picture next to the flow (`path` is relative to it). Take the pictures once, look at them, and commit them:

```sh
graphene run .maestro/ --update-screenshots
```

Later runs compare with them. The screen gets 3 s to look right, and when it does not, the step's screenshot shows what differs in red. Pictures belong to one kind of device: `path: "shots/${maestro.platform}-home.png"` keeps a set for each platform.

## Video

`startRecording: name` films until `stopRecording`, or until the flow ends, into `videos/name.mp4` of the run's folder. `evidence.video: true` in the [configuration](configuration.md) films every flow.

## What is different

- **No fixed waits.** A condition (`when: { visible: … }`) or an `optional` step is decided once the screen has been still for 1.5 s and shows no spinner, instead of after a full timeout. If something appears later than that on a still screen, wait for it with `extendedWaitUntil` first.
- **A tap waits until its target has stopped moving**, so it needs no `waitForAnimationToEnd` before it. Keep the ones you have; they cost next to nothing on a still screen.
- **A tap never goes to the keyboard.** When the keyboard covers the target, graphene hides it first.
- **Switches** are pressed on the switch, not in the middle of their row.
- `childOf`, `containsChild` and `containsDescendants` go by position on the screen: inside means within its bounds.
- A selector that matches nothing is not healed in the file, as graphene does for its own flows; the step fails and the report lists what was on the screen.
- graphene exits with 1 when a flow fails **or a check finds a serious problem** (a crash, a server error, `null` on the screen), even when every command passed.
