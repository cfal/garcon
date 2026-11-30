# Shell command surrogate receive order

On `0f78f6224`, the initial unheld captures ended at 43 frames for Bun 1.4.3 and 45 for release native on both remote lanes. Both passed the rejection and no-side-effect assertions. The count difference was a capture-window artifact: the fixture closed as soon as it observed `agent-run-failed`, before the last publications reached its socket.

The diagnostic held the socket open for 500 ms after the terminal receipt, then pinged it. On each remote lane all three original samples and the one release-native sample had the same 47 frames before the final pong. On both stacks, frames 44 through 47 are two `chat-processing-updated(null)` / `chat-activity-updated(error)` pairs. The corrected trace fixture waits for those final activity publications and the pong, without a delay or a production change.

Instrumentation attributed the late pairs to `finish_direct` (`chat_execution_coordinator.rs:1262`, published by `lifecycle.rs:466`) and `release_ownership` (`lifecycle.rs:758`) in Rust, and `handleQueueFailure` (`server-event-wiring.ts:391`) and `#finishDirect` (`chat-execution-coordinator.ts:889`, published by `server-event-wiring.ts:508`) in Bun. Native `queue_failure` and Bun `releaseTerminalOwnership` supply the identical pair before the failure receipt. The internal sources differ, but the frames do not.

The initial chat's row 1 and the resumed chat's row 6 are the only differing text payloads. The exact U+FFFD substitutions are recorded under the standing Unicode approval; the literal input is rejected and never executed on either stack.

With the fixture barrier, original order was stable in three of three repeats per lane (Local, controller dials, worker dials). Release native passed the test and the trace contract on all three lanes, capturing 47 frames plus the final pong on each. On worker dials only, `settings-changed` moved from before chat 2's row 2 and `chat-session-created` to after them. The frame, payload, and within-chat tracks all matched, so this is accepted interleaving under Section 3.1, not a trace regression.
