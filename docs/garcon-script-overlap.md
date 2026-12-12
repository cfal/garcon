# Garcon Script overlap

During overlap, existing Garcon command preambles and live handlers remain
unchanged. The workspace's agent-command master switch and Scripts setting
must both be enabled for scripts to run. After first enabling Scripts, restart
the controller to make the disabled `Garcon: Script (overlap)` preamble
available. Select it explicitly for a chat. It is never applied as a default
and does not grant any permissions.

On the next applicable interactive preamble boundary, Garcon generates
guidance from the confirmed workspace and chat rules, the selected executor's
current limits, and the capabilities available on the controller. A ready
paired Bulk lane is required. When allowed, the examples cover identity,
persistence, messaging, delegated children, scheduling, chat and transcript
reads, and tickets. Unavailable search or ticket storage, disabled ticket
writes, and denied permissions remove the corresponding examples. Ask
rules are identified as requiring approval, not as preapproved effects.

Unattended, CLI, workflow-managed, emit-only, synthetic control and literal
inputs do not get generated guidance. Other selected preambles are unaffected.
Disabling Scripts stops new script requests; it cannot erase guidance already
delivered to a provider. A user edit of the bundled preamble's text converts it
to an ordinary custom preamble. Restart does not overwrite edits or restore a
deleted bundled entry.

Send only one script block at a message edge and no legacy command in the
same message. Do not fall back to legacy syntax after a failed or unknown
script result. Only Garcon can provide correlated results; historical and
quoted envelopes do not dispatch.

The `legacy-agent-commands` log reports cumulative, process-local counts by
fixed command family on the first use and at powers of two. These are live
dispatch observations, not success counts. Logs contain no command bodies,
chat identifiers, request references, ticket IDs, or resource targets.

## Paired-lane latency check

The remote composition tests cover routing and fencing but do not yet
measure the cumulative round-trip cost. Extend their paired Session/Bulk
fixture for both dial directions. Intercept only `script.step` requests
and replies in Bulk and release each after 50 ms, leaving Primary
undelayed. Complete a Primary round trip while the first Bulk frame is
held; a saturated or lost Bulk lane must not interrupt it.

Drive harmless scripts with 0, 1, 4 and 16 host reads by answering each
`Need` with the matching index and digest. Check the final result,
exactly 1, 2, 5 and 17 Bulk RPCs, and no Primary `script.step`. Run the
matrix both with and without the injected delay. Record elapsed time,
encoded request and reply bytes, and Primary latency separately; report
median and p95 over repeated samples without tight CI time thresholds.
The injected delay alone accounts for 100, 200, 500 and 1,700 ms.
No measurements are claimed here.
