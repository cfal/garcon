# CI change planner

Run `bun run ci:plan` from the repository root to see the checks selected for your branch. The planner compares the working tree with the merge base of HEAD and `origin/main`. It includes staged edits, unstaged edits and non-ignored untracked files.

- Use `bun run ci:plan --json` for the versioned plan, file classifications and reasons.
- Use `bun run ci:plan --base A --head B` to compare B with the merge base of A and B.
- Use `bun run ci:plan --full` to select all checks.

The planner only reports decisions. Server tests and change guards always run separately. Site and native app workflows maintain their own path filters. Scenario selection is pending catalog integration.

## Changing a rule

In `scripts/ci-policy.ts`, the first matching path rule sets the base class. Additional rules capture shared inputs such as Rust tests that Knip reads and server suites used by platform jobs. The planner unions checks across classes and paths. Both sides of a rename count. A macOS marker in either version of a changed Rust file adds the Darwin build.

Unrecognized paths select every check. Changes under `.github/` or to `scripts/ci-*.ts` force full scope. Run `bun test scripts/__tests__/ci-plan.test.ts` after updating the policy. The tests check tracked paths, external Rust inputs and platform workflow dependencies.

## GitHub Actions

Run `bun scripts/ci-plan.ts --github` on the tested pull request merge commit with checkout depth at least two. The planner requires both parents to be available before comparing HEAD with its first parent. Other events and `CI_PLAN_FULL=true` select every check. The command appends decisions to the step summary and writes check flags, the combined integration flag and scenario IDs to the step outputs.

A skip requires a successful plan and an explicit false flag. Browser lanes need the production web build even when distribution builds are excluded. Integration typechecking must run independently of the server matrix.
