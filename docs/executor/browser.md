# Browser Tabs On Executors

Status: implemented on Local and remote Linux and macOS executors, 2026-12-08.
This contract governs the executor-owned preview browser: tab lifetime, frame
streaming, input arbitration between people and agents, agent automation through
`garcon-cli browser`, and the agent site policy. It follows the
[transport](./transport.md) and reuses the service shape of
[terminals](./terminal.md).

## Decisions

The [browser preview transport decision](./BROWSER_PREVIEW_TRANSPORT.md)
records the alternatives, measurements and criteria for revisiting socket sharing.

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
- People watch a tab as a JPEG screencast over `/ws/browser-preview`. The
  newest unsent frame wins at every hop. Input travels back over
  the primary `/ws`. On the executor link, frames use the bulk lane and tab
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
  every agent request after service resolution and the final authority check.
  For remote calls the browser client rechecks the originating grant and
  cancellation and refreshes the policy after lane acquisition, including
  each retry known not to have reached the executor.
  The executor enforces it at execution time against the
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
recordings, out-of-process iframe snapshot references, tunnelling a remote executor's
pages into the viewer's own network, and moving a tab between executors.

## Boundary

```text
Browser surface + tab registry                garcon-cli browser (agent)
          |  /ws watch, input                         |  HTTP or executor gateway
          |  /ws/browser-preview frames, ACKs         |
          +---------------- Controller ---------------+
                     BrowserController (garcon-http)
                     agent site policy (garcon-stores)
                              |
                     ExecutionBrowserService
                              |  Noise primary + bulk
                     Local (loopback) or remote worker
                              |  BrowserRuntime
                     Chromium (pipe)
```

`ExecutionRuntimeApi::get_browser_service()` exposes the typed service. Both
managed Local and remote workers use the link ([ADR-037](../rust/DECISIONS.md#adr-037-spawned-managed-local-executor-over-loopback-websocketlink)).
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

When the default executor cannot create a browser tab or terminal, the inline
action and add menu offer an explicit host choice if another executor can.
Even when Local is the only available host, creation requires selecting it.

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
`tab-closed` on the primary session that subscribed. Holder, dialog and close changes are reliable
control traffic. Page-driven title and history changes coalesce to the newest
snapshot and retry when primary has room; close invalidates pending metadata. Frames travel as `browser-frame` notifications on the bulk
session that carried the watch; either kind on the other lane retires the
session. Frames are offered with the terminal output admission check, which
holds each lane's frame backlog under 2 MiB, and dropped when the session lacks
capacity; the runtime keeps the newest undelivered frame per tab and offers it
again after 100 ms, so a static page cannot be left showing a stale image.

A watch belongs to the bulk session that carried it and ends with that session.
Each viewer counts toward demand only after service resolution. Removing a
pending watch invalidates its attempt even if the viewer immediately rewatches.
The controller records the tabs it watches and, when a replacement bulk session
becomes ready, sends each watch again; a tab that closed meanwhile is
forgotten. While bulk is unavailable, tabs stay controllable over primary and
the viewer keeps its last frame. Frames never fall back to primary. A fresh
executor stream ID distinguishes each watch attempt, even on the same bulk
session. A late notification cannot populate a replacement watch.

Chromium's screencast is acknowledged no sooner than 50 ms apart, which caps a
tab near 20 frames per second, and runs only while some connection watches the
tab. Viewports are limited to 3840 by 2160 physical pixels, frames are scaled
to fit 1920 by 1200, and a tab whose frames exceed 768 KiB of base64 lowers its
JPEG quality from 70 to 50 and then 35; at the quality floor oversize images trigger
geometrically smaller capture dimensions and a screencast restart, without
changing CSS layout. The executor link admits at most 1,572,864 bytes of valid
base64 per frame. Screenshots stay under 6 MiB of base64, scaling down when needed,
so they fit the executor CLI's 8 MiB reply. Starting, stopping and resizing
the screencast are serialized per tab. A page committing a navigation into
another renderer refuses to start a screencast; the watch stays registered and
the main frame's next navigation or stop of loading starts it.

The executor requests `sendLastFrame` on every
[`Page.startScreencast`](https://chromedevtools.github.io/devtools-protocol/tot/Page/#method-startScreencast).
When the frame window fills, supporting browsers keep the newest pending
paint for the next acknowledgement. This matters when an animation stops
and no further repaint is coming. Preview delivery remains best effort.

On the web leg, primary owns up to eight watches including pending attempts.
Each `browser-watch` uses a fresh `watchId`. A stale `browser-unwatch` is inert.
All watches share one [paired preview socket](./transport.md#web-preview-sockets).
The controller decodes base64 once per accepted frame and retains the latest
JPEG per executor, runtime and tab. A binary message contains a four-byte
big-endian header length, a UTF-8 JSON header (1–4,096 bytes) and a nonempty
JPEG of at most 1,179,648 bytes. The `browser-frame` header carries
`executorId`, `runtimeId`, `tabId`, `watchId`, `seq`, `width`, `height`,
`viewportWidth` and `viewportHeight`.

Each watch has one frame in flight. Only a JSON `browser-frame-ack` from
the current socket matching executor, runtime, tab, watch and sequence
restores credit. The client acknowledges after the attached surfaces draw
or discard the image. A viewer gives each decode five seconds. It retries
a timed-out current frame once if fewer than two native decodes are still
pending. On exhaustion, it releases its credit and pauses until a decode
settles. It closes late bitmaps without painting. A blocked write or missing
ACK for 15 seconds closes only the preview socket (1013). A static image with no
outstanding ACK has no frame inactivity timeout.

When the current child ends, the controller sends `browser-preview-retired`
with the original pairing `requestId` over its live primary. This covers a
proxy dropping only the controller-facing leg. A matching retirement or
socket failure triggers a shared retry with jittered backoff capped at
30 seconds while needed. A socket resets the backoff only after ten seconds
open and delivery of a current frame. Reattachment offers the retained image
even on a static page without another executor watch. A stale retirement has no effect.
Tab close, runtime replacement and last unwatch retire demand. Logout clears
previews.

Input is applied in arrival order through one queue per
tab. Viewer input and resize each use the active primary session once. An
unavailable or retired primary reports an error rather than replaying the
event on a replacement session.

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

Take gates input while outstanding agent work settles or is terminated in
Chromium. The previous holder stays visible until then: losing the caller or
timing out a protocol waiter is not evidence that JavaScript stopped.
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
Every automation request can claim control. The CLI treats even a snapshot,
wait or screenshot as a mutation on reply loss, without retrying. Screenshot
output checks precede submission.

The controller returns only `tabId`, `holder` and `dialogId` for tab metadata
on both private CLI paths, including release and automation. User-held tabs
always have a null dialog ID. Web inventories retain full metadata. Each
opening has a new dialog ID; answers must match it (`browser dialog <tab-id>
accept --dialog-id <id>`). Replacement resets the draft, and stale answers
fail without dismissing the new prompt. After possible page mutation,
`BROWSER_ACTION_PARTIAL` (422) means inspect before retrying, never replay.
Evaluation is bound to the authorized document context, not whichever page
occupies the tab at dispatch. Snapshot references share bounded document
metadata rather than copying full URLs into each reference.

A snapshot walks the accessibility tree of the main frame and its in-process
frames and renders it as indented lines such as
`- button "Sign in" [ref=e12]`. Reference numbers never repeat within a tab.
A frame commit or detach during capture invalidates the snapshot before it can
publish references. References belong to the tab's latest snapshot
and are cleared by a newer snapshot or a main-frame navigation; a cleared
reference fails with `BROWSER_STALE_REF`, telling the agent to take a new
snapshot. The text is capped at 20,000 characters and evaluation results at
64 KiB.

`scroll --ref` alone brings the referenced element into view. Snapshots follow
document order, not the viewport; use `evaluate` to inspect omitted content.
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
description. The page serializes evaluation results and sends only a bounded
prefix to the executor, which clips to 64 KiB on a UTF-8 boundary. The CDP
reader skips messages over 64 MiB through their delimiter, failing the
identified call or dropping the event without disconnecting other tabs.
Accepting a `prompt()` without text submits the dialog's
full default text, independent of the 2000-character preview. Explicit answers
over 65536 characters are rejected; text is refused for every other
dialog kind. An upload path that is relative, missing or not a regular file is
reported as such. Typing empty text clears the field before submission. A select
with any unmatched choice rejects the whole request and keeps its previous selection. Typing requires an editable
target and verifies focus before insertion, deletion and submission.
If Chromium moves focus out of the editor during insertion, `type --submit`
fails without pressing Enter even if the text was inserted.
Pointer checks bound the depth of the hit frame chain, not the number of siblings.
Click reports the pressed button's mask on press and zero on release.

Chromium pauses new pages until interception is installed and a popup has
inherited the opener's policy and initiating frame origin captured at attachment.
A control hand-off during attachment discards the popup. Popups count against the eight-tab limit. A popup that would exceed it is
closed as soon as it attaches, while the page's `window.open` still returns a
window object, so the page cannot tell that the popup was refused.

Open reserves capacity until creation settles. Cancellation or initial navigation
timeout does not abandon an outstanding target creation: a late reply closes
the target. Upload paths and centre scroll hits are checked before claiming
and at dispatch. Upload checks follow the target's live ancestor chain without
counting unrelated siblings. Wait polls and sleeps share one deadline.
Snapshot refs count only emitted lines; omitted frames mark truncation.
An unreadable child accessibility tree is labeled as unavailable and marks
the snapshot incomplete.
Initial navigation
failure closes that target unless control has changed hands. Explicit close
retains the tab until Chromium confirms closure or the target is lost.
Queued viewer input expires on control hand-off.
Navigation errors return `BROWSER_ACTION_FAILED` (422) without closing an
existing tab or replacing the viewer’s address draft. A failed navigation can commit Chromium's main-frame
error document. Agents can inspect it, take control and navigate away, but
cannot upload or download from it. Reload checks the attempted URL and
history navigation checks the selected entry. Child errors remain restricted.

## Viewer

Only open, visible panes in a visible document watch a tab. Surfaces showing
the same tab share a watch. An ordinary pane switch can reuse an open preview
socket for one second. Hiding the document or losing primary cancels this
grace period. The viewer marks a retained image as stale while reconnecting
and suggests checking the proxy route after sustained preview failures with
a healthy primary.

To watch beside a chat, keep the chat on the left and use the right pane's
**Browser tab actions** (globe) → **Open browser tabs** → the agent's tab.
If the globe is hidden, use the pane's **+** menu. On mobile, turn on
**Browser** under **Settings > Appearance > Mobile navigation bar**, then
choose **Browser** in the bottom navigation to open a listed tab or create
one on a chosen executor.

While the agent holds the tab, the live page stays visible below a status
bar. Watching neither sends input nor resizes the page. Choose **Take
control** to interact, then **Let agent continue** to release the tab.
In a narrow pane, **Let agent continue** is under **View actions**.

The Browser surface lists each executor's tabs, including ones agents opened,
and draws the newest frame on a canvas, acknowledging each one. It sizes the
tab's viewport to the surface while the user or nobody holds the tab, and
letterboxes instead while an agent holds it, so the page does not reflow
under the agent. Scale rounds down to stay within 3840×2160 physical pixels.
Viewers resize on local size changes and gaining resize authority, not on
another viewer's resize. Only a successful `browser-resize-result` for the
current target and latest `resizeId` confirms the viewer's request.
Closing the surface only stops watching; the toolbar's Close
closes the tab on the executor. Browser surfaces are not saved in the
workspace layout. Every `/ws` socket receives tab events; a
`browser-error` whose message named no valid executor carries a null
`executorId`. Integers on the wire are JavaScript numbers, so both sides read
`1` and `1.0` alike.

An accepted inventory supersedes older pending tab replies, so a relist
cannot let an earlier navigation resurrect a closed tab.
An address submission clears only its own draft, never a newer edit.
Reconnect invalidates pending inventories and mutation replies before a fresh
list. Mutation versions are retained only while an older request needs them.
Authentication expiry ends viewer demand even without incoming traffic.
Frame and browser topic delivery stop at the claims deadline.
Shift+Escape returns focus to the address bar without sending Escape to the
page. Tab, Shift+Tab and plain Escape still go to the page.
On blur the viewer releases each held key using the original keyboard event.
`browser-resize-result` confirms executor completion or reports admission or
execution failure on primary. Only the latest matching target and `resizeId`
can confirm the viewport. Reconnect, timeout or retryable failure resends the
latest eligible size with a fresh ID, independently of frames; input never retries. Touch gestures must start
inside the page, not in the letterbox margins.
The viewer forwards committed soft-keyboard text from input events unless a
key, composition or paste already supplied it. Accepting an untouched prompt
sends null to use the full default; clearing the field sends an empty string.
Viewer demand survives a primary replacement even when bulk is not yet ready.
Only known executors get input queues. Input queues per tab before
subscription and does not wait for bulk watch
restoration. Each tab queues at most 64 pending events, combining consecutive
pointer moves or compatible wheel deltas from the same viewer without crossing
discrete events. Overflow reports `EXECUTOR_BUSY`. Release, agent takeover,
tab closure and executor disconnect invalidate queued input. Metadata-only
updates with an unchanged holder leave the queue intact. Socket closure
removes all local demand immediately; each last-viewer unwatch independently
rechecks demand before contacting its executor. The executor also
checks its control epoch before dispatching received input to Chromium.
Transient subscription failures retry while the same executor generation is
ready, with backoff from 100 ms to two seconds. A first watch retains its
uncounted viewer slot across transient subscription failures. Bulk recovery
checks the active lane before replacing each watch's retry token.
Busy watch and unwatch requests retry on the same bulk session
with backoff capped at two seconds while the request is still current.
An initial bulk timeout reports the interruption but retains demand until
bulk recovers, the viewer leaves, or the tab closes. Close notifications
retire the corresponding runtime's watch before the next bulk replacement.
Rewatch uses the original runtime and checks demand across awaits. A stale
viewer cannot replace a shared watch. Only the latest watch request can
confirm or retire its subscription. Each viewer
tab has at most one retry deadline for the outstanding frame.

### Native form controls

Chromium paints the menu of an ordinary single-choice `<select>` in a
separate popup widget, which `Page.startScreencast` does not capture. The
executor therefore registers a fixed script in the `garcon` isolated world
of every page, popup and out-of-process frame. Just before Chromium opens a
menu, the script switches that select to Chromium's customizable select,
which renders the menu inside the document, so the existing screencast and
input paths carry it. No preview channel or wire message is added.

The script prepares an enabled, closed, single-choice select whose parsed
`size` is at most 1. It holds `appearance: base-select` on the select, with
its computed size, padding and font, and on its `::picker(select)`, using
two paused, element-scoped Web Animations effects built in its own world.
Paused effects never replace page animations. It writes no markup, inline
styles or stylesheets, and never moves focus, stops propagation or cancels
a default action. It ignores untrusted and already cancelled events, and it
skips a select whose control and picker already compute to `base-select`.

- A primary-button press on an unfocused select prepares it when the press
  focuses it, so options added by focus handlers appear. Focus on the select
  or an enclosing open shadow root counts, as does the previously focused
  control losing focus to it, even when that control's `blur` handler
  redirects focus.
- A press on a focused select, or an opening key, prepares it before the
  default action. Opening keys follow Garcon's key encoding: Space with or
  without Alt or Shift, F4 without Alt or Control, Alt+ArrowDown or
  Alt+ArrowUp, Enter except on macOS, and plain ArrowDown or ArrowUp only on
  macOS. A select whose control already computes to `base-select` opens with
  any arrow key.
- The picker inherits the select's background and text colour only while
  the select's computed background colour has no alpha component in
  Chromium's serialization and the picker's computed background and text
  colour then both match the select's when composited over opaque black
  and over opaque white, which tolerates Chromium re-serializing an
  inherited translucent colour. When either computed colour differs from
  the select's beyond that one-unit tolerance, for example because an
  important author declaration keeps a distinct picker colour, both
  overrides are dropped and the picker keeps its own colours. Each check
  while open retries the pair while the select's background is opaque, so a
  picker whose important declaration stops applying, for example on
  `:hover`, adopts the select's colours again. Inheriting both keeps a
  dark select with unstyled options from opening dark text on its dark
  background.
  The picker also resets `text-indent` to `0px`, so option text stays
  readable. Author declarations are never mutated, but while both
  overrides hold they replace the picker's computed foreground and
  background, including normal declarations on `::picker(select)`, until
  they are released.

The script cancels only its own effects: before the next press or key once
the menu has closed, at the next frame after other input, within 250 ms
once the menu is invalid, when the document is hidden, and on a trusted
`resize` targeting the window, so a size held from the previous layout
never outlives it. Releasing the effects normally closes the menu because
the select's appearance reverts; a page whose own rules make the select
and its picker `base-select` at the new size keeps it open. The script
never dismisses the menu or moves focus itself, and the next opening
measures the resized control. A window `resize` whose timestamp is not
later than the preparation, while the viewport still has the size the
effects measured, is ignored, so a resize still queued when the user opens
the menu does not close it. Chromium coarsens timestamps, so a tie counts
as earlier. Element `resize` events, such as a video changing resolution,
and visual-viewport-only resizes such as pinch zoom leave the effects in
place. A menu is valid
while Chromium reports it open, its select is connected, enabled, visible,
not inert and not inside a same-origin frame that is hidden, inert or has a
zero-sized viewport, its document has focus, nothing outside the select has
focus, and the select has not itself taken focus back. A check that throws
also releases the effects.

Installation is recorded on the document and on the window of the `garcon`
world. A document rewritten with `document.open()` or replaced while its
window survives, as with a `javascript:` URL, re-arms the existing
installation instead of adding listeners. When a select moves to another
same-origin document, the receiving document has the previous one release
its effects first.

While open, a prepared select behaves as a customizable select:

- With a focusable option, opening moves focus to it, so the select fires
  `blur` and `focusout`. A menu opened before its options arrive keeps
  focus on the select; later options are mouse-selectable, and keyboard
  navigation reaches them after reopening.
- After a choice Chromium focuses the select again, so a `change` handler
  that blurs or moves focus loses it back to the select.
- Keys pressed in the menu reach the focused option and bubble through the
  select. Navigation starts at the selected option when it is focusable,
  otherwise at the first focusable option.
- A select that refocuses itself, for example on `click`, closes its menu.
- A select that stops rendering while open keeps `:open` until it renders
  again. One whose author style keeps its own appearance at `base-select`
  can then stay open without the script's effects.

The executor runtime keeps this best effort and fenced:

- Optional setup never waits for a reply: lifecycle events and the
  permanent registration on every session, and the Runtime domain on
  out-of-process frames, are sent without awaiting their replies. Chromium
  handles a session's commands in order, so they still precede the debugger
  release, which waits only for required setup. Neither their failure nor
  their silence delays it.
- An out-of-process frame session tracks the registration as absent,
  pending or registered across renderer crashes. A task owned by the
  session records the reply whenever it arrives and forgets it when the
  session ends, and the session sends at most two registrations in total.
  An error reply, including one caused by a crash, counts as not
  registered. A frame resumed before its registration is confirmed is
  initialized by the coalesced pass below.
- Current documents are initialized by one coalesced pass per session at a
  time, queued by frame commits, by the `init`, `firstPaint` and
  `DOMContentLoaded` lifecycle events, by popup adoption and by crash
  recovery. Each pass ensures a `garcon` world and evaluates a guarded
  expression addressed by that world's `uniqueContextId`, which Chromium
  never reuses. The expression runs the script only when the document has
  no installation, and returns `undefined`. Work queued for a document is
  skipped once the frame commits another document or detaches.
- No command is sent and no debugger is released for a session that has
  detached, crashed, closed or been shut down. Every setup step rechecks the
  session and its renderer generation, and `Inspector.targetReloadedAfterCrash`
  runs setup again for the replacement renderer. A page whose renderer
  crashes is closed. Paused requests are buffered only for a session that a
  pending attachment can still claim, and are discarded when it ends.
- The title watcher in the same world installs once per document and
  follows rewritten documents and replaced `<head>` elements.
- Abandoned untracked calls, such as a cancelled open's setup command,
  release their pending replies. Agent evaluations, dialog operations and
  target creation keep their existing settlement rules.

Accepted limits, where the menu stays in Chromium's invisible popup or the
script does extra work:

- Page scripts that stop or redirect activation or focus events beyond what
  the script observes, or change the select's eligibility, `size` or
  rendering mode while it opens. This includes stopping all six focus
  events in a shadow root with `stopImmediatePropagation()`, removing the
  departing control from its `blur` handler, capture listeners that stop
  `mousedown` or `keydown` after `document.open()`, and opening the menu
  with `showPicker()` from a cancelled `mousedown`, like any other
  programmatic `showPicker()` call.
- Selects inside closed shadow roots, which the script does not pierce.
- A cross-origin embedding frame hidden or made inert while its picker is
  open; the effects remain until the picker closes or the frame loses
  focus.
- Chromium versions without customizable select, and important author
  declarations that keep either part from computing to `base-select`.
- Other author styles on the select are inherited by the picker, as for any
  customizable select.
- During closed-select typeahead, Space briefly applies the effects, so
  page key handlers can observe `base-select`; the select stays closed and
  selection follows Chromium.
- On rare recovery paths, such as a registration kept by Chromium despite a
  crash error, the idempotent script can run more than once in a document.
- The two effects are visible through `getAnimations()` while a menu is open.
- Datalist suggestions, date, time and color pickers, autofill, file
  choosers and context menus are separate widgets and are not captured.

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
holds a tab and after release until a user takes control, every document request, top-level or in a frame and including each
redirect hop, is intercepted and fails when its site is denied, so a permitted
page cannot reach a denied one by embedding or redirecting to it, including
another port on the same host. Access is also checked against the destination
before navigation, the committed page before agent Take or any navigation
(including Stop), the current page before every action and every `wait`
poll, and the landing page after an action. Snapshot refs remember their
frame; a denied frame is listed without content, and actions and uploads are
authorized against the ref's frame. Uploads check the live target frame and
its ancestors before claiming control and again before dispatch.
Screenshots require every frame to be authorized before and after
capture, with no intervening document replacement. The same check runs before
claiming control. Chromium exposes isolated iframes through separate sessions.
Each isolated session starts paused until document interception and recursive
attachment are active. Session-local committed origins identify download
initiators. Frame owners do not receive snapshot refs. Pointer actions check
the receiving frame chain at the dispatch point. Visible ref centers are
hit-tested without scrolling before claiming control. If frames change during
a hit test, a second hit must resolve to the same sessions, frames and document
loaders. Unrelated frame commits do not interrupt a click. Keyboard input fails closed
when a closed shadow root obscures the focused descendant.
Press checks the focused frame chain before claiming control and again before
dispatch. Only changes to that chain matter, not commits in unrelated frames.
Key release completes the authorized stroke even if keydown triggers navigation.
Only chain depth is limited, not the number of siblings. Snapshot
labels and policy errors use redacted URLs. Screenshots start at the visual
viewport's current scroll offset, including when captured at reduced scale.
Screenshots check each session's committed frame tree, including nested
isolated children, with a shared limit of 20 frames. Keyboard input follows
the focused frame chain across sessions, including the Enter key for submission.
Isolation alone does not deny access; unresolved or denied origins do. Dialog answers
check the initiating frame's recorded origin and the current top document.
URL waits include the fragment without using it for authorization. Actions and wait polls
check the committed document, including a blank popup's inherited origin.
Agent release retains the policy supplied at release. Blank and srcdoc children inherit their
parent's origin. Top-level opaque blank pages use the transfer defaults;
unknown origins fail closed. Downloads check the top page, initiating frame
and download URL. JavaScript dialogs on a denied
page cannot be answered by an agent. The policy does not apply to the user, who
may visit any `http` or `https` URL.

Profiles and downloads live in a base directory created with mode `0700`;
a pre-existing base directory that is a symlink, belongs to another user or is
open to others is refused. Completed downloads move into a per-tab directory
under a name reserved atomically, so equal names never overwrite each other,
and are listed on the tab with their executor path. They are removed when the
tab closes, including a move that was still in progress. Failed moves discard
the staged download and any reserved destination.
Each Chromium generation owns its staging directory. Browser loss retires
that directory off-loop, including partial downloads, independently of the next launch.

Tab and download URLs in listings and events are limited to 8192 bytes each.
Data and blob URLs show only scheme, size and, for data, media type. Policy
checks use the original URL. With eight tabs and ten downloads per tab, the
combined URL fields occupy at most 704 KiB before JSON escaping.

## Security

A tab is a full browser running as the executor's OS user. It can reach any
network address that user can, including the executor's loopback services, so
a remote executor's tabs are as powerful as a shell there. The site policy
limits what agents do; it is not a sandbox. Page content, frames, keystrokes
and screenshots are never logged.

Large CDP replies decode off the executor loop. Evaluation results are encoded
and released off-loop with a 64 KiB output buffer. Snapshot rendering also runs
off-loop and visits at most 8192 accessibility nodes across 20 frames. The CDP
transport retains headroom for screenshots before scale retries.

## Verification

- `integration-tests/tests/server/browser-web-preview.test.ts` holds one web
  child while a second viewer, primary control and an active turn progress.
- `integration-tests/tests/chromium/browser-web-preview.test.ts` checks real
  canvas paint, automatic static-page repaint after a split proxy connection
  without replacing primary, visibility changes and logout. It also opens a
  select in the resized viewer, clicks its painted option row and reopens
  it from the keyboard, measuring only in frames of the current size.
- `integration-tests/tests/webkit/browser-web-preview.test.ts` checks that a
  tap in the mobile viewer changes the pixels painted by the preview, and
  that taps on a select and its painted option row commit the selection.

- Runtime unit tests drive a real headless Chromium when
  `GARCON_TEST_BROWSER_EXECUTABLE` is set and otherwise cover discovery,
  policy, key mapping and snapshot rendering without one.
- Select-picker runtime tests drive real input and decode screencast frames
  for the painted option row. They cover mouse and keyboard activation and
  dismissal with style and geometry restored; native rendering for list
  boxes, multiple selects, important `appearance` and already customizable
  selects; explicit `size` values; page animations kept intact; readability
  of option text across author colours, including colours declared only on
  the select, a translucent select text colour, important picker
  backgrounds and text colours, and an important picker background that
  stops applying while open; release,
  refit and repaint after a viewport resize, and no release on a video's
  trusted `resize`; an opening key that precedes the dispatch of a queued
  viewport `resize`, in the page and in a responsive same-origin frame;
  focus-populated and late options;
  shadow roots, cross-site and same-origin frames, popups, rewritten and
  replaced documents, moved and adopted selects and a strict CSP page; and
  release on hiding, inertness, disabling, collapsed frames and focus
  changes. They also pin the accepted limits and behaviour differences
  above, including typeahead and the single set of window listeners.
- Protocol doubles cover the runtime lifecycle: registration before debugger
  release and its failure, prompt page and frame release while optional
  setup replies are withheld, late and capped registrations, coalesced
  initialization by commit and lifecycle event addressed by
  `uniqueContextId`, superseded and detached frames, and detachment,
  destruction, crash, reload, connection loss and shutdown at each setup
  step, with no stray command, release or buffered pause. Their protocol
  reads are bounded so a missing step fails rather than hangs.
- Contract tests pin the wire shapes, policy matching and JavaScript-number
  integers; link and route-inventory tests cover the new methods and routes.
- `integration-tests/tests/server/executor-browser.test.ts` uses
  `GARCON_TEST_BROWSER_EXECUTABLE` or an installed Playwright Chromium and
  skips without one. On Local and both remote dial directions it opens,
  watches, drives and closes tabs, checks control hand-off, the site policy and
  survival of a controller restart, and runs `garcon-cli browser` directly and
  through the executor gateway. It also opens a select through viewer
  input and requires preview frames showing the option row, the committed
  page and the keyboard-opened menu.
- `integration-tests/tests/server/executor-browser-bulk.test.ts` streams a
  busy page through a TCP proxy in both dial directions. It requires the frame
  bytes to cross the bulk connection with primary carrying under a tenth as
  much, a turn and tab navigation to finish while bulk is held, and frames to
  resume after the bulk connection is replaced without the viewer watching
  again.
- Web tests cover the tab registry, transport, input mapping, viewer, surface
  and policy editor.
