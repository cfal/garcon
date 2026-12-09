# Linux VM

Status: exploratory, 2026-12-09. A browser-hosted Linux machine whose network
leaves through a Garcon executor.

## Shape

The **Linux** workspace surface boots [unkernel](https://github.com/pithings/unkernel)
in the browser: Linux 7.x compiled to WebAssembly, running unmodified aarch64
Alpine or Debian user space. Nothing about the guest runs on the controller or
the executor. Garcon provides three things the page cannot provide itself:

- **Images.** The kernel and distro images come from the pinned unkernel
  release. Upstream release downloads redirect to a host without CORS, and
  the guest reads its root disk lazily with range requests, so the controller
  downloads each file once into `<workspace>/linux-vm/<version>/`, checks its
  pinned size and SHA-256, and serves it. The kernel is GPL-2.0, so Garcon
  fetches it rather than bundling it; the MIT SDK is bundled with the web app,
  and `crates/garcon-http/src/linux_vm/release.rs` must name the release of the
  `unkernel` version in `web/package.json` (a unit test checks this).
- **Network.** The guest runs Linux's own TCP/IP stack; its TCP connections and
  UDP flows reach the outside through a
  [Wisp v1](https://github.com/MercuryWorkshop/wisp-protocol/blob/f01af89902f48c720f9c2f5c9c2404194f01856e/protocol.md)
  proxy, which is what unkernel's `wispBackend` speaks. The proxy is an
  executor service, so the guest reaches the selected executor's network,
  including its `localhost`, like the executor's own processes do.
- **Persistence and setup.** unkernel keeps the guest's root changes on a
  persistent data disk in the browser (IndexedDB or OPFS). A per-distro startup
  script of Dockerfile-like lines, kept in `localStorage`, runs after each boot.

## Sessions

`POST /api/v1/linux-vm/sessions { executorId }` mints a session for the
authenticated principal and the chosen executor. The guest's disk reader and
Wisp client cannot attach credentials, so the session ID (32 random bytes) is a
capability carried by its URLs:

- `GET /api/v1/linux-vm/sessions/<id>/assets/<file>` serves release files with
  range support.
- `/api/v1/linux-vm/sessions/<id>/network/` accepts the Wisp WebSocket.

Every use re-checks that the minting principal is still current, so logout,
credential changes, and token expiry end the capability. `DELETE` ends a
session and its socket. Sessions are in memory: a controller restart ends them,
and the page mints a new one on its next boot. A principal holds at most four
sessions; minting a fifth ends the oldest, since a reloaded page cannot delete
the session it lost. A session carries one Wisp socket at a time; a reconnect
replaces the previous socket.

## Executor Service

`ExecutionNetworkProxyService` (`crates/garcon-interface/src/network_proxy.rs`)
opens a session whose packets cross the port unchanged. Local runs the
runtime's Wisp server (`crates/garcon-runtime/src/network_proxy/`) in process;
remote executors carry it over the link. Executors advertise the service as
`executorServices.networkProxy`.

The Wisp server opens with CONTINUE on stream 0 granting 32 packets per TCP
stream, re-grants as it writes, and closes a stream that exceeds twice its
credit. UDP streams carry one datagram per packet with no credit and drop
datagrams beyond 256 queued. A session holds up to 256 streams and an executor
16 sessions. Connect failures map to Wisp close reasons (refused `0x44`,
timeout `0x43`, unreachable `0x42`). Wisp flow-controls only client-to-server
data, so the proxy bounds the other direction itself: a session stops reading
its sockets while more than 1 MiB of delivered packets are unacknowledged, and
the controller acknowledges packets once the browser socket has written them.
A sink that cannot take packets keeps them and is offered them again after
50 ms.

## Transport

`networkProxy.open`, `networkProxy.send`, and `networkProxy.close` are
`session`-continuity calls on the **bulk** lane, and the executor's packets
return as `network-proxy` notifications on the same bulk session, offered under
the bounded output admission. Guest downloads therefore share capacity with
Files and Git rather than with chat and terminal output on primary. The
controller names each session before opening it, because the executor's first
packet can arrive ahead of the open reply. One `networkProxy.send` is in flight
per session; it carries the client packets read meanwhile and the bytes
acknowledged since the last call, and the controller stops reading the browser
socket while 64 packets wait, so a slow link holds the browser back through
TCP. Packets cross as base64 because link frames are JSON.

A session belongs to the bulk lane session that opened it. Losing that lane,
or the primary that fences it, closes the session on both peers; the browser's
socket closes and unkernel's Wisp client reconnects through a fresh session on
the replacement lane. The guest sees its open connections reset, as after a
network change. There is no stream resumption or replay.

## Browser

`web/src/lib/linux-vm/` boots the guest with `worker: true` and one CPU, so a
busy guest does not stall Garcon's own event loop. Worker mode carries the
persistent data disk, the Wisp network, and the wland desktop; without cross-origin
isolation, wland copies each damaged window region through the worker instead of
reading guest memory in place. Debian boots with `shm: true` and `kw.wayland=1`,
so `wland <app>` in the guest opens the app as a window in the surface's Desktop
view; Wayland apps and X apps through Xwayland both work, and Firefox ESR renders
pages over the executor's network. The persistent disk is written by one browser
tab at a time, held by a Web Lock; another tab boots with an in-memory copy.

The startup script parses Dockerfile-like lines (`RUN` optional, `#` comments,
trailing `\` continuations). Each command runs as root in its own shell after
every boot, stopping at the first failure; the console itself signs in as the
image's `user`. Because the disk persists, commands should be idempotent.

The SDK is bundled, but Vite is told not to copy the kernel and guest GL and
Vulkan renderers that it resolves next to itself (`web/unkernel-assets.ts`):
the kernel comes from the session's assets and the surface boots without guest
GL or Vulkan.

## Limits

- Wisp has no half-close, DNS, or connect acknowledgement: the guest's
  `shutdown(SHUT_WR)` is not forwarded, names resolve to placeholder addresses
  that the proxy resolves at connect, and a refused connect shows up as a
  reset. These are unkernel's documented Wisp limits.
- The proxy is not a policy boundary beyond authentication: a signed-in user
  can reach anything the executor can, as they already can through a terminal
  on it.
- The Garcon page is not cross-origin isolated, so the guest runs on one CPU.
- The session ID is part of every asset URL, so the browser cannot reuse its
  HTTP cache for the 13 MiB kernel across reloads; the page keeps the compiled
  kernel for Restart.
- A closed tab never deletes its session. Sessions hold no resources until a
  socket opens, and the per-principal limit bounds how many accumulate.
- A persistent disk on the executor (for example a 9p mount served through the
  Files service) is a possible follow-up; today the data disk lives in the
  browser.
