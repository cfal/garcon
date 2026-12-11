# Browser Tabs On Executors

Status: implemented on Local and remote Linux and macOS executors, 2026-12-08.
This contract governs the executor-owned preview browser: tab lifetime, frame
streaming, input arbitration between people and agents, agent automation through
`garcon-cli browser`, and the agent site policy. It follows the
[transport](./transport.md) and reuses the service shape of
[terminals](./terminal.md).

## Decisions

- The executor owns the browser. `localhost`, files, credentials and network
  position belong to the executor, so a tab on a remote executor reaches that
  host's dev servers without tunnels. The controller never runs Chromium.
- One headless Chromium process per executor process, launched on the first
  open and stopped 60 seconds after its last tab closes. Garcon drives it with
  the Chrome DevTools Protocol over `--remote-debugging-pipe`; no debugging
  port is opened. The browser runtime is compiled only for Unix targets; a
  Windows executor advertises no browser service and answers every browser
  call with `BROWSER_UNSUPPORTED`.
- All tabs share one ephemeral profile. Cookies and storage last until
  Chromium stops; nothing is written to the workspace. Persistent profiles are
  out of scope.
- Tabs are executor resources shared by the workspace, not by a principal:
  agents and people must see and hand off the same tabs. Eight tabs per
  executor. Agent-held tabs nobody watches close after 30 minutes without an
  agent request.
- People watch a tab as a JPEG screencast over the primary `/ws`; frames are
  droppable and the newest frame wins at every hop. Input travels back over
  the same socket. On the executor link, frames use the bulk lane and tab
  events and input use primary, so a streaming tab competes with file and Git
  transfers instead of queueing ahead of turns.
- Agents use `garcon-cli browser`, which works for every provider with a shell
  tool and returns results inside the turn. Every CLI caller, including a person
  at a terminal, acts as an agent.
- The executor arbitrates control. A tab is held by the user, by an agent, or by
  nobody. Neither side can act while the other holds the tab; a person takes
  control explicitly, which preempts the agent, and an agent can never preempt
  a person.
- The controller owns the agent site policy and attaches the current policy to
  every agent request. The executor enforces it at execution time against the
  page's current origin, so a navigation between a controller check and the
  action cannot bypass it. The policy is not reachable through the CLI.

## Scope

Open, list, navigate, reload, close and watch tabs on a selected executor;
forward mouse, wheel, keyboard and text input; set the viewport; answer
JavaScript dialogs; record downloads; and let agents snapshot the
accessibility tree and act on its references, take screenshots, evaluate
JavaScript, wait for text, and upload executor files.

Out of scope: persistent or imported profiles, audio, clipboard
synchronization with the viewer, picking elements into the composer,
recordings, out-of-process iframe automation, tunnelling a remote executor's
pages into the viewer's own network, and moving a tab between executors.

## Boundary

```text
Browser surface + tab registry                garcon-cli browser (agent)
          |  /ws watch, frames, input                 |  HTTP or executor gateway
          +---------------- Controller ---------------+
                     BrowserController (garcon-http)
                     agent site policy (garcon-stores)
                              |
                     ExecutionBrowserService
                     /                    \
          Local BrowserRuntime       RemoteBrowserService
                     |                     |  Noise RPC + browser notifications
                Chromium (pipe)      Executor BrowserRuntime -> Chromium (pipe)
```

`ExecutionRuntimeApi::get_browser_service()` exposes the typed service. Local
uses the runtime directly; remote executors adapt the same trait over the link.
`ExecutorServices.browser` is true where the platform supports it. Whether a
Chromium executable was found is reported by `list` as `available` with an
actionable `unavailableReason`, re-probed on each open, so installing Chromium
does not require a restart.

Executable discovery: `GARCON_BROWSER_EXECUTABLE`, then on `PATH`
`chrome-headless-shell`, `chromium-headless-shell`, `chromium`,
`chromium-browser`, `google-chrome-stable`, `google-chrome`, then the standard
macOS application bundles. The Chromium sandbox stays on unless
`GARCON_BROWSER_NO_SANDBOX=1` or the executor runs as root; a sandbox failure is
reported, never retried unsandboxed.

## Setup

Install a Chromium on each executor that should host tabs, for example
`apt-get install chromium-headless-shell` on Debian or Ubuntu, or Google
Chrome on macOS, or point `GARCON_BROWSER_EXECUTABLE` at any Chromium or
Chrome for Testing build. The Browser surface shows the executor's
`unavailableReason` until one is found. Containers that cannot provide the
Chromium sandbox need `GARCON_BROWSER_NO_SANDBOX=1`; see the
[Docker guide](../docker.md#agent-and-git-setup).

## Identity

```text
tab reference: (executorId, browserRuntimeId, tabId)
```

`browserRuntimeId` identifies the process-lifetime browser runtime; it changes
when the executor process restarts, not when Chromium restarts or the link
reconnects. A Chromium crash closes its tabs with reason `crashed`. Controller
routes capture the executor and tab before dispatch and never resolve them from
the selected chat.

## Service And Wire Shape

| Method | Lane | Continuity | Purpose |
| --- | --- | --- | --- |
| `browser.subscribe` | primary | session | Registers the connection's event sink and returns the tab list. |
| `browser.list` | primary | session | Tab list snapshot with runtime identity and availability. |
| `browser.open` | primary | session | Opens a tab for the user or an agent. |
| `browser.close` | primary | journaled | Closes a tab; closing a missing tab in the same runtime succeeds. |
| `browser.navigate` | primary | session | URL, back, forward, reload or stop. |
| `browser.control` | primary | session | User takes or releases control; an agent releases its hold. |
| `browser.dialog` | primary | session | Accepts or dismisses the open JavaScript dialog. |
| `browser.watch` | bulk | session | Starts or stops screencast frames for this bulk session. |
| `browser.input` | primary | session | One user input event. |
| `browser.resize` | primary | session | Sets the tab's CSS viewport and device scale factor. |
| `browser.automate` | bulk | session | One agent action; screenshots can be several MiB. |

Tab events travel as `browser` notifications carrying `tab-updated` and
`tab-closed` on the primary session that subscribed. They are control traffic
and are always sent. Frames travel as `browser-frame` notifications on the bulk
session that carried the watch; either kind on the other lane retires the
session. Frames are offered with the terminal output admission check, which
holds each lane's frame backlog under 2 MiB, and dropped when the session lacks
capacity; the runtime keeps the newest undelivered frame per tab and offers it
again after 100 ms, so a static page cannot be left showing a stale image.

A watch belongs to the bulk session that carried it and ends with that session.
The controller records the tabs it watches and, when a replacement bulk session
becomes ready, sends each watch again; a tab that closed meanwhile is
forgotten. While bulk is unavailable, tabs stay controllable over primary and
the viewer keeps its last frame. Frames never fall back to primary. Local has
no link; its runtime delivers frames to the controller directly.

Chromium's screencast is acknowledged no sooner than 50 ms apart, which caps a
tab near 20 frames per second, and runs only while some connection watches the
tab. Viewports are limited to 3840 by 2160 physical pixels, frames are scaled
to fit 1920 by 1200, and a tab whose frames exceed 768 KiB of base64 lowers its
JPEG quality from 70 to 50 and then 35; a frame over 1.5 MiB is dropped rather
than queued. Screenshots stay under 6 MiB of base64, scaling down when needed,
so they fit the executor CLI's 8 MiB reply. Starting, stopping and resizing
the screencast are serialized per tab. A page committing a navigation into
another renderer refuses to start a screencast; the watch stays registered and
the main frame's next navigation or stop of loading starts it. The controller keeps one in-flight frame per socket and tab and replaces
any newer pending frame until the browser acknowledges it with
`browser-frame-ack`. Input is applied in arrival order through one queue per
tab; mouse moves are never retried.

The executor link loses watches and the event sink with its session; tabs,
holders and pages survive. The replacement session subscribes again, lists
tabs, and restores watches for open surfaces. Losing the link is not evidence
that a tab closed.

## Control

| Holder | User input | Agent action |
| --- | --- | --- |
| none | Allowed; the user becomes the holder. | Allowed; the agent becomes the holder. |
| user | Allowed. | Rejected with `BROWSER_USER_IN_CONTROL`. |
| agent | Rejected until the user takes control. | Allowed. |

Tabs opened from the UI start held by the user; tabs opened by an agent start
held by the agent. Take control sets the user as holder; Let agent continue and
`garcon-cli browser release` clear the holder.

Every holder change advances the tab's control epoch. An agent action records
the epoch when it claims the tab and checks it before each page step, so Take
control stops an action in progress at its next step, and the call returns
only after that action has stopped. Requests are validated and checked against
the policy before they claim a tab, so a refused request changes nothing.
Resizing is refused while an agent holds the tab, so a viewer cannot reflow the
page under an agent's coordinates; the viewer letterboxes instead.

## Agent Automation

`browser.automate` actions: `snapshot`, `click`, `hover`, `type`, `press`,
`select`, `scroll`, `upload`, `evaluate`, `wait`, and `screenshot`.

A snapshot walks the accessibility tree of the main frame and its in-process
frames and renders it as indented lines such as
`- button "Sign in" [ref=e12]`. References belong to the tab's latest snapshot
and are cleared by a newer snapshot or a main-frame navigation; a cleared
reference fails with `BROWSER_STALE_REF`, telling the agent to take a new
snapshot. The text is capped at 20,000 characters and evaluation results at
64 KiB.

Clicks scroll the element into view and dispatch real mouse events at the
centre of its first content quad. `type` replaces the field's value and
inserts the text; `--submit` presses Enter afterwards. Waits poll every 250 ms
for at most 30 seconds. [The CLI guide](../cli.md#browser) lists the commands.

A wheel event returns from Chromium before the compositor applies the scroll,
so an agent that scrolled and then read or acted on the page could see the old
offsets. `scroll` therefore returns only once the scroll has settled: the
executor samples the window's offsets and those of every ancestor of the
element under the wheel point every 50 ms, and returns once they have moved
and then held still for one sample. If nothing moves within 500 ms, for
example at the end of the page or inside an out-of-process frame, it returns
then, and it never waits more than 2 seconds. Polling from the executor,
rather than awaiting `scrollend` in the page, keeps working when the page
throttles its timers or animation frames.

`press` parses its key before claiming the tab, so an unknown key fails with
`VALIDATION_FAILED` and leaves the holder unchanged. A single-choice
`select` refuses more than one value instead of keeping the last one. An
`evaluate` result of `undefined` has a null `valueJson`, so it cannot be
mistaken for the string `"undefined"`; values JSON cannot represent, such as
functions, symbols and `NaN`, come back as a JSON string of their JavaScript
description. Accepting a `prompt()` without text submits the dialog's
default text, as the browser's OK button does; text is refused for every other
dialog kind. An upload path that is relative, missing or not a regular file is
reported as such.

Popups count against the eight-tab limit. A popup that would exceed it is
closed as soon as it attaches, while the page's `window.open` still returns a
window object, so the page cannot tell that the popup was refused.

## Viewer

The Browser surface lists each executor's tabs, including ones agents opened,
and draws the newest frame on a canvas, acknowledging each one. It sizes the
tab's viewport to the surface while the user or nobody holds the tab, and
letterboxes instead while an agent holds it, so the page does not reflow
under the agent. Closing the surface only stops watching; the toolbar's Close
closes the tab on the executor. Browser surfaces are not saved in the
workspace layout. Every `/ws` socket receives tab events; a
`browser-error` whose message named no valid executor carries a null
`executorId`. Integers on the wire are JavaScript numbers, so both sides read
`1` and `1.0` alike.

## Agent Site Policy

The controller stores the policy in `browser-policy.json` in the configuration
directory and serves it only to the web UI at `/api/v1/browser/policy`.

```text
defaults: { access, downloads, uploads }       each allow | deny
sites:    [{ pattern, access?, downloads?, uploads? }]   at most 200
```

Patterns are a host (`example.com`), a subdomain wildcard
(`*.example.com`, which does not match the bare domain), optionally with a
scheme (`https://`) and port (`:3000`). The most specific matching rule decides
each permission; unset permissions fall through to less specific rules and then
the defaults. The default policy allows access and downloads and denies
uploads.

Agents may only open `http`, `https` and `about:blank` URLs. While an agent
holds a tab, every document request, top-level or in a frame and including each
redirect hop, is intercepted and fails when its site is denied, so a permitted
page cannot reach a denied one by embedding or redirecting to it, including
another port on the same host. Access is also checked against the destination
before navigation, the current page before every action and every `wait`
poll, and the landing page after an action. Snapshot refs remember their
frame; a denied frame is listed without content, and actions and uploads are
authorized against the ref's frame. Downloads are checked against both the page
that started them and the download's own URL. JavaScript dialogs on a denied
page cannot be answered by an agent. The policy does not apply to the user, who
may visit any `http` or `https` URL.

Profiles and downloads live in a base directory created with mode `0700`;
a pre-existing base directory that is a symlink, belongs to another user or is
open to others is refused. Completed downloads move into a per-tab directory
under a name reserved atomically, so equal names never overwrite each other,
and are listed on the tab with their executor path. They are removed when the
tab closes, including a move that was still in progress.

## Security

A tab is a full browser running as the executor's OS user. It can reach any
network address that user can, including the executor's loopback services, so
a remote executor's tabs are as powerful as a shell there. The site policy
limits what agents do; it is not a sandbox. Page content, frames, keystrokes
and screenshots are never logged.

## Verification

- Runtime unit tests drive a real headless Chromium when
  `GARCON_TEST_BROWSER_EXECUTABLE` is set and otherwise cover discovery,
  policy, key mapping and snapshot rendering without one.
- Contract tests pin the wire shapes, policy matching and JavaScript-number
  integers; link and route-inventory tests cover the new methods and routes.
- `integration-tests/tests/server/executor-browser.test.ts` uses
  `GARCON_TEST_BROWSER_EXECUTABLE` or an installed Playwright Chromium and
  skips without one. On Local and both remote dial directions it opens,
  watches, drives and closes tabs, checks control hand-off, the site policy and
  survival of a controller restart, and runs `garcon-cli browser` directly and
  through the executor gateway.
- `integration-tests/tests/server/executor-browser-bulk.test.ts` streams a
  busy page through a TCP proxy in both dial directions. It requires the frame
  bytes to cross the bulk connection with primary carrying under a tenth as
  much, a turn and tab navigation to finish while bulk is held, and frames to
  resume after the bulk connection is replaced without the viewer watching
  again.
- Web tests cover the tab registry, transport, input mapping, viewer, surface
  and policy editor.
