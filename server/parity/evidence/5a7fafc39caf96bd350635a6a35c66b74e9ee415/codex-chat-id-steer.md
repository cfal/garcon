# Sequential Codex chat-ID steer timing

Source: `5a7fafc39`, pinned Codex CLI 0.171.0
(`295eca93394bb83a6ec8e0841033f3997f97fcbd`). The Local probes used a
scripted model and scratch wire and timing instrumentation. No production
behavior was changed.

| Cohort | 10 rows, last ordinal 11 | 12 rows, last ordinal 13 |
| --- | ---: | ---: |
| Retained original | 0 | 12 |
| Fresh original, wire tap | 0 | 24 |
| Fresh original, wire tap and timings | 0 | 24 |
| Native, wire tap | 1 (second gate) | 26 |
| Native, wire tap and timings | 1 (first gate) | 39 |

In the first-gate miss, the model sent the tool-call item, but Codex did
not emit a matching command start or completion, and its rollout contained
neither the call nor its output. The next model request already carried the
chat-ID disclosure. The second gate ran and was retained by both the live
transcript and Reload. The second-gate miss showed the same mechanism.

Local medians are milliseconds from the first app-server assistant frame:

| Checkpoint | Native (40) | Original (24) |
| --- | ---: | ---: |
| Chat-ID request handler entered | 0.302 | 2.510 |
| Control target capture started | 0.351 | 2.835 |
| Control target capture returned | 0.419 | 4.024 |
| App-server connect started | 0.515 | 5.006 |
| Delivery preparation returned | 0.541 | 5.228 |
| `turn/steer` written | 0.768 | 5.263 |

[Original target capture](../../../legacy/server/controller/agents/runtime-router.ts#L332)
awaits the cached producer binding and resolution of the provider steer
target. [Native target capture](../../../crates/garcon-execution/src/runtime_router/launch.rs#L565)
can resolve both in the same poll. The timed region covered both operations
and accounted for about 1.12 ms of the 4.50 ms difference. Most of the
remaining difference accumulated before request handling; these probes do
not attribute it to a specific await.

Codex can consume queued steer input before dispatching an outstanding
model tool call. No client contract orders the delivery of a chat-ID
steer against an unstarted provider tool. The
[scripted steer fixture](../../../../integration-tests/tests/server/codex-scripted-steer.test.ts)
now waits for both command-start notifications before allowing their
respective chat-ID requests to trigger a steer. Neither production stack
delays delivery.
