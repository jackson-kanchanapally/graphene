# Network capture & triage

## Modes

**`logcat`** (Android default under `capture: auto`) parses OkHttp's `HttpLoggingInterceptor` output and needs no device setup:

```kotlin
if (BuildConfig.DEBUG) {
    client.addInterceptor(HttpLoggingInterceptor().apply { level = HttpLoggingInterceptor.Level.BODY })
}
```

**`proxy`**: a built-in HTTP/1.1 MITM proxy captures every request with full bodies.

1. `graphine ca --install -p android` pushes the CA and opens Security settings, where you install it as a CA certificate. For iOS simulators, `graphine ca --install -p ios` adds it to the simulator keychain.
2. Android debug builds must trust user CAs:
   ```xml
   <!-- res/xml/network_security_config.xml -->
   <network-security-config>
     <debug-overrides><trust-anchors><certificates src="user"/></trust-anchors></debug-overrides>
   </network-security-config>
   ```
3. Set `network.capture: proxy`. Android traffic is routed automatically (`adb reverse` plus the global proxy setting, restored after the run). iOS simulators need `network.ios_system_proxy: true`. Physical iPhones need a manual Wi-Fi proxy pointing at the Mac.

`graphine proxy` runs the proxy on its own and prints calls as they happen, which is handy for physical devices.

Not decrypted (add these hosts to `passthrough_hosts`): certificate-pinned hosts, WebSockets, gRPC/h2-only clients and streaming responses (SSE).

## Triage rules

| Observation | Owner | Severity |
|---|---|---|
| 5xx | backend | high |
| No response / timeout | backend | high |
| DNS, TLS or cleartext error | client | high |
| 401/403 without auth header | client | high |
| 401/403 with credentials | backend (verify token) | high |
| 404 with `null`/`undefined`/`{` in path | client | high |
| 404 otherwise | backend | medium |
| 405 | client | medium |
| 400/409/413/415/422 | client (invalid payload) | medium |
| 429 | backend | medium |
| 2xx, JSON content-type, unparsable body / HTML | backend | high |
| 2xx slower than `slow_ms` | backend (performance) | low |

Correlation: when a step fails or the UI shows an error message while a backend failure happened in the same or the previous step, that finding is also attributed to the backend and links the API finding (`related`).

Backend findings get `api/GF-xxx/request.http`, `response.http`, `curl.sh` and `exchange.json`. Headers in `redact_headers` are masked; bodies are kept, so use test accounts.
