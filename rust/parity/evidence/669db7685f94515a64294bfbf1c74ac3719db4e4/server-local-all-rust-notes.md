# Local all-Rust, cell 6

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller (embedded Local runtime) and Rust CLI.

[First report](server-local-all-rust.md). The 273 files consist of 158 equal, 14 differing, 25 unstable-original (62 titles), 36 stale-golden, 36 without a compared launch, and four original-only (13 titles). No failed-both, skipped-both, partial-stack, or open trace-regression files. The no-launch and original-only classes are unchanged from [cell 5](server-local-hybrid-notes.md).

## Original-side census

Local: 465 compared titles (461 strict), 10 not reproduced (all strict); 131 stale strict titles not compared. No unexpected captured titles or missing original controller launches among the strict comparisons; the same five pathless exclusion/golden collisions remain at the pin. The Codex shutdown original reproduced its golden here, unlike in cell 5. Every row below is a left-side `TRACE DIFFERS` on Local.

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

**Rejected-start terminal missing** (regression from `a2e991278`, fixed after the pin by `d960d327a`): original passes and all-Rust waits for a missing terminal in Antigravity scripted ledger, Codex optional CLI, Pi scripted ledger, Shell command surrogate (in-process), Shell deferred schedules and Shell review regressions (in-process). Pi scripted model (rejects default model) is a trace-only witness: both assertions pass; all-Rust lacks the idle and failure after deletion. Paired XML and available stderr are in `raw/server-local-all-rust/run-c6Ed3M/`; paired captures are in that cell's `comparison-traces/` subtree.

**Control disposition race (acknowledgment steered versus queued)**: Codex explicit schedule in `scripted-agent-commands`; the original matches the golden, the all-Rust socket captures the acknowledgment in the existing turn. Both assertion sets pass. `33b0bd7be` declared the Local original unstable after the pin.

**Accepted re-publication**: In `codex-scripted-ledger`, both sides emit C2 idle, failure and deletion, and only the original repeats the identical idle after deletion.

**Previously declared**: `self-handoff` refuses the legacy workspace migration under ADR-014. Shell surrogate diagnostics for other lanes are standing RULES: Errors declarations not exercised here. `opencode-scripted-persistence` startup status matches; its obsolete regression entry was removed by `c68ab849a`. The original-side table covers the remaining golden diagnostics.
