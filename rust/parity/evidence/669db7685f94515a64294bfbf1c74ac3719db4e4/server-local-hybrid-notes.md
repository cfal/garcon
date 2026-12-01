# Local hybrid, cell 5

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right selection: release Rust controller, original worker and CLI. The Local runtime is embedded in the controller.

[First report](server-local-hybrid.md). The 273 files consist of 158 equal, 14 differing, 25 unstable-original (62 titles), 36 stale-golden, 36 without a compared launch, and four original-only (13 titles). No failed-both, skipped-both, partial-stack, or open trace-regression files. The first report lists the 36 no-launch files with their native counterparts. The original-only tests are older workspace migrations (ADR-014), Bun-specific directory-sync fault injection (canvas durability), or Bun-preload startup faults (provider assignment).

## Original-side census

Local: 465 compared titles (461 strict), 11 not reproduced (all strict); 131 stale strict titles not compared. No unexpected captured titles or missing original controller launches among the strict comparisons. The pin has five pathless exclusion/golden collisions: both idempotency titles in `chat-lifecycle`, the sort presets title in `chat-sort`, and both titles in `chat-reorder`. The early runner did compare those goldens; the binding run must not carry the collisions. Every row below is a left-side `TRACE DIFFERS` on Local.

| Suite | Title | First difference |
| --- | --- | --- |
| claude-scripted-background-settle | keeps fork internals out of the main transcript through peer and task continuations | Embedded SDK agent output path contains the new fixture-root spelling on both stacks. |
| claude-scripted-background-settle | settles background work before queued input and preserves continuation output on reload | Same fixture-root spelling in shell task output on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding fork task | Same embedded agent output path on both stacks. |
| claude-scripted-fork-matrix | does not inherit task notification state from an outstanding shell task | Same shell output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "" | Same embedded agent output path on both stacks. |
| claude-scripted-model | pins fork subagents to the selected custom endpoint model with suffix "[922k]" | Same embedded agent output path on both stacks. |
| codex-scripted-shutdown | flushes the completed rollout tail before an immediate restart | Original socket 1 has only settings v1 (index 11); golden and hybrid also capture settings v2 with execution defaults and recents (hybrid index 24). Both assertions pass; the fixture closes the socket on restart without waiting for this broadcast. |
| pi-provider-failures | compacts an HTTP 413 overflow and continues the same turn | `postTokens` 1378 in golden, 1389 on both stacks. |
| pi-scripted-model | publishes a boundary when the pinned Pi CLI automatically compacts | `postTokens` 1378 in golden, 1389 on both stacks. |
| scripted-steering-conformance | uses queue position 0 as same-turn steering input exactly once | OpenCode queue marker normalized as `{{marker2}}` rather than `{{token1}}` on both stacks. |
| scripted-steering-conformance | uses queue position 1 as same-turn steering input exactly once | Same queue marker alias on both stacks. |

## Native-side classification

**Rejected-start terminal missing** (regression from `a2e991278`, fixed after the pin by `d960d327a`): original passes and hybrid waits for a missing terminal in Antigravity scripted ledger, Codex optional CLI, Pi scripted ledger, Shell command surrogate (in-process), Shell deferred schedules and Shell review regressions (in-process). Pi scripted model (rejects default model) is a trace-only witness: both assertions pass; idle and failure follow deletion on the original and are absent on hybrid. Paired XML and available stderr are in `raw/server-local-hybrid/run-YB7q0C/`; paired captures are in that cell's `comparison-traces/` subtree.

**Accepted re-publication**: In `codex-scripted-ledger` (established source after another start fails), both sides emit C2 idle, failure and deletion, and only the original repeats the identical idle after deletion.

**Previously declared**: `self-handoff` refuses the legacy workspace migration under ADR-014. Shell surrogate diagnostics for other lanes are standing RULES: Errors declarations not exercised here. `opencode-scripted-persistence` startup status matches; its obsolete regression entry was removed by `c68ab849a`. The original-side table covers the remaining golden diagnostics.
