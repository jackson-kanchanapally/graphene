## Mobile app testing (graphine)

Use **graphine** to test the Android/iOS app on a connected device, emulator or simulator. Prefer its MCP tools (`graphine_*`) when available; otherwise use the CLI with `--json`:

- Plain-English scenario: `graphine test "<scenario>" --json`
- Test cases: `graphine run graphine/flows --json` (YAML flows or `.md` scenarios)
- No test cases: `graphine explore --focus "<feature>" --json`
- PDF for a feature: add `--pdf --feature "<feature>"`, or `graphine report <run-dir> --feature "<feature>"`
- Current screen: `graphine inspect`

Results are in `test-findings/<run>/findings.md`. Client issues include a fix prompt (`fix-prompts/GF-xxx.md`) and can be fixed in this repo; backend issues are flagged with request/response logs under `api/GF-xxx/` and must be reported to the API team, not patched in the app.
