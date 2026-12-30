# Security

## Reporting a vulnerability

Please use **GitHub private vulnerability reporting** (Security → Report a vulnerability) rather than a public issue. We aim to respond within 7 days.

## Things to know

- **Local CA.** `network.capture: proxy` creates a CA under `~/.graphene/ca/` (or `$GRAPHENE_HOME/ca`). The private key is written with `0600` permissions. Install the CA only on **test** devices and simulators, never on a personal phone, and delete the folder to revoke it.
- **The proxy listens on `127.0.0.1` only.** Android devices reach it through `adb reverse`.
- **Redaction.** Secrets are masked in every saved call: the headers in `network.redact_headers`, and every header, field and address parameter named like a credential. Personal data in bodies (names, email addresses) is saved unless you name its fields in `network.redact_fields`, and screenshots show what the screen shows: use test accounts, and look through a run folder before you share it.
- **`ios_system_proxy`** changes the macOS system proxy for the duration of a run and restores it at the end. If graphene is killed mid-run, turn it off in System Settings → Network.
- **Built-in AI agent.** When enabled, it sends screen text and screenshots to the configured model provider. It is off unless credentials are configured. MCP use sends data only to your harness's own model.
