# Network capture & triage

## Modes

**`logcat`** (Android default under `capture: auto`) parses OkHttp's `HttpLoggingInterceptor` output and needs no device setup:

```kotlin
if (BuildConfig.DEBUG) {
    client.addInterceptor(HttpLoggingInterceptor().apply { level = HttpLoggingInterceptor.Level.BODY })
}
```

**`proxy`**: a built-in HTTP/1.1 MITM proxy captures every request with full bodies.

1. `graphene ca --install -p android` pushes the CA and opens Security settings, where you install it as a CA certificate. For iOS simulators, `graphene ca --install -p ios` adds it to the simulator keychain.
2. Android debug builds must trust user CAs:
   ```xml
   <!-- res/xml/network_security_config.xml -->
   <network-security-config>
     <debug-overrides><trust-anchors><certificates src="user"/></trust-anchors></debug-overrides>
   </network-security-config>
   ```
3. Set `network.capture: proxy`. Android traffic is routed automatically (`adb reverse` plus the global proxy setting, restored after the run). iOS simulators need `network.ios_system_proxy: true`. Physical iPhones need a manual Wi-Fi proxy pointing at the Mac.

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

API findings get `api/GF-xxx/request.http`, `response.http`, `curl.sh`, `exchange.json` and `why.txt`. Headers in `redact_headers` are masked, and so are the values of body fields named like secrets (`pin`, `password`, `otp`, `cvv`, `token`, `secret`, `key`, …). Other body values are kept, so use test accounts.
