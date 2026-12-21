# Browser preview transport

For the current wire format and lifecycle, see the
[browser contract](./browser.md) and [WebSocket pairing](./transport.md#web-preview-sockets).

## Decision

Keep **one on-demand preview WebSocket per primary web connection**, shared by
up to eight watches. Call it `/ws/browser-preview`. Deliver JPEG bytes in
binary messages. Keep reliable downloads and uploads on HTTP.

A preview is best effort. Each watch has one frame in flight and keeps only
the newest unsent frame. Chat, terminals and browser control stay available
on primary when a preview stalls.

Supported `<select>` menus render inside the captured page surface; see
[native form controls](./browser.md#native-form-controls). There is no
separate picker channel.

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

### Cost of sharing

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

A second socket would be worth testing if measurements with several visible
tabs show that waiting for another preview write dominates input-to-paint
latency. Check the executor link and decoder separately before changing the
socket count or increasing the number of outstanding frames.

## Recovery

Each stage recovers only the work it owns.

- **Executor.** The executor asks Chromium to retain the newest paint
  while screencast acknowledgements are pending. Chromium can then send
  the final image of an animation when credit returns. Idle pages need no
  polling, screenshots or capture restarts.
- **Controller.** A new socket or a refreshed watch receives the latest
  retained image, even for a static page. A blocked write or missing ACK for
  15 seconds retires the preview socket. An ACK on another watch cannot show
  whether the connection still works.
- **Viewer.** A replacement frame supersedes the active decode. The viewer
  closes late bitmaps and retries a timed-out current frame once if a decoder
  slot is free. It pauses a stuck surface until a slot becomes available.
  Surfaces sharing the tab finish consuming the current frame before a
  returning viewer requests a replay.

## Local measurements

An isolated Chromium 156 experiment used synthetic JPEGs at quality 70 and
timed parsing through canvas draw. Median batch times per frame fell from
9.0 to 6.1 ms at 800×600 and from 17.9 to 10.1 ms at 1280×720. The larger
message shrank from 635,824 to 476,926 bytes. A separate release-mode Rust
check on that payload measured 0.98 ms for the hub's repeated validation and
0.25 ms for strict decoding. These local measurements exclude network delay
and production fan-out.
