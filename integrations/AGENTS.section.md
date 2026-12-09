## Mobile app testing (graphene)

Use **graphene** to test the Android/iOS app on a connected device, emulator or simulator. Prefer its MCP tools (`graphene_*`) when available; otherwise use the CLI with `--json`:

- Plain-English scenario: `graphene test "<scenario>" --json`
- Test cases: `graphene run graphene/flows --json` (YAML flows or `.md` scenarios)
- No test cases: `graphene explore --focus "<feature>" --json`
- PDF for a feature: add `--pdf --feature "<feature>"`, or `graphene report <run-dir> --feature "<feature>"`
- Current screen: `graphene inspect`
- Other device settings: `--variants dark,large-text`; several devices: `-d "<device>,<device>"`
- After fixing an issue: rebuild and install the app, then `graphene verify GF-xxx --json` (verified, still present or not reached)
- What changed since the previous run: `graphene compare --json`

Results are in `test-findings/<run>/findings.md`. Client issues include a fix prompt (`fix-prompts/GF-xxx.md`) and can be fixed in this repo; backend issues are flagged with request/response logs under `api/GF-xxx/` and must be reported to the API team, not patched in the app.
