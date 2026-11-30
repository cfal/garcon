# Load-sensitive tests

The gate runs the workspace tests serially and then once in parallel. A test
binary that fails only in the parallel run is run again alone. One that then
passes is recorded here with the gated commit and is owed a fix that replaces
its timing with barriers or paused time. A binary already recorded here that
needs a second rerun stops the push.

| Gated commit | Rerun arguments | Tests that failed under load |
| --- | --- | --- |
| 025f1101d | `-p garcon-agents-common --lib` | `acp::transport::tests::accepts_a_final_unterminated_stdout_reply_when_the_child_exits` |
| 025f1101d | `-p garcon-controller --test catalog_routes` | `broadcasts_each_snippet_and_preamble_catalog_mutation` |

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
