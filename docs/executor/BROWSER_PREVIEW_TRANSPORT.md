# Browser preview transport

**Decision accepted, implementation pending.** Baseline for PR #1493 on
2026-12-14 is `a3fa5c160dc48a215bcdcf2ce8ba3b40e57e8419`. See the current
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
  controller's [round-robin loop](../../crates/garcon-http/src/ws/bulk.rs)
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

## Work for PR #1493

### 1. Name and pair the connection

- [ ] Rename the web-only route from `/ws/bulk` to `/ws/browser-preview`.
  Rename `BulkConnection`, `BulkPair` and the web message types to
  `BrowserPreviewConnection`, `BrowserPreviewPair` and `BrowserPreview*`.
  Move `web/src/lib/ws/bulk-connection.ts` and `crates/garcon-http/src/ws/bulk.rs`
  to matching names. Keep executor `RpcLane::Bulk` and its controls unchanged.
- [ ] Update `ws/upgrade.rs`, `ws/primary.rs`, `connection.svelte.ts`, both
  `ws-protocol.ts` and `ws_protocol.rs`, and the integration client together.
  Forward the base-prefixed `/ws/browser-preview` upgrade and offer
  `garcon-browser-preview.<ticket>` alongside the existing authentication and
  `garcon-v1`. Select only `garcon-v1`. Keep compression disabled on preview.
- [ ] On primary, match pairing messages by request ID and current primary
  generation. Explicitly exclude `browser-preview-*` from the general
  `browser-*` consumer in `browser-transport.svelte.ts`. Route these replies
  outside the message log in `connection.svelte.ts`, independent of consumer
  registration order.
- [ ] Return a retryable refusal at the eight-requests-per-second limit.
  Derive `retryAfterMs` (1–1,000 ms) from the oldest request in the window.
  Preserve any live preview connection on refusal. Today a silent refusal
  makes the client wait for the ten-second attach timeout.

```ts
type BrowserPreviewRequest = { type: 'browser-preview-ticket-request', requestId: string }
type BrowserPreviewReply =
  | { type: 'browser-preview-ticket', requestId: string, ticket: string }
  | { type: 'browser-preview-ticket-refused', requestId: string, retryAfterMs: number }
  | { type: 'browser-preview-retired', requestId: string }
```

Preserve the single-use ten-second ticket, exact parent identity, independent
authentication and separate admission quota. Parent retirement, logout,
revocation and shutdown invalidate pending upgrades, live children and late
callbacks immediately. Never put tickets in URLs, storage or logs.

Retry transient upgrade failures, including temporary quota exhaustion during
replacement, only while demand and the same primary remain current. Use the
greater of the server delay and jittered backoff, capped at 30 seconds.
On auth close codes `4001` or `4002`, stop preview retries for that parent
and let primary handle authentication.

### 2. Send binary frames on the web connection

- [ ] Change `crates/garcon-contract/src/browser.rs` and `contract/browser.ts`
  together. One binary WebSocket message contains a four-byte big-endian
  unsigned header length, that many bytes of UTF-8 JSON, then the JPEG.
  Preserve the existing field meanings, including viewport coordinates.

```json
{"type":"browser-frame","executorId":"local","runtimeId":"r1","tabId":"t1","watchId":"w1","seq":42,"width":1280,"height":720,"viewportWidth":1280,"viewportHeight":720}
```

- [ ] Require a nonempty header of at most 4 KiB and a nonempty JPEG of
  at most 1,179,648 bytes. Check lengths before slicing. Respect
  `byteOffset` and `byteLength` on typed
  array views. Decode with `new TextDecoder('utf-8', { fatal: true })` and
  validate the exact header shape, identifiers, safe sequence number and
  dimensions. Keep the 2 MiB output budget including framing. Malformed
  wire messages retire only preview.
- [ ] In [BrowserHub](../../crates/garcon-http/src/browser_hub.rs), replace the
  second base64 scan and JSON re-encoding with one strict decode per accepted
  frame. Keep executor boundary validation. Reject empty input or more
  than 1,572,864 base64 bytes before decoding. Check the decoded limit and
  finite, non-negative viewport dimensions before replacing the cached image.
  A bad frame must never displace a usable frame or poison static replay.
- [ ] Retain one immutable JPEG (`Bytes`) per executor, runtime and tab.
  Build a small watch-specific header per recipient. Add a binary send path
  in `ws/transport.rs`. One contiguous buffer per send is acceptable initially.
  Consider vectored writes only if profiling shows copying limits fan-out.
- [ ] Set `socket.binaryType = 'arraybuffer'` when constructing the socket.
  Pass a view of the validated JPEG to the [viewer](../../web/src/lib/browser/viewer/browser-viewer-controller.svelte.ts).

### 3. Recover a stalled viewer locally

Rewatching alone cannot free a stuck decoder. In a focused reproduction,
the viewer started a decode, detached, rewatched and received a fresh frame.
The new frame stayed pending behind `#decoding` until the first promise
settled. Changing the watch ID or socket leaves that promise untouched.

- [ ] Give each decode a five-second deadline. The helper below returns
  `null` on timeout or teardown. An expired decode can still resolve, so
  close its bitmap without painting it. Clear timers on every exit.

```ts
async function decodePreview(jpeg: Blob, signal: AbortSignal): Promise<ImageBitmap | null> {
  if (signal.aborted) return null
  let expired = false
  let expire!: () => void
  const deadline = new Promise<null>((resolve) => {
    expire = () => {
      expired = true
      resolve(null)
    }
  })
  const timer = setTimeout(expire, 5_000)
  signal.addEventListener('abort', expire, { once: true })
  try {
    const decode = createImageBitmap(jpeg).then((bitmap) => {
      if (!expired) return bitmap
      bitmap.close()
      return null
    })
    return await Promise.race([decode, deadline])
  } finally {
    clearTimeout(timer)
    signal.removeEventListener('abort', expire)
  }
}
```

- [ ] Abort the wait on detach or destruction. Check watch and socket
  identity before decoding and again before painting. Close every returned
  bitmap in `finally`. On timeout or rejection, discard the frame, release
  the viewer's slot and continue with the newest pending frame. Keep the
  draw loop's `finally` that clears `#decoding`. Bound retries so repeated
  timeouts cannot accumulate unlimited unfinished decodes.
- [ ] In `BrowserTabRegistry`, isolate each surface callback. A synchronous
  throw or detach releases its slot exactly once and other surfaces continue.
  Send one JSON `browser-frame-ack` after all surfaces have drawn or discarded
  the frame, only for the current connection and watch. Match executor,
  runtime, tab, watch and sequence. Keep the 4 KiB ACK limit.

### 4. Bound demand and recover the preview connection

- [ ] In `BrowserSurface.svelte`, watch only while the pane is open and visible
  and the document is visible. Subscribe to visibility changes with teardown.
  On hide, release the watch immediately. On return, use a fresh watch ID.
- [ ] On last unwatch, cancel pending pairing and retries. Reuse an idle
  preview socket for up to one second **only** during an ordinary pane switch
  with an already open socket, a current parent and a visible document.
  Cancel the grace timer and close immediately on hide, parent loss, logout,
  revocation or destruction.
- [ ] Keep one outstanding frame per watch, one shared latest image per tab
  and round-robin delivery. Skip watches awaiting ACK. Pause writes while
  the socket has buffered output. Preserve the last static image on child
  replacement and resend it without duplicating upstream watches.
- [ ] Keep the existing 15-second server deadline on each outstanding ACK
  and blocked write. On expiry close the shared preview socket with `1013`
  and send `browser-preview-retired` over the live primary with the original
  pairing request ID. Reconnect once for all watches. Ignore late retirement
  notices from replaced sockets. A static page with no pending ACK is healthy.
- [ ] Expose connecting, live and reconnecting states through
  `BrowserTransport` and the tab registry. Label a retained image as stale on
  disconnect. Show a proxy route hint only after sustained preview connection
  failures while primary is healthy.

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

## Evidence and acceptance

An isolated Chromium 156 experiment used synthetic JPEGs at quality 70 and
timed parsing through canvas draw. Median batch times per frame fell from
9.0 to 6.1 ms at 800×600 and from 17.9 to 10.1 ms at 1280×720. The larger
message shrank from 635,824 to 476,926 bytes. A separate release-mode Rust
check on that payload measured 0.98 ms for the hub's repeated validation and
0.25 ms for strict decoding. These local measurements exclude network delay
and production fan-out. Use them to prioritize work. Set release criteria
from the end-to-end tests below.

| Test area | Required checks |
| --- | --- |
| `contract/__tests__/browser.test.js` and `crates/garcon-contract/src/browser/tests.rs` | Share a synthetic binary fixture. Round-trip metadata and JPEG bytes, including a view with a nonzero offset. Reject empty, truncated, oversized, invalid UTF-8 and wrong-lane messages. |
| Under `crates/garcon-http/src/`, `ws/bulk/tests.rs`, `ws/server_sockets/tests/bulk.rs` and `browser_hub/tests.rs` | Ticket refusal preserves a live socket. Verify expiry, quota separation, partial writes and static replay. Withhold A's ACK, ACK B, then lose the proxy. Expect one preview retirement at 15 seconds and a live primary. |
| `connection.test.ts` and `browser-transport.logic.test.ts` | Pairing replies bypass the message log regardless of consumer order. Test retry delay, 30-second cap, temporary quota exhaustion, auth closure and stale callbacks. |
| `browser-tab-registry.logic.test.ts` and `browser-viewer-controller.logic.test.ts` | Two surfaces share a watch. Exercise a throwing callback, detach, a rejected decode and a five-second timeout. A fresh frame paints while the old promise remains pending. A late bitmap closes without painting or sending a second ACK. |
| `BrowserSurface.test.ts` | Check one-second reuse only on a visible pane switch, immediate cancellation on hide or logout, a fresh watch on return, stale image labeling and proxy hints gated on primary health. |
| `integration-tests/tests/server/browser-web-bulk.test.ts` and `executor-browser-bulk.test.ts` | Preserve the 16-viewer responsiveness test. Add two busy tabs on one child, concurrent file reads, terminal echo and a chat turn. Check one primary and one preview per viewing client, with no frames on primary. |
| `integration-tests/tests/chromium/browser-web-bulk.test.ts` | Verify actual paint, base-prefixed proxy upgrades, blocked and replaced preview sockets, visibility restoration and logout. Repeat interaction checks on mobile WebKit. |

Paths above identify the baseline suites. Update their names and helpers
with the route. Run from the repository root with the integration dependencies
and a Chromium executable configured. Confirm browser tests actually ran.

```sh
bun test ./contract/__tests__/browser.test.js
bun run --cwd web test src/lib/ws src/lib/browser src/lib/components/browser
cargo test --locked -p garcon-contract -p garcon-http -p garcon-runtime -p garcon-link -p garcon-remote-client -p garcon-executor
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
for backend in local remote-controller-dials remote-executor-dials
do
  GARCON_TEST_EXECUTION_BACKEND="$backend" bun run test:integration:server
done
bun run test:integration:chromium
bun scripts/protocol-review-gate.ts "$(git merge-base origin/main HEAD)"
```

Compare p95/p99 primary ping, terminal echo, input-to-paint time, controller
event-loop stalls, delivered bytes, skipped frames and reconnects against
the baseline under the same load. Record counts and timings only. Retain
the current sub-500 ms worst ping assertion for the fan-out fixture.

## Deployment

Update [proxy instructions](./transport.md#web-preview-sockets), the
[browser contract](./browser.md), [operator notes](../cli.md) and PR migration
note together. Use a `Protocol-Unchanged:` trailer on commits touching curated
wire files only for web delivery, explaining why the executor wire is unchanged.
Forward both base-prefixed upgrades and subprotocols before
deploying the matched controller and web build. No persistent data or new
dependencies are required. Roll back the web client, controller and proxy
route together. For a later executor wire change, roll workers back with
the controller. Remove this plan once its decisions and checks are in the
live contracts and any remaining work has a durable home.
