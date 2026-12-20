## App testing (graphene)

Use **graphene** to test the web app in an installed browser, or the Android/iOS app on a connected device, emulator or simulator. Prefer its MCP tools (`graphene_*`) when available; otherwise use the CLI with `--json`:

- Plain-English scenario: `graphene test "<scenario>" --json`
- Test cases: `graphene run .graphene/flows --json` (YAML flows or `.md` scenarios); `--split` shares them between every booted device and runs them in parallel; a failed flow runs once more on another device, and if it passes it is listed as `flaky`, not failed
- No test cases: `graphene explore --focus "<feature>" --json`; it also updates `.graphene/map.md` (each screen, its elements, the way there)
- "Test <feature>" means every flow of it, unless the user names one: `graphene coverage "<feature>"` names the flows without a test, controls no test used and buttons in the code no test reached. Write the missing tests, and say which flows stay untested and why. Ask before running tests that pay, delete or change an account
- Fastest: write flows from `.graphene/map.md` and the app's code (shared sign-in steps in `.graphene/setup/<name>.yaml`, named with `setup: <name>`), run them all in one command, then read the analysis in its `--json` output (`analysis`)
- PDF for a feature: add `--pdf --feature "<feature>"`, or `graphene report <run-dir> --feature "<feature>"`
- Current screen: `graphene inspect`
- Several agents at once (any harness, or the CLI): each run takes a device no other graphene run is using; over MCP, pass the `session` id from `graphene_start` to every call. `graphene devices` shows which devices are free
- Other device settings: `--variants dark,large-text`; several devices: `-d "<device>,<device>"`
- After fixing an issue: rebuild and install the app, then `graphene verify GF-xxx --json` (verified, still present or not reached)
- What changed since the previous run: `graphene compare --json`

Results for people are in one workbook, `graphene-results.xlsx` in the project folder (test cases with status and evidence, defects, every run). For you: `graphene results` prints the newest run's analysis (findings by root cause, what is new since the last run, flows to repair, what to re-run) and `graphene results GF-xxx` one issue in full. Client issues include a fix prompt and can be fixed in this repo; backend issues are flagged with request/response logs under `api/GF-xxx/` and must be reported to the API team, not patched in the app.
