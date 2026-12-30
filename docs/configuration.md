# Configuration reference

graphene looks for `graphene.yaml`, `graphene.yml`, `.graphene.yaml` or `.graphene/graphene.yaml` (where `graphene init` puts it) in the current directory and its parents (or `--config PATH`). Every key is optional. A key graphene does not know (a typo) is named when it starts, with the closest one it knows; one that was meant to redact personal data stops it, as nothing would be redacted. Paths are relative to the project folder (the folder holding the config, or holding `.graphene/`).

graphene keeps everything it writes in a project in the hidden `.graphene/` folder: runs, recorded flows, setup flows, the screen map and the examples. The folder has its own `.gitignore` that ignores everything in it, so nothing shows up in `git status` and your `.gitignore` is never changed. To share recorded flows with your team, add them once with `git add -f .graphene/flows`; git tracks them from then on. Projects set up before this folder existed keep using `test-findings/`, `graphene/flows/` and `graphene/setup/` while those folders exist, and graphene hides them from git the same way (a `.gitignore` of `*` in `test-findings/` and `graphene/`), unless git already tracks files in them because your team commits that folder. Delete that `.gitignore` to commit the folder. A commented template is in [`graphene.example.yaml`](../graphene.example.yaml).

| Key | Default | Description |
|---|---|---|
| `project` | app name | Shown in reports |
| `platform` | – | `android` / `ios` / `web` default when several devices are connected |
| `device` | – | Default serial / UDID / name. Preferred, not required: when another graphene run is using it, another device is taken (`-d` names one that must be used) |
| `app.android.package` | – | Android application id |
| `app.android.activity` | launcher | Activity to start |
| `app.android.apk` | – | Installed with `--install` |
| `app.ios.bundle_id` | – | iOS bundle id |
| `app.ios.app_path` | – | `.app` installed with `--install` |
| `app.web.url` | – | Address of a web app, or the path of an HTML file. See [web apps](web.md) |
| `app.web.start` | – | Command that starts the app's server, run when nothing answers at a local `url` and ended after the tests |
| `app.web.start_timeout_s` | 120 | How long the server may take to answer |
| `app.web.headless` | true | false, or `--headed`: show the browser's window |
| `app.web.viewport` | `1280x800` | Size of the page (`-d chrome-phone` has a phone's) |
| `app.web.ignore_https_errors` | on this computer only | Accept certificates nobody signed |
| `app.web.args` | `[]` | More arguments for the browser |
| `app.version` | – | Shown in reports |
| `source_dirs` | `[]` | The app's code, searched to point fix prompts at files and for buttons no test reaches (`graphene coverage`). `graphene init` fills it in |
| `output_dir` | `.graphene/runs` | Run folders |
| `timeouts.element_ms` | 8000 | Wait for elements |
| `timeouts.settle_ms` | 2000 | Max wait for the screen to stop changing |
| `timeouts.stable_ms` | 500 | How long the screen must stay unchanged to count as settled (longer than a screen transition). 30% of it once the screen has reacted to the action and nothing is mid-transition. A web page that is done (loaded, nothing moving, no request on its way) is not waited for that long; with a value above 500, it is |
| `timeouts.poll_ms` | 50 | Poll interval |
| `timeouts.launch_ms` | 15000 | Wait for the first screen after launch |
| `evidence.screenshots` | `on_issue` | `on_issue`: failed steps and steps with findings. `every_step`: a screenshot of every step (slower). `off`: none except `screenshot` steps and findings. `--screenshots every-step` on the command line, or `screenshots` in `graphene_start`, overrides it for one run |
| `evidence.annotate` | true | Box the element acted on |
| `evidence.pass_screenshot` | true | A screenshot of the screen each passing flow ends on, as the evidence of a passed test case |
| `evidence.video` | false | Film every flow into `videos/` of the run's folder (simulators, emulators and Android devices) |
| `network.capture` | `auto` | `auto` / `proxy` / `logcat` / `off` |
| `network.proxy_port` | 8899 | The first port tried: when another run has it, the next free one is used |
| `network.mitm` | true | Decrypt HTTPS in proxy mode |
| `network.backend_hosts` | `[]` | Only these hosts are triaged (empty = all) |
| `network.ignore_hosts` | analytics… | Never reported (substring) |
| `network.passthrough_hosts` | `[]` | Tunnelled without decryption |
| `network.slow_ms` | 3000 | Slow-response threshold |
| `network.logcat_tags` | OkHttp tags | logcat tags to parse |
| `network.redact_headers` | auth, cookies, api keys | Masked in saved calls, with any header named like a credential (`X-Auth-Token`, `X-Session-Id`…) |
| `network.redact_fields` | `[]` | Fields with personal data, e.g. `[name, email, customer.address]`: saved calls have placeholders such as `<email-1>` instead ([more](network.md#secrets-and-personal-data-in-saved-calls)) |
| `network.ios_system_proxy` | false | Capture iOS simulator traffic even without `graphene setup-capture` (normally it turns on by itself for simulators set up with it) |
| `network.macos_network_service` | `Wi-Fi` | Used when the active network service cannot be detected |
| `checks.enabled` | true | |
| `checks.accessibility` | true | |
| `checks.min_touch_target` | 40 | dp / pt |
| `checks.error_patterns` | common phrases | Regexes for visible error messages. Each is reported, and a step waiting for an element stops once one has stayed on screen for 2 s instead of waiting out its timeout |
| `checks.placeholder_patterns` | null, undefined, NaN… | Unbound-data markers |
| `checks.overlap` / `offscreen` / `blank_screen` | true | |
| `checks.security` | true | Secrets in app logs, plain HTTP, secrets in URLs, sensitive screens not hidden in the app switcher (see [network](network.md#security-checks)) |
| `checks.slow_screen_ms` | 5000 | A `wait_for` or `assert_visible` whose element takes longer than this to appear is reported as a slow screen, and so is a spinner that keeps turning that long (0 turns both off). A launch slower than 5 s is always reported |
| `checks.memory_growth_mb` | 150 | Memory growth over a run above this is reported |
| `flows.dir` | `.graphene/flows` | Where recorded flows are saved |
| `flows.record` | true | Save AI-driven sessions, and plain-English ones run with `--save`, as replayable flows once every step has passed |
| `flows.heal` | true | Heal replayed steps whose element changed, and update the flow file |
| `flows.setup_dir` | `.graphene/setup` | Where setup flows named by `setup:` are found (also a `setup/` folder next to the flow) |
| `flows.retry` | true | In a split run (`run --split`), run a failed flow once more, on another device when one is free; if it passes, report it as flaky instead of failed |
| `explore.max_actions` | 60 | |
| `explore.max_depth` | 6 | |
| `explore.max_minutes` | 10 | |
| `explore.avoid` | log out, delete, pay… | Never tapped |
| `explore.sample_text` | `graphene test` | Typed into empty inputs |
| `explore.focus` | `[]` | Keywords tapped first |
| `ai.provider` | `anthropic` | `anthropic` / `openai` (any OpenAI-compatible endpoint) |
| `ai.model` | `claude-opus-5-5` | |
| `ai.base_url` | – | Custom endpoint (e.g. `http://localhost:11434/v1`) |
| `ai.api_key_env` | – | Env var with the key (default `ANTHROPIC_API_KEY` / `OPENAI_API_KEY`; see `ai.ant_login`) |
| `ai.ant_login` | false | Use the token of `ant auth login`. Off by default, so a different `ant` on PATH (Apache Ant) is never run |
| `ai.effort` | model default | Anthropic effort level |
| `ai.max_steps` | 40 | |
| `ai.screenshots` | true | Send screenshots to the model |
| `ai.max_tokens` | 16000 | |

## `integrations`

Used by `graphene publish` and `--publish` (see [integrations](integrations.md#team-tools)).

| Key | Default | Description |
|---|---|---|
| `min_severity` | `medium` | Findings below this are not published as issues |
| `github_repo` | the repo `gh` sees | `owner/repo` |
| `github_labels` | `[graphene]` | Labels on new issues (skipped if the repo lacks them) |
| `jira_url` | `JIRA_URL` | e.g. `https://yourteam.atlassian.net` |
| `jira_project` | – | Project key, e.g. `APP` |
| `jira_issue_type` | `Bug` | |
| `jira_email` | `JIRA_EMAIL` | Account of the API token in `JIRA_TOKEN` |
| `slack_webhook_var` | `SLACK_WEBHOOK_URL` | Variable holding the Slack incoming-webhook URL |

Tokens and webhook URLs are never read from `graphene.yaml`: they come from the environment or, on macOS, the Keychain item with service `graphene` and the variable's name as account (`security add-generic-password -U -s graphene -a JIRA_TOKEN -w`). The Figma token of [`match_design`](design.md), needed only for links to Figma (not for its plugin or exported files), is `FIGMA_TOKEN`, found the same way.

## `report`

| Key | Default | Description |
|---|---|---|
| `workbook` | `graphene-results.xlsx` | One Excel workbook with every run (sheets Test Cases, Defects, Runs, Run History, Changes), rebuilt after each run. In the project folder, and kept out of git through the clone's `.git/info/exclude` (with Excel's `~$` lock file) unless git already tracks or ignores it. Empty for none. `graphene results --workbook` rebuilds it by hand |
| `markdown` | false | Also write the Markdown files of earlier versions into each run folder (`findings.md`, `findings.json`, `analysis.md`, `changes.md`, `devices.md`, `fix-prompts/`) |

## `report.pdf`

| Key | Default | Description |
|---|---|---|
| `title` | `{{feature}} — Test Report` | `{{feature}}` is what was tested: the feature, the one test, or for a run of tests of several features the project. Other placeholders: `{{project}} {{date}} {{platform}} {{app}} {{company}} {{run}}` |
| `subtitle`, `company`, `author` | – | Without a subtitle: the number of tests, the device and the date |
| `logo` | – | PNG / JPEG, in place of graphene's logo on the cover |
| `page_size` | `A4` | `A4` / `Letter` / `Legal` / `A3` |
| `primary_color` | `#0A0A0C` | Cover, test headers and tables. The default is graphene's black |
| `sections` | see below | Rendered in this order |
| `finding_fields` | `severity, category, owner, description, steps, evidence, fix_prompt, backend` | Per-finding content, in order. `screen` and `stack_trace` are also available |
| `step_screenshots` | false | Screenshot beside each step instead of a table |
| `screenshots_per_row` | 3 | Gallery layout |
| `max_log_chars` | 1200 | Request/response/stack excerpt length |
| `footer` | `{{project}} · Generated by graphene` | |
| `filename` | `report-{{feature}}.pdf` | Inside the run folder |
| `custom_sections` | `[]` | `{ title, body }` blocks rendered by the `custom` section |
| `sign_off` | Tested by, Reviewed by, Date | Signature lines |

Sections: `cover`, `summary`, `environment`, `custom`, `flows`, `backend_issues`, `sign_off` by default. `flows` is a section for each test, on a page of its own: its test case, why it failed, its steps, its issues and its screenshots. The summary lists the tests with their page, and leads to them when clicked. An issue of low severity gives the command for its fix prompt instead of the prompt. Also available, for the whole run at once: `test_steps`, `findings`, `fix_prompts`, `screenshots`.

## The terminal's look

In a terminal graphene writes in greys and keeps colour for what it says: passed, failed, how severe. While a step runs, the last row shows it and its time.

```sh
graphene theme             # the themes, as they look in your terminal
graphene theme midnight    # use one from now on
```

| Theme | |
|---|---|
| `graphene` | The default: greys, and the logo's green for passed. Made for dark and light backgrounds |
| `midnight` | Brighter, for dark backgrounds |
| `paper` | Deeper, for light backgrounds |
| `colorblind` | Blue for passed and orange for failed, instead of green and red |
| `terminal` | The sixteen colours your terminal is set to |
| `mono` | No colour, only bold and dim |

The theme is yours, not the project's: it is kept in `~/.graphene/theme.yaml`, where you can also change single colours of it:

```yaml
theme: midnight
colors:              # brand, strong, muted, accent, pass, warn, fail, info
  accent: "#FF9E64"  # or a colour of your terminal: red, bright-blue, gray, default
  pass: bright-blue
```

| Variable | |
|---|---|
| `GRAPHENE_THEME` | The theme for this terminal only |
| `NO_COLOR` | Any value: no colours |
| `GRAPHENE_COLOR` | `never`: plain text, as in a file. `always`: colours also in a file or a pipe |

Output that goes to a file, a pipe, CI or an AI agent is plain text without colours, and `--json` is always JSON. Every colour comes with a sign or a word that says the same.
