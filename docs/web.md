# Testing web apps

graphene tests web apps and websites in the browser you already have: Chrome, Edge, Brave or Chromium. There is no browser driver to install and nothing to add to your app. Flows, plain-English tests, exploration, reports and the AI tools work as they do for phones.

## Set up

In your project's folder:

```sh
graphene init        # finds the app, its port and the command that starts it
graphene smoke       # opens it and checks the first page
```

`init` recognises the usual JavaScript tools (Next.js, Vite, Nuxt, Angular, Astro, Gatsby, Create React App and others), Django, Rails, Laravel, Phoenix, Flask and a plain `index.html`. It writes this to `.graphene/graphene.yaml`, where you can change it:

```yaml
app:
  web:
    url: http://localhost:3000     # or https://staging.example.com, or index.html
    start: npm run dev             # run when nothing answers at a local url, and ended after the tests
```

For a site that is already online, no project is needed:

```sh
graphene test "open the app and verify 'Sign in' is shown" --app https://staging.example.com
```

## Browsers and sizes

```sh
graphene devices                      # what is installed
graphene run all -d edge              # in another browser
graphene run all -d chrome-phone      # in a window the size of a phone's, with touch
graphene run all -d "chrome,chrome-phone"   # both, in one report
graphene run all --split              # several copies of the browser share the tests, never more than there are tests
graphene run all --headed             # watch it
```

Each run uses an empty profile, so your own tabs, logins and extensions are never touched. `launch: { clear_state: true }` starts again without cookies and stored data. Set `CHROME_PATH` for a browser in an unusual place.

## Steps for the web

Every step in [Flow steps](flows.md) works. These are the ones a web page needs most:

```yaml
name: Check out
feature: Checkout
steps:
  - launch: { clear_state: true }
  - open_link: /products?sort=price            # a path of the app, or a whole address
  - hover: "Account"                           # menus that open under the pointer
  - input: { into: "Email", text: "qa@example.com" }
  - select: { option: "Express", from: "Delivery" }
  - input: { into: "Date", text: "2030-05-17" }
  - drag: { from: "Task A", to: "Done" }
  - press: escape
  - assert_visible: "Order placed"
  - expect_api: { url_contains: /orders, method: POST, status: 201 }
```

- Fields are found by their label, placeholder or accessible name, also when the label is not tied to the field.
- graphene scrolls to what is further down the page, waits for a button that is still disabled, and says what covers an element that cannot be clicked.
- Between steps graphene waits until the page is done: loaded, nothing moving, no request on its way. If a page changes later than that and a step comes too early, set `timeouts.stable_ms` above 500, and that time is always waited.
- A check after a tap is about the page as it is once the server has answered: "refused is not shown" waits for the answer. A call that is never answered is waited for once.
- Frames (of other sites too), shadow DOM, `alert`/`confirm`/`prompt` windows and new tabs need no special steps.
- API calls are captured by the browser itself, without a proxy. `network: offline`, `slow` and `{ fail: "/api/cart", status: 503 }` work too.

## What it reports

Besides failed steps and server errors: JavaScript errors, missing files (404), images that do not load, pages wider than the window (the usual bug on phones), controls without a name, small touch targets, overlapping or cut-off text, and secrets in addresses.

Crash, click and timing reports to other companies (Sentry, Google Analytics and the like) are left out. When a host that is not on the page's own site and is named for it (`telemetry.…`, `logs.…`) does not take a report, that is one low finding. Name your own hosts in `network.backend_hosts` if one of them is yours.

## In CI

GitHub's runners have Chrome. With [graphene's action](integrations.md#github-action) that is the whole setup:

```yaml
- uses: jackson-kanchanapally/graphene@main
  with:
    tests: all
```

Elsewhere, install Chrome or Chromium. In a container whose user is not root, Chrome may need `args: ["--no-sandbox"]` under `app.web`.

## An example

[`examples/web`](../examples/web) is a small shop with its tests. Clone the repository and run `graphene run all` in that folder.

## Limits

Firefox and Safari are not supported. `-d chrome-phone` is Chrome in a phone's size, not a real phone. Sign-ins that refuse automated browsers (some Google and Microsoft pages) need a test login of your own app.
