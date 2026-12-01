# Worker-dials hybrid, cell 3

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, original worker and CLI.

[First report](server-worker-dials-hybrid.md). The 171 files consist of 96 equal, 14 differing, 20 unstable-original (61 titles), 40 stale-golden, and one without a compared launch (`async-question-admission-interleavings`, no launch on either side). No failed-both, skipped-both, partial-stack, or open trace-regression files.

## Original-side census

Worker-dials: 395 compared titles (390 strict), 12 not reproduced (10 strict); 143 stale strict titles not compared. No unexpected captured titles, pathless-exclusion collisions or missing original controller launches among the strict comparisons. Every row below is a left-side `TRACE DIFFERS` on worker-dials.

| Suite | Title | First difference |
| --- | --- | --- |
| claude-scripted-background-settle | keeps fork internals out of the main transcript through peer and task continuations | Embedded SDK agent output path contains the new fixture-root spelling on both stacks. |
| claude-scripted-background-settle | settles background work before queued input and preserves continuation output on reload | Same fixture-root spelling in shell task output on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding fork task | Same embedded agent output path on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding shell task | Same shell output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "" | Same embedded agent output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "[922k]" | Same embedded agent output path on both stacks. |
| garcon-agent-commands | resolves delegated model-only selection through the server and persistence | Child session-created reached the socket before capture closed on both stacks. |
| garcon-agent-commands | resolves delegated provider-model selection through the server and persistence | Same capture-end variance on both stacks. |
| pi-provider-failures | compacts an HTTP 413 overflow and continues the same turn | `postTokens` 1378 in golden, 1389 on both stacks. |
| pi-scripted-model | publishes a boundary when the pinned Pi CLI automatically compacts | `postTokens` 1378 in golden, 1389 on both stacks. |
| scripted-steering-conformance | uses queue position 0 as same-turn steering input exactly once | OpenCode queue marker normalized as `{{marker2}}` rather than `{{token1}}` on both stacks. |
| scripted-steering-conformance | uses queue position 1 as same-turn steering input exactly once | Same queue marker alias on both stacks. |

## Native-side classification

**Rejected-start terminal missing** (regression from `a2e991278`, fixed after the pin by `d960d327a`): original passes and hybrid waits for a missing terminal in Antigravity scripted ledger, Codex optional CLI, Pi scripted ledger, Shell command surrogate (executor-dials), Shell deferred schedules, and Shell review regressions (executor-dials). In OpenCode scripted ledger (second create refused) and Pi scripted model (rejects default model), assertions pass on both; idle and failure follow deletion on the original and are absent on hybrid. Paired XML and available stderr are in `raw/server-worker-dials-hybrid/run-gvYWa7/`; paired captures are in that cell's `comparison-traces/` subtree.

**Late frame at capture end (delegated child session-created)**: `garcon-agent-commands` model-only and provider-model, on both original and hybrid. The capture has no barrier for the child's publication.

**Accepted publication/order classes**: In `codex-scripted-ledger` (established source after another start fails), both sides emit C2 idle, failure and deletion; only the original repeats identical idle after deletion (socket 1 index 39). In `scripted-agent-commands` (Codex explicit selection), the non-turn outcome notice arrives at original socket 1 index 36, after the parent terminal at 31, and hybrid index 31, before the parent terminal at 37. Turn rows precede completion on both; the non-turn notice's placement is not contractual (ADR-033).

**Previously declared**: `self-handoff` refuses the legacy workspace migration under ADR-014. Shell surrogate diagnostics for other lanes are standing RULES: Errors declarations not exercised here. The original-side table covers the remaining golden diagnostics.
