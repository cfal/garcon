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
