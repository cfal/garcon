# Load-sensitive tests

The gate runs the workspace tests serially and then once in parallel. A test
binary that fails only in the parallel run is run again alone. One that then
passes is recorded here with the gated commit and is owed a fix that replaces
its timing with barriers or paused time. A binary already recorded here that
needs a second rerun stops the push.

| Gated commit | Rerun arguments | Tests that failed under load |
| --- | --- | --- |
| 025f1101d | `-p garcon-agents-common --lib` | `acp::transport::tests::accepts_a_final_unterminated_stdout_reply_when_the_child_exits` |
| 025f1101d | `-p garcon-controller --test integration` | `catalog_routes::broadcasts_each_snippet_and_preamble_catalog_mutation` |

The gate keys reruns by binary, so the controller row now covers the entire
consolidated integration binary. For just the three tests from the former
`catalog_routes` binary, run
`cargo test -p garcon-controller --test integration -- catalog_routes::`.

## Trace observations

- 2026-11-30: `pi-scripted-steer-stop.test.ts`, "resends stopped steering whether
  or not Pi persisted it before interruption", controller-dials, socket 1,
  `{{chatId2}}`, index 7: expected `chat-messages`, observed
  `chat-session-stopped`. One miss in six initial hop runs, during the broad
  gate. No flips in 20 loaded runs each with the hop, the old yield, and the
  original. Raw and projected samples: `~/tmp/agent-pi/pi-microtask-load`.
  A recurrence goes to research as a wiring-order defect.
- 2026-11-30: `transcript-search-v9-availability.test.ts`,
  "[TLV5-SEARCH.05-SERVER-01] a current view with no searchable rows is pending,
  failed, and indexed only at its own acknowledgement", all-Rust controller-dials.
  Socket 1 received running `chat-processing-updated` (#14),
  `chat-messages` at ordinal 1 (#17), empty `chat-messages` at ordinal 2 (#19),
  then the second running `chat-processing-updated` (#20). The golden puts
  the second running update before ordinal 2. Observed in 2/12 full-file runs
  on `153d3f91b` plus the ordering audit; 0/60 swaps on `04c921e55`
  (30 without the audit and 30 with it). No audit site was identified.
  Raw sample on the build machine:
  `/home/build/tmp/garcon-interface-v9-probe.E8VZtg/runs/controller-dials-rust-rust-rust-aOiZyh/trace-5/`.

- 2026-11-30: `pi-long-history.test.ts`, "reloads a long Pi active path and
  retains compaction edits while serving other requests", timed out waiting for
  `chat-reload` on both controller-dials and worker-dials in a broad gate on a
  machine at load 8 to 9. The timeout did not recur in 18 focused runs: three
  per lane on each of `04c921e55`, that head plus only `f081f951f`, and the
  exact eager-probe combination `9e8e7fbfc1129`. The focused runs did not
  attribute the broad-gate failure to the Pi hops or the eager probe.
- 2026-11-30 follow-up: unchanged `2e12c8c69` exceeded the 10 s reload deadline
  staging 30,002 rows in all three debug runs on controller-dials. Release
  passed all three ordinary-load runs (1.405 to 1.458 s) and all three runs
  with one CPU busy loop per core (3.417 to 3.978 s). The earlier 18 focused
  runs also used release. Compare large-transcript suites on release binaries,
  not debug builds. Under CPU load, release still logged two controller stalls
  during `ws chat-reload` and `ws ws-ping` (406 and 321 ms); ordinary-load
  release runs logged no stalls of 250 ms or more. The original passed all
  three runs with the same CPU load (2.406 to 3.581 s) without a logged stall
  of 250 ms or more.
  With four busy loops on four cores, the instrumented release runs replied in 3.358/3.240/4.503 s and logged stalls of 276/none/449 ms; the original replied in 3.581/2.406/2.579 s with no stalls of 250 ms or more.
  Maxima per run on roughly 1 MiB replies, in ms (JSON decode / typed decode / to first row yield / cumulative runnable wait): 29.8/38.9/23.9/187.9; 30.3/26.9/25.3/97.6; 62.3/21.0/18.3/358.0.
  No measured phase used more than 16.8 ms of CPU; runnable wait concentrated between prefetched reply decode and typed consumption. The 500 ms ping ceiling failed once in three saturated native runs and never on the original.
