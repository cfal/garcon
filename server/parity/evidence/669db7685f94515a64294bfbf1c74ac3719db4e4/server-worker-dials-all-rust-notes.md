# Worker-dials all-Rust, cell 4

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, worker and CLI.

[First report](server-worker-dials-all-rust.md). The 171 files consist of 96 equal, 14 differing, 20 unstable-original (61 titles), 40 stale-golden, and one without a compared launch (`async-question-admission-interleavings`, no launch on either side). No failed-both, skipped-both, partial-stack, or open trace-regression files.

## Original-side census

Worker-dials: 395 compared titles (390 strict), 13 not reproduced (10 strict); 143 stale strict titles not compared. No unexpected captured titles, pathless-exclusion collisions or missing original controller launches among the strict comparisons. Every row below is a left-side `TRACE DIFFERS` on worker-dials.

| Suite | Title | First difference |
| --- | --- | --- |
| claude-scripted-background-settle | keeps fork internals out of the main transcript through peer and task continuations | Embedded SDK agent output path contains the new fixture-root spelling on both stacks. |
| claude-scripted-background-settle | settles background work before queued input and preserves continuation output on reload | Same fixture-root spelling in shell task output on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding fork task | Same embedded agent output path on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding shell task | Same shell output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "" | Same embedded agent output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "[922k]" | Same embedded agent output path on both stacks. |
| garcon-agent-commands | resolves delegated model-only selection through the server and persistence | Child session-created reached the socket before capture closed on both stacks. |
| garcon-agent-commands | resolves delegated provider-model selection through the server and persistence | Same capture-end variance, original only in this cell. |
| pi-provider-failures | compacts an HTTP 413 overflow and continues the same turn | `postTokens` 1378 in golden, 1389 on both stacks. |
| pi-scripted-model | publishes a boundary when the pinned Pi CLI automatically compacts | `postTokens` 1378 in golden, 1389 on both stacks. |
| scripted-agent-commands | codex accepts a schedule with explicit selection and receives its private result through its real binary | Original captured seven C1 events on the legacy order track instead of five; acknowledgement was queued as a new turn. |
| scripted-steering-conformance | uses queue position 0 as same-turn steering input exactly once | OpenCode queue marker normalized as `{{marker2}}` rather than `{{token1}}` on both stacks. |
| scripted-steering-conformance | uses queue position 1 as same-turn steering input exactly once | Same queue marker alias on both stacks. |

## Native-side classification

**Rejected-start terminal missing** (regression from `a2e991278`, fixed after the pin by `d960d327a`): original passes and all-Rust waits for a missing terminal in Antigravity scripted ledger, Codex optional CLI, Pi scripted ledger, Shell command surrogate (executor-dials), Shell deferred schedules, and Shell review regressions (executor-dials). In OpenCode scripted ledger (second create refused) and Pi scripted model (rejects default model), assertions pass on both; idle and failure follow deletion on the original and are absent on all-Rust. Paired XML and available stderr are in `raw/server-worker-dials-all-rust/run-XACNn4/`; paired captures are in that cell's `comparison-traces/` subtree.

**Late frame at capture end (delegated child session-created)**: `garcon-agent-commands` model-only on both sides, provider-model on original only. The capture stops on the parent's outcome without waiting for the child's publication.

**Control disposition race (acknowledgment steered versus queued)**: Codex explicit schedule in `scripted-agent-commands`. Both stacks pass the assertions. Original socket 1 C1: schedule outcome ordinal 4 at index 26, idle 29, finish 31, continuation running 34, acknowledgment ordinal 6 at 36, idle 41, finish 43. All-Rust: schedule outcome ordinal 4 at 26, acknowledgment ordinal 5 at 28 in the still-running turn, without the intervening terminal and next turn. The original takes either valid layout; `33b0bd7be` declared the title unstable on Local and worker-dials after the pin.

**Accepted publication/order classes**: In `codex-scripted-ledger`, both sides emit C2 idle, failure and deletion; only the original repeats identical idle after deletion. In `scripted-agent-commands` (Codex explicit child start), only the non-turn notice moves relative to the parent terminal, as in cell 3 (ADR-033).

**Previously declared**: `self-handoff` refuses the legacy workspace migration under ADR-014. Shell surrogate diagnostics for other lanes are standing RULES: Errors declarations not exercised here. The original-side table covers the remaining golden diagnostics.
