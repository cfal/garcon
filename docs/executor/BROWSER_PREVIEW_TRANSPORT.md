# Browser preview transport

For the current wire format and lifecycle, see the
[browser contract](./browser.md) and [WebSocket pairing](./transport.md#web-preview-sockets).

## Decision

Keep **one on-demand preview WebSocket per primary web connection**, shared by
up to eight watches. Call it `/ws/browser-preview`. Deliver JPEG bytes in
binary messages. Keep reliable downloads and uploads on HTTP.

Bound a stuck image decode **in the viewer at 5 seconds**. Keep the server's
**15-second timeout for an unacknowledged frame or blocked write**. Only the
preview connection restarts on that timeout. Chat, terminals and browser
control stay available on primary.

| Hop | Transport | Traffic |
| --- | --- | --- |
| Web client ↔ controller | HTTP | Files, image files, Git, GitHub and browser management requests |
| Web client ↔ controller | `/ws` | Chat, terminals, input, resize, watch lifecycle, pairing, tab events and errors |
| Web client ↔ controller | `/ws/browser-preview` | Binary preview frames downstream and small JSON acknowledgements upstream |
| Controller ↔ managed Local or remote executor | Noise primary and bulk | Keep the [existing lane assignments](./transport.md#lanes-and-authority), including preview frames on bulk |

An executor can be reachable only through its authenticated link. The web
client already has [HTTP file reads](../../web/src/lib/api/files.ts) with
binary bodies, revisions and cancellation. A file must arrive intact. A newer
preview supersedes an unsent one. Keep these delivery policies separate.
Inline chat attachments and agent screenshot responses retain their existing contracts.

## Why share the preview socket?

One watch represents a unique `(executorId, runtimeId, tabId)` within a web
client. The [tab registry](../../web/src/lib/browser/tabs/browser-tab-registry.svelte.ts)
shares it across surfaces. Tabs on different executors share the web socket.
Tabs on the same executor also share that executor's upstream bulk lane.

A socket per watch could bind identity at upgrade, shorten frame headers and
ACKs, and eliminate cross-watch scheduling. It would also let the network
interleave a small update with another tab's large write. That advantage
depends on how the bottleneck schedules traffic.

Keep the shared design for three reasons.

- **Routing is bounded.** The client looks up the watch in a map. The
  controller's [round-robin loop](../../crates/garcon-http/src/ws/browser_preview.rs)
  considers at most eight watches per pass. Both designs still need shared
  capture, watch replacement and protection against late decodes.
- **Switching tabs can reuse a connection.** One ticket, upgrade, reconnect
  timer and retirement path serve all visible panes. A socket per watch
  would repeat this work on switches and reconnect up to eight sockets
  together after a network interruption.
- **Capacity stays predictable.** The [separate preview quota](../../crates/garcon-http/src/ws/server_sockets.rs)
  follows `GARCON_MAX_WS_CLIENTS` (default 128). At steady state that covers
  128 viewing clients. With one socket per watch, 16 clients watching eight
  tabs each would exhaust it. The 2 MiB write budget would also apply up
  to eight times per client.

One large write can still delay another preview. Keep frames off primary
so chat and terminal output never queue behind those bytes on the same
socket. Both sockets still share network capacity and controller CPU.

### What would change the decision?

In a synthetic loopback test, the sender queued a 32 KiB binary update 5 ms
after a 476,926-byte frame. A proxy limited **total** downstream throughput
to 20 Mbps. Each result is the median of ten timed deliveries after warm-up.

| Preview sockets | Proxy scheduling | Small update | Large frame |
| --- | --- | ---: | ---: |
| One shared | Arrival order | 199 ms | 191 ms |
| Two dedicated | Arrival order | 199 ms | 191 ms |
| Two dedicated | Round-robin across sockets in up to 1,400-byte chunks | 27 ms | 204 ms |

These timings cover send to receipt on already open sockets. They exclude
pairing, executor transport, decoding and paint. Separate sockets helped the
small update only when the proxy interleaved the writes.

After binary delivery and capture pacing, compare one active preview with
two to four visible tabs at 5–20 Mbps and 50–150 ms round-trip time. Include
both same-executor and cross-executor tabs. If p95 or p99 input-to-paint
latency repeatedly increases by roughly 150–250 ms or more, isolate web
socket queueing from executor congestion and decoding. If web queueing
accounts for the delay, trial a **two-socket pool** with one shared client
budget. Measure tab switching and reconnects as well as steady-state latency.

## Recovery

Rewatching alone cannot free a stuck decoder. In a focused reproduction,
the viewer started a decode, detached, rewatched and received a fresh frame.
The new frame stayed pending behind `#decoding` until the first promise
settled. Changing the watch ID or socket leaves that promise untouched.

**Why there is no per-watch stall message.** An ACK from tab B can arrive
after the server sends tab A's frame, then the proxy can lose its connection
before A's ACK arrives. B's earlier progress says nothing about socket health
15 seconds later. Retrying A alone on the dead socket could cost another
15 seconds. Keep decoder recovery local and transport recovery shared.

## Follow-up work

- [ ] In `crates/garcon-runtime/src/browser/runtime.rs`, slow capture when every
  executor-link offer fails. Bound the delay, retry the latest frame and
  release pending CDP acknowledgements on recovery or teardown. A slow web
  viewer must never throttle a healthy one. Reduce the delivery rate for
  unfocused previews when bandwidth is tight. Restore quality one step at a
  time after sustained small frames or navigation. Preserve CSS layout.
- [ ] Move strict decoding to the executor's off-loop CDP processing and carry
  JPEG bytes over the existing Noise bulk lane. Its [session queue](../../crates/garcon-link/src/message_session.rs)
  currently takes strings even though the [socket](../../crates/garcon-link/src/session_socket.rs)
  fragments them into binary records. Add typed binary frame admission and
  reassembly with the same limits, stream IDs and session fences. Bump
  `EXECUTOR_PROTOCOL_REVISION` for that wire change and test both dial directions.
- [ ] Measure one versus two outstanding frames per watch at 1, 50 and 150 ms
  RTT. Keep one unless two improve smoothness without increasing stale frames
  or input-to-paint latency. Evaluate [socket contention](#what-would-change-the-decision)
  separately. Defer worker rendering and video codecs until profiling identifies a need.

## Local measurements

An isolated Chromium 156 experiment used synthetic JPEGs at quality 70 and
timed parsing through canvas draw. Median batch times per frame fell from
9.0 to 6.1 ms at 800×600 and from 17.9 to 10.1 ms at 1280×720. The larger
message shrank from 635,824 to 476,926 bytes. A separate release-mode Rust
check on that payload measured 0.98 ms for the hub's repeated validation and
0.25 ms for strict decoding. These local measurements exclude network delay
and production fan-out.
