# Network capture & triage

## Modes

**`logcat`** (Android default under `capture: auto`) parses OkHttp's `HttpLoggingInterceptor` output and needs no device setup:

```kotlin
if (BuildConfig.DEBUG) {
    client.addInterceptor(HttpLoggingInterceptor().apply { level = HttpLoggingInterceptor.Level.BODY })
}
```

**`proxy`**: a built-in HTTP/1.1 MITM proxy captures every request with full bodies.

1. `graphene ca --install -p android` pushes the CA and opens Security settings, where you install it as a CA certificate. For iOS simulators, use `graphene setup-capture` (below).
2. Android debug builds must trust user CAs:
   ```xml
   <!-- res/xml/network_security_config.xml -->
   <network-security-config>
     <debug-overrides><trust-anchors><certificates src="user"/></trust-anchors></debug-overrides>
   </network-security-config>
   ```
3. Set `network.capture: proxy`. Android traffic is routed automatically (`adb reverse` plus the global proxy setting, restored after the run). Physical iPhones need a manual Wi-Fi proxy pointing at the Mac.

### iOS simulators: one command

```sh
graphene setup-capture            # every booted simulator, or -d "iPhone 17"
```

It trusts graphene's CA in the simulator and remembers that it did. From then on, every run on that simulator captures API calls with no other setting (`network.capture: auto`):

- Simulators share the Mac's network, so graphene points the Mac's HTTP and HTTPS proxy at itself for the length of the run, on the active network service (Wi-Fi, Ethernet…).
- Only simulator traffic is captured. graphene checks which process opened each connection; connections from other Mac apps (your browser, Slack…) are passed straight through, never decrypted or recorded. Local addresses (`localhost`, `*.local`, `127.0.0.1`, `169.254/16`) bypass the proxy entirely.
- A backend on the same Mac, reached by the Mac's own network address (`http://192.168.1.20:8080`), is not captured either: macOS sends connections to its own addresses past any proxy. Use a hostname that resolves to it. graphene notes at the end of a run which servers the app reached without the proxy.
- The Mac's proxy settings are saved before the change and put back exactly when the run ends. If graphene is killed or crashes, a small watchdog process restores them within a few seconds. If even that was stopped (say, the Mac lost power), the next graphene command restores them. `graphene doctor` shows whether a restore is pending and which simulators are set up.
- Several simulators can capture at once, each in its own run. The run that has the Mac's proxy keeps its own simulator's calls and hands each other simulator's connections to the run testing that simulator (runs register in `~/.graphene/capture/`), which records them and applies its own `network:` conditions. A simulator no run is testing passes through untouched. When the run with the proxy ends, one of the others takes it over within a second.

If the Mac's proxy cannot be changed (for example, a managed Mac), the run continues without capture and its notes say why.

### Simulating bad networks

In proxy mode, `network:` steps change what the app sees (see [flows](flows.md#network-conditions)): `offline` closes every connection, `slow`/`3g`/`2g` delay and throttle responses, and `{ fail: "/path", status: 503 }` answers matching requests with an error without contacting the server. Requests answered by graphene this way are marked `injected` and never reported as backend issues. Over MCP the same thing is `graphene_act {action: "network", text: "offline"}` (or `"3g"`, `"fail:/v1/feed:503"`, `"online"`).

`graphene proxy` runs the proxy on its own and prints calls as they happen, which is handy for physical devices.

Not decrypted (add these hosts to `passthrough_hosts`): certificate-pinned hosts, WebSockets, gRPC/h2-only clients and streaming responses (SSE).

## Triage rules

| Observation | Owner | Severity |
|---|---|---|
| 5xx | backend | high |
| 5xx whose error names a field the app did not send (or sent empty) | client | high |
| No response / timeout | backend | high |
| DNS, TLS or cleartext error | client | high |
| 401/403 without auth header | client | high |
| 401/403 with credentials | backend (verify token) | high |
| 404 with `null`/`undefined`/`{` in path | client | high |
| 404 otherwise | backend | medium |
| 405 | client | medium |
| 400/409/413/415/422 | client (invalid payload) | medium |
| 400/409/422 whose message describes a server failure ("internal error", "exception", "try again later") | backend | high |
| 429 | backend | medium |
| 2xx, JSON content-type, unparsable body / HTML | backend | high |
| 2xx whose body reports a failure (`success: false`, `status: "FAILURE"`, a non-empty `error`/`errors`, an `errorCode` other than 0) | backend if the message blames the server, client if it names a missing field, else unknown | medium |
| 2xx slower than `slow_ms` | backend (performance) | low |

Correlation: when a step fails or the UI shows an error message while a backend failure happened in the same or the previous step, that finding is also attributed to the backend and links the API finding (`related`).

## Why it failed

For every failed call graphene reads both bodies and writes what it found into the finding ("Why it failed"), `api/GF-xxx/why.txt` and `graphene_network`:

- **What the server said:** the error message and code from the response body. That can be JSON, including nested `error` objects and `errors[]` lists, an HTML error page (its title) or plain text. Hints from `WWW-Authenticate` and `Retry-After` are added too.
- **What the app sent:** the request fields that the error names, from structured validation errors (`errors[].field`, `param`, `loc`, Rails-style `{"errors": {"email": [...]}}`) or field names in the message, with the value the app sent or "did not include".
- **Whose fault:** that analysis refines the owner, as in the table above.

The finding's title ends with the server's message, e.g. `Request rejected (422): POST /orders: "amount must not exceed 5000"`.

API findings get `api/GF-xxx/request.http`, `response.http`, `curl.sh`, `exchange.json` and `why.txt`. They are written without secrets, and without the personal data you name (below).

## Secrets and personal data in saved calls

**Secrets are always masked.** That is the value of every header in `redact_headers` or named like a credential (`auth`, `token`, `session`, `signature`, `secret`… in its name; only the word `Bearer` or `Basic` is kept), and of every field and address parameter named like a secret (`pin`, `password`, `otp`, `cvv`, `token`, `secret`, `key`, …). Bodies can be JSON (also cut off, or inside a string), forms, multipart, XML or plain text.

**Personal data is replaced when you name its fields:**

```yaml
network:
  redact_fields: [name, email, phone, customer.address]
```

```
POST /orders                                        →  422
{"email": "<email-1>", "amount": 6000}                 {"message": "<email-1> is blocked"}
```

- The same value has the same placeholder in the request, the response and the other calls of the run, so you can still see that two values are the same, or that they differ. The numbers start again each time graphene is started, and the values behind them are saved nowhere.
- An entry is the whole name of a field, however it is written (`billing_email` is also `billingEmail`), or the end of its path (`customer.address`). `*` stands for the rest of a name: `"*email*"`. Everything inside a named object or list is replaced.
- A value that was found is also replaced where it is repeated without its name: in the server's message, in an address. A value shorter than 4 characters is not, and neither is part of one (a first name, when the field held the full name).
- An empty value and `null` are kept, as they are often why a call failed.
- It covers everything that graphene writes or shows about a call: the files under `api/`, `api.json`, findings, reports, published issues, and what AI agents read through `graphene_network`.

**Not covered:** screenshots and videos, texts read from the screen, what the test itself types (its steps say so; name a variable like a secret to mask it), and the app's own logs. For those, use a test account.

## API changes between runs

Each run saves `api.json`: every call's method, endpoint (ids such as `/orders/1234` become `/orders/{id}`), status, time and the shape of its JSON response (field names and types, not values). The next run of the same test is compared with it, and the Changes sheet of the workbook lists calls that are new, gone, slower, or whose status or response shape changed ("`GET /v1/profile`: field `address.city` removed"). A changed shape is often why a screen breaks after a backend deploy.

## Security checks

With `checks.security: true` (the default), graphene looks for:

| Check | How |
|---|---|
| Secrets in app logs | The app's own logs during the run (Android logcat for the app's processes; iOS simulator unified log and console) are searched for what was typed into secret fields, JWTs, `Bearer` tokens, AWS keys, private keys, `password=…` pairs and valid card numbers. A short PIN only counts next to a word like "pin" or "password", so ordinary numbers are not reported. The finding quotes the lines with the secret masked; the evidence file is under `security/` |
| Plain HTTP | Calls to non-local hosts over `http://` |
| Secrets in URLs | Tokens, passwords or keys in query strings, which end up in server and proxy logs |
| Sensitive screens in the app switcher | Android: a screen with a PIN or password field whose window does not set `FLAG_SECURE`, so its content shows in the recent-apps list and screen recordings |
