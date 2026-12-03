# Controller-dials all-Rust, cell 2

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, worker and CLI.

[First report](server-controller-dials-all-rust.md). The 171 files consist of 101 equal, 15 differing, 17 unstable-original (49 titles), 37 stale-golden, and one without a compared launch (`async-question-admission-interleavings`, no launch on either side). No failed-both, skipped-both, partial-stack, or open trace-regression files.

## Original-side census

Controller-dials: 413 compared titles (408 strict), 10 not reproduced (all strict); 137 stale strict titles not compared. No unexpected captured titles, pathless-exclusion collisions or missing original controller launches among the strict comparisons. Every row below is a left-side `TRACE DIFFERS` on controller-dials.

| Suite | Title | First difference |
| --- | --- | --- |
| claude-scripted-background-settle | keeps fork internals out of the main transcript through peer and task continuations | Embedded SDK agent output path contains the new fixture-root spelling on both stacks. |
| claude-scripted-background-settle | settles background work before queued input and preserves continuation output on reload | Same fixture-root spelling in shell task output on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding fork task | Same embedded agent output path on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding shell task | Same shell output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "" | Same embedded agent output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "[922k]" | Same embedded agent output path on both stacks. |
| pi-provider-failures | compacts an HTTP 413 overflow and continues the same turn | `postTokens` 1378 in golden, 1389 on both stacks. |
| pi-scripted-model | publishes a boundary when the pinned Pi CLI automatically compacts | `postTokens` 1378 in golden, 1389 on both stacks. |
| scripted-steering-conformance | uses queue position 0 as same-turn steering input exactly once | OpenCode queue marker normalized as `{{marker2}}` rather than `{{token1}}` on both stacks. |
| scripted-steering-conformance | uses queue position 1 as same-turn steering input exactly once | Same queue marker alias on both stacks. |

## Native-side classification

**Rejected-start terminal missing** (regression from `a2e991278`, fixed after the pin by `d960d327a`): same six assertion failures as [cell 1](server-controller-dials-hybrid-notes.md), now with all-Rust on the right: Antigravity scripted ledger, Codex optional CLI, Pi scripted ledger, Shell command surrogate, Shell deferred schedules, and Shell review regressions. The OpenCode scripted ledger and Pi scripted model trace-only witnesses both pass their assertions but lose the idle and failure frames after deletion, at original socket 1 indices 35/36 and 22/23 respectively. Paired XML and available stderr are in `raw/server-controller-dials-all-rust/run-8BZswD/`; paired captures are in that cell's `comparison-traces/` subtree.

**Late frame at capture end (delegated child session-created)**: inherited selection in `garcon-agent-commands` only, right side. Cell 1 reproduced this on both sides; the original matched the golden in this cell. The fixture stops capture on the parent's outcome without waiting for the child's publication.

**Accepted re-publication**: `codex-scripted-ledger` (established source after another start fails) has the same idle, failure and deletion on both sides. The original repeats identical idle at socket 1 index 39 after deletion; Rust does not.

**Previously declared**: `self-handoff` refuses the legacy workspace migration under ADR-014. Shell surrogate diagnostics for other lanes are standing RULES: Errors declarations not exercised in this cell. `opencode-scripted-persistence` startup status matches; the obsolete regression entry was removed by `c68ab849a`. The original-side table covers the remaining golden diagnostics.
