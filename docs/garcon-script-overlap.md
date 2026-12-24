# Garcon Script overlap

During overlap, existing Garcon command preambles and reply formats remain
available. The executor's [Script rules](script-permissions.md) apply to
legacy commands and Python scripts alike. The optional `Garcon: Script
(overlap)` preamble is installed when the controller starts. Select it
explicitly for a chat. It is never applied as a default and does not grant any
permissions.

On the next applicable preamble boundary, Garcon generates
guidance from the executor's current Script rules, the chat's launch
restriction, and the capabilities available on the controller. A ready
paired Bulk lane is required. When allowed, the examples cover identity,
persistence, messaging, delegated children, scheduling, chat and transcript
reads, and tickets. Unavailable search or ticket storage, disabled ticket
writes, and denied permissions remove the corresponding examples.

Interactive guidance marks Ask operations as requiring approval.
Unattended guidance includes only operations with effective Allow.
CLI inputs, workflow and script control inputs, and script replies use
the unattended profile. Managed script origins take precedence and use
the emit-only profile, which omits both generated examples and selected
[script group guidance](garcon-script-preambles.md). Literal-mode messages
and steering inputs skip the preamble boundary altogether.

Selected script groups can supply their own guidance to delegated children
when scripts are available. Ordinary text preambles remain independent.
Setting an executor's Script preset to Off stops new script requests there. It
cannot erase guidance already delivered to a provider. Startup installs a
bundled entry only when its ID is neither currently installed nor previously
deleted: it does not replace an already-installed copy, edited or unedited, and
does not restore a deleted entry. Changed bundled text reaches new workspaces
and backfilled entries that were never installed, while existing workspaces
keep the text they have. A user edit of the overlap preamble's text converts it
to an ordinary custom preamble that no longer receives generated Script
guidance; an unedited overlap marker still receives regenerated guidance.

The block must be the last thing in the assistant's response, with no tool
call after it. Some providers condense text written before a tool call, and a
block inside that text never reaches Garcon. An assistant message carries
only one script block and no legacy command. Condensed progress updates
never run commands. Do not fall back to legacy syntax after a failed or unknown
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

On Linux at `64027222d2` (unoptimized test binaries), the fixture measured
these end-to-end times in milliseconds. Each cell is median / p95. The
measurements characterize this fixture, not a latency guarantee.

| Reads | Bulk RPCs | Controller dials | Executor dials | Controller dials +100 ms | Executor dials +100 ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 1 | 2.9 / 3.9 | 3.5 / 8.7 | 106.5 / 108.6 | 108.6 / 111.4 |
| 1 | 2 | 8.2 / 9.5 | 7.5 / 10.5 | 213.3 / 217.9 | 214.2 / 216.7 |
| 4 | 5 | 17.5 / 24.6 | 17.5 / 20.5 | 539.4 / 545.0 | 539.6 / 543.5 |
| 16 | 17 | 75.5 / 95.7 | 79.2 / 96.2 | 1873.9 / 1907.4 | 1864.2 / 1911.5 |

At 16 reads the repeated answer prefixes took 32,594 request bytes and
2,302 reply bytes in both directions. The concurrent Primary probe finished
within 3.8 ms at p95 in every cell. Prefer a single bounded page over a
loop of successive reads when a result can be fetched together.
