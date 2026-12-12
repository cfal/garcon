# Garcon Script overlap

During overlap, existing Garcon command preambles and reply formats remain
available. [Script permissions](script-permissions.md) replace category
switches for legacy commands once configured. The master switch and Scripts setting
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

Run the opt-in composition benchmark on an otherwise idle machine:

```sh
CARGO_BUILD_JOBS=1 cargo test --locked -p garcon-composition-tests --test remote_client \
  script_step_paired_latency_matrix -- --ignored --nocapture --test-threads=1
```

The test sends harmless scripts with 0, 1, 4 and 16 host reads across real
paired sessions in both dial directions. It answers each `Need` with the
matching index and digest, checks the final result and counts 1, 2, 5 and
17 Bulk RPCs on the captured worker and session. It holds only `script.step`
frames, with 50 ms in each direction for the 100 ms RTT case, and completes
an undelayed Primary RPC during the first hold. The normal tests still check
Bulk loss and generation fencing without injected delays.

Each row reports median and p95 from ten samples after one warm-up per
direction. It separates end-to-end and Primary latency and counts encoded
RPC JSON bytes before Noise/WebSocket framing. The zero-delay rows include
interception and measurement overhead. The injected delay alone accounts for
100, 200, 500 and 1,700 ms respectively. The benchmark makes no fixed timing
assertions and does not use a running user server or an external provider.
