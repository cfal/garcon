# Controller-dials hybrid, cell 1

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, original worker and CLI.

[First report](server-controller-dials-hybrid.md). The 171 files consist of 101 equal, 15 differing, 17 unstable-original, 37 stale-golden, and one without a compared launch (`async-question-admission-interleavings`, no launch on either side). The unstable-original class covers 49 titles. No failed-both, skipped-both, partial-stack, or open trace-regression files.

## Original-side census

Controller-dials: 413 compared titles (408 strict), 11 not reproduced (10 strict); 137 stale strict titles not compared. No unexpected captured titles, pathless-exclusion collisions or missing original controller launches among the strict comparisons. Every row below is a left-side `TRACE DIFFERS` on controller-dials.

| Suite | Title | First difference |
| --- | --- | --- |
| claude-scripted-background-settle | keeps fork internals out of the main transcript through peer and task continuations | Embedded SDK agent output path contains the new fixture-root spelling on both stacks. |
| claude-scripted-background-settle | settles background work before queued input and preserves continuation output on reload | Same fixture-root spelling in shell task output on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding fork task | Same embedded agent output path on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding shell task | Same shell output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "" | Same embedded agent output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "[922k]" | Same embedded agent output path on both stacks. |
| garcon-agent-commands | resolves delegated inherited selection through the server and persistence | Child session-created reached the socket before capture closed, on both stacks. |
| pi-provider-failures | compacts an HTTP 413 overflow and continues the same turn | `postTokens` 1378 in golden, 1389 on both stacks. |
| pi-scripted-model | publishes a boundary when the pinned Pi CLI automatically compacts | `postTokens` 1378 in golden, 1389 on both stacks. |
| scripted-steering-conformance | uses queue position 0 as same-turn steering input exactly once | OpenCode queue marker normalized as `{{marker2}}` rather than `{{token1}}` on both stacks. |
| scripted-steering-conformance | uses queue position 1 as same-turn steering input exactly once | Same queue marker alias on both stacks. |

## Native-side classification

**Rejected-start terminal missing** (regression from `a2e991278`, fixed after the pin by `d960d327a`): original assertions pass, hybrid waits for a missing terminal in `antigravity-scripted-ledger` (established source after ACP refusal), `codex-optional-cli` (absent CLI / failed probe / installed override), `pi-scripted-ledger` (established source after failed new start), `shell-command-surrogate` (refused start/resume), `shell-deferred-surrogates` (persisted malformed schedule), and `shell-review-regressions` (source, cwd failure and incomplete export). Two trace-only witnesses pass on both sides: `opencode-scripted-ledger` (second create refused) and `pi-scripted-model` (rejects default model). In both, the original has deletion, processing idle and agent-run-failed; hybrid has deletion only. Paired XML and available failure logs are in `raw/server-controller-dials-hybrid/run-LhhiCJ/`; paired trace captures are in that cell's `comparison-traces/` subtree.

**Late frame at capture end (delegated child session-created)**: `garcon-agent-commands` model-only (right) and inherited-selection (both sides). The test captures until the model sees the parent outcome, not until the child frame reaches the socket. The Codex fixture needs a barrier that waits for the child frame.

**Accepted publication/order classes**: In `codex-scripted-ledger` (established source after another start fails), both sides emit C2 idle, failure and deletion; only the original repeats the identical idle after deletion (socket 1, original indices 35 and 39). In `scripted-agent-commands` (Codex model-only), the identical non-turn `agent-start-outcome` moves from after the terminal on original to before it on hybrid; both publish turn rows before completion (ADR-033).

**Previously declared**: `self-handoff` refuses migration of legacy counters on Rust under ADR-014. Shell surrogate “case no longer recorded” diagnostics apply standing RULES: Errors declarations for tests in other lanes, not new behavior. `opencode-scripted-persistence` startup status matched; its obsolete registry entry was removed after the pin by `c68ab849a`. The original-side golden mismatches table above is separate from native-only findings.
