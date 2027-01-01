# Checking a change

Run these commands from the repository root after installing dependencies with `bun run setup` and `bun run setup:integration`. For the Lightpanda lane, set `LIGHTPANDA_BIN` to the Lightpanda executable. For website changes, also run `bun install --cwd docs/website --frozen-lockfile`.

- `bun run ci:plan` explains the selected checks, omissions, scenarios and reproduction commands. Use `--json` for machine-readable output.
- `bun run ci:fast` checks the touched areas and stops at the first failure. It limits direct web linting to 100 files, Rust checks to two changed crates and focused tests to six files. It prints omissions. Workspace manifests can require a wider check.
- `bun run ci:affected` runs the server checks, review gates and selected local commands. Browser checks share one production build. The command lists macOS, Windows and live-provider work left to CI. Linux distribution and lint checks need the corresponding toolchains.
- `bun run ci:report` shows where the last 50 pull request revisions spent their time: waiting for runners, running, retries and the checks that finished last.

By default the comparison starts at the merge base with `origin/main` and includes staged, unstaged and non-ignored untracked files. Pass `--base A --head B` to select paths from the merge base of A and B through B. Tests run on the current checkout. Review gates inspect commits. Use `--full` with `ci:plan` or `ci:affected` to select everything.

## Pull requests

Add the **`full-ci`** label to force every check on the next push, or close and reopen the PR after adding it. Workflows ignore label events so unrelated labels do not restart CI. A plain rerun keeps the original label list. Other events use a full plan. Each workflow still controls which events it handles.

The planner compares the tested merge commit with its first parent. Both parents must be available. Renames count at both paths. Checks accumulate across files.

| Change | What it adds |
| --- | --- |
| Prose | No extra checks unless a build or test reads it. |
| Website, native app, Docker files and workflows that run no planned check | No extra checks. They have workflows of their own. |
| Web app | Web checks, all three browser lanes, UI acceptance and search at scale. The search gate loads the web search store and test app modules. Unit tests usually need only web checks. |
| Rust source or shared contract | Server matrix, search, live providers, browser and web checks, acceptance, Rust tests and lint, Linux distribution and platform smoke tests. macOS paths or markers in either revision add Darwin distribution. |
| Tests and fixtures | Owning suites and their consumers. Knip also reads Rust, integration, script and native sources. Helpers that only browser tests use select the browser lanes. Other integration helpers can affect every browser, server and platform lane. |
| Packaging, other workflows, planner or unclassified paths | Every check. Uncertainty cannot authorize a skip. |

Server tests and change guards always run on PRs. Only an explicit `false` allows a gated job to skip. A selected job checks that planning and its prerequisite builds succeeded. A failed plan fails the required checks. A cancelled run cannot satisfy the ruleset. Web tests and Rust lint plan inside their jobs. The build summary verifies selected builds succeeded and excluded builds skipped.

## Check names

| Check | Workflow | Job | Protects |
| --- | --- | --- | --- |
| `server-tests` | Server Tests | `server-tests` | Script, contract and parity tests, server and integration types |
| `change-guards` | Code Health | `change-guards` | Protocol and translation review |
| `web-tests` | Web Tests | `web-tests` | Types, translations, lint, unused code and unit tests |
| `build-exe` | Build Executable | `build-check` | Selected Linux and Darwin packages |
| `rust-lint` | Rust Lint | `rust-lint` | Formatting, dependencies and Clippy |
| `rust-parity` | Rust Parity | `rust-parity` | Rust tests, recorded cases and executor interoperability |
| `release-checks` | Rust Parity | `release-checks` | Release binaries, CLI isolation and provider regressions |
| `macos-smoke` | Rust macOS Smoke | `macos-smoke` | Native processes and IPC |
| `windows-smoke` | Rust Windows Smoke | `windows-smoke` | Windows process and IPC behaviour |
| `Server protocol integration` | Integration Tests | `server-integration` | Local and both remote dial directions |
| `transcript-search-scale-gate` | Integration Tests | `transcript-search-scale-gate` | Search at scale |
| `Lightpanda E2E` | Integration Tests | `lightpanda-e2e` | Browser journeys |
| `Chromium E2E` | Integration Tests | `chromium-e2e` | All Chromium shards |
| `WebKit E2E` | Integration Tests | `webkit-e2e` | WebKit behaviour |
| `UI acceptance` | Integration Tests | `acceptance` | Visible outcomes and playable clips |
| `Live Claude conformance`, `Live Codex conformance`, `Live OpenCode conformance` | Integration Tests | `claude-live`, `codex-live`, `opencode-live` | Credential-backed provider behaviour |

## Acceptance and nightly checks

The [catalog](../integration-tests/acceptance/catalog.ts) maps changed paths to journeys. Harness changes and full plans without product changes include the baseline. The plan lists coverage gaps and any scenarios beyond the six-clip limit. Look for individual WebM links in the job summary and the PR comment. Pull requests that run the Native App workflow also get recordings of its Linux, Android, iPhone and iPad smoke tests, linked from a second comment. To reproduce, run `bun run build`, then `bun run acceptance --record --scenario ID`. Use `bun run acceptance --list` for IDs.

Nightly workflows explore browser interactions with Bombadil, run Rust property tests and exercise sustained transcript search. These complement the PR checks.

## Adding a path

In [ci-policy.ts](../scripts/ci-policy.ts), put specific rules before broad ones. The first match assigns the base class. Add rules for other consumers, including compiled files and fixtures. Map UI effects in the catalog. Add a case in [ci-plan.test.ts](../scripts/__tests__/ci-plan.test.ts) and run `bun test scripts/__tests__/ci-plan.test.ts`. Check the plan for mixed changes and deletions.

## Administrators

Besides the checks it already names, the `main` ruleset should require `Chromium E2E`, `WebKit E2E`, `rust-parity`, `release-checks`, `change-guards`, `macos-smoke` and `UI acceptance`. Add a name only after the check has reported on a real pull request: a required check that never reports blocks every merge.

To rename a required check, publish both names together. Verify the new result on a real PR, require the new name, remove the old requirement, then retire the old job.
