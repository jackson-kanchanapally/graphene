## Mobile app testing (graphene)

Use **graphene** to test the Android/iOS app on a connected device, emulator or simulator. Prefer its MCP tools (`graphene_*`) when available; otherwise use the CLI with `--json`:

- Plain-English scenario: `graphene test "<scenario>" --json`
- Test cases: `graphene run .graphene/flows --json` (YAML flows or `.md` scenarios); `--split` shares them between every booted device and runs them in parallel; a failed flow runs once more on another device, and if it passes it is listed as `flaky`, not failed
- No test cases: `graphene explore --focus "<feature>" --json`; it also updates `.graphene/map.md` (each screen, its elements, the way there)
- Fastest: write flows from `.graphene/map.md` and the app's code (shared sign-in steps in `.graphene/setup/<name>.yaml`, named with `setup: <name>`), run them all in one command, then read the run's `analysis.md`
- PDF for a feature: add `--pdf --feature "<feature>"`, or `graphene report <run-dir> --feature "<feature>"`
- Current screen: `graphene inspect`
- Several agents at once (any harness, or the CLI): each run takes a device no other graphene run is using; over MCP, pass the `session` id from `graphene_start` to every call. `graphene devices` shows which devices are free
- Other device settings: `--variants dark,large-text`; several devices: `-d "<device>,<device>"`
- After fixing an issue: rebuild and install the app, then `graphene verify GF-xxx --json` (verified, still present or not reached)
- What changed since the previous run: `graphene compare --json`

Results are in `.graphene/runs/<run>/findings.md`; `analysis.md` groups them by root cause, marks what is new since the last run, lists flows to repair and the command that re-runs what failed. Client issues include a fix prompt (`fix-prompts/GF-xxx.md`) and can be fixed in this repo; backend issues are flagged with request/response logs under `api/GF-xxx/` and must be reported to the API team, not patched in the app.
