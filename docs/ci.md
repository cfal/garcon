# Checking a change

Pull requests run only the checks that their changed files need. [ci-policy.ts](../scripts/ci-policy.ts) maps paths to checks.

## Before pushing

Install the dependencies with `bun run setup` and `bun run setup:integration`, then:

- `bun run ci:plan` shows which checks CI will run for your change, why, and which UI journeys it will record.
- `bun run ci:fast` type-checks, lints and tests the touched areas and stops at the first failure. It covers up to two crates and six integration tests and names what it left out.

Both compare the working tree with the merge base on `origin/main`. `bun run ci:report` shows how long the last 50 pull request revisions waited for their required checks, and which jobs took the time.

## How the plan works

CI compares the tested merge commit with its first parent. The first class that `owns` a file decides its checks, every class that lists it under `also` adds its own, and the checks of all files add up. macOS-specific Rust is recognized by path or content. A file without an owner runs everything, as do pushes to `main` and tags.

A job is skipped only when the plan excludes it. The required checks fail when planning or a build they need fails, so a broken plan never lets a pull request through. `server-tests` and `change-guards` always run.

With the **`full-ci`** label, the plan selects every check from the next push on. Adding the label does not start a run by itself. The Docker and Native App workflows are not part of the plan: they run when a file on their own path lists changes.

When another check starts to read a file, list it there and add a case in [ci-plan.test.ts](../scripts/__tests__/ci-plan.test.ts). These tests also follow the imports of every lane and name missing entries.

## UI evidence

A change that can reach the UI, including a server change, records up to six [journeys](../integration-tests/README.md#ui-acceptance). One pull request comment links the clips and names changed areas that no journey shows. The Native App workflow records its Linux, Android, iPhone and iPad smoke tests and links them in a second comment.

## Required checks

The `main` ruleset should require `server-tests`, `change-guards`, `web-tests`, `build-exe`, `rust-lint`, `rust-parity`, `release-checks`, `macos-smoke`, `Server protocol integration`, `transcript-search-scale-gate`, `Lightpanda E2E`, `Chromium E2E`, `WebKit E2E` and `UI acceptance`. Add a name only after the check has reported on a real pull request: a required check that never reports blocks every merge. To rename one, publish both names together, switch the ruleset, then remove the old job.
