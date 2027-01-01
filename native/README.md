# Garcon Native Preview

Desktop Tauri 2 client, a Swift iOS client and a Kotlin Android client for the existing Garcon web application. Bundle identifier: `com.garconcode.garcon`.

This first milestone establishes native packaging and CI. It bundles only the
server-entry page, not `web/build`, Bun, providers, or a local execution runtime.
The selected server serves the existing UI and owns all execution. Its **Local**
executor is local to that server, not the phone or desktop client.

**Android** runs a standalone Kotlin chooser and a deployment-bound WebView.
It guards main-frame requests and redirects before connecting. **iOS uses a
SwiftUI chooser** and a confined WKWebView per scene for server switching, reload,
and confirmation-gated external links through the associated app or default
browser. Its iPad keyboard integration uses
public UIKit APIs to suppress the input accessory and shortcut bars and to
deliver Ctrl+Enter only while the focused composer is eligible. The desktop chooser uses separate native windows; it is
not assumed to work on mobile. Physical iPad interaction and App Store
distribution remain unverified. See
[platform gates](PLATFORM_READINESS.md) for the
regression harness, distribution preflight, and readiness matrix.

```mermaid
flowchart LR
    Launcher[Bundled launcher] --> Host[Native URL validation and navigation]
    Host --> Web[Unprivileged server-hosted web UI]
    Web <-->|HTTP/S and WS/S| Controller[Existing Garcon controller]
    Controller --> Executors[Local and remote executors]
```

## Run

Install the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for
the target host, then from the repository root:

```sh
bun install --frozen-lockfile
bun run --cwd native tauri dev
```

`bun run --cwd native tauri dev --release` optimizes the Rust host while retaining
Tauri's development server for the launcher. Packaged builds use embedded assets;
both modes retain the launcher's origin and route restrictions.

The CLI builds the launcher and generates platform icons from the 512 px Jade
icon in the web manifest. No frontend dev server is required. Enter the complete deployment
URL, such as `https://example.com/tools/garcon/`. Every cold desktop launch returns to
the chooser with the last URL filled in; it never connects automatically.
Use the server's **base URL**, not a chat, login, or share URL.
The first accepted
connection attempt reserves that origin's mount, even if the server fails to load.
Correcting an incorrect mount later requires a different hostname or resetting
all app data, including credentials and drafts.

On desktop, **Open server** always creates a new window, even for a server that
is already open. Other windows remain alive with their drafts and connections.
An optional name is saved with the URL and used as `<name> — Garcon` in the new
window's title. Without a name, the title is `<hostname> — Garcon`, excluding
the port and mount path. Removing a name restores the hostname fallback.
Windows for the same origin share login and browser storage, like browser tabs;
they are not separate accounts. Different origins retain their own storage.

Both release and development builds accept HTTP and HTTPS on any hostname or
IPv4/IPv6 address, including LAN and VPN servers
(for example `http://garcon.vpn.test:3001/` or `http://100.64.0.2:3001/`).
The chooser shows a red warning beneath HTTP URLs without blocking connection.
HTTP itself is unencrypted; use HTTPS unless the network or VPN is trusted.
HTTPS still requires valid certificates. A phone's localhost is the phone,
not the development machine. The separate Apple `Info.plist` files permit HTTP in
WebView content via `NSAllowsArbitraryLoadsInWebContent`, not a general native
networking exception. Apple runtime verification and App Store justification
remain platform/distribution gates. No certificate bypass, native HTTP bridge,
or controller CORS change is introduced.
Android permits cleartext HTTP for trusted local networks. The main-frame
guard does not constrain every subresource. Prefer HTTPS.

## Builds

Run these commands inside `native/`. Rust builds should set `CARGO_BUILD_JOBS=1`.

### Desktop

On the corresponding operating system, run the following command.

```sh
bun run tauri build --ci --no-sign -- --locked
```

### Android

Use JDK 25, SDK package `platforms;android-37.0` and Build Tools 37.0.0.
Run these commands in `native/` with `ANDROID_HOME` set.

```sh
android/gradlew -p android :app:testDebugUnitTest :app:assembleDebug
android/gradlew -p android :app:lintRelease :app:assembleRelease :app:bundleRelease
bun scripts/verify-android-release.ts
```

The Kotlin app uses Android System WebView, a native form and the shared
document-start bridge. It loads the selected server in a fresh session.
Tapping the current server's row returns to its page without a reload. Entering
the same address in **Add server** reloads it. Back dismisses the chooser,
navigates within the mount or backgrounds the task. File inputs use the system
picker. Update Android System WebView if the required capabilities are missing.

Debug APKs in `android/app/build/outputs/apk/debug/` have ephemeral CI keys.
Changing keys requires uninstalling the old app and loses local data.
See [Android release checks](ANDROID_RELEASE_PLAN.md) for operator signing.

### iOS

Use an Apple Silicon Mac with Xcode 16.4 or Xcode 27 and XcodeGen. From `native/` run

```sh
bun install --frozen-lockfile
bun run ios:generate
xcodebuild build -project ios/Garcon.xcodeproj -scheme Garcon -configuration debug -sdk iphonesimulator -derivedDataPath ios/build/App CODE_SIGNING_ALLOWED=NO
bun scripts/archive-ios.js
bun run test:ios-launch
```

The unsigned preview at `artifacts/Garcon-simulator.app.zip` runs on the simulator.
CI runs Swift unit tests and launcher interactions on iPhone and iPad with the
macOS 15 default Xcode, and verifies the unsigned device archive with Xcode 27.
The `ios-device` job also runs the Swift unit tests on both families with Xcode 27.
Artifact validation alone cannot attest to those runtime checks. The
[iOS release plan](IOS_RELEASE_PLAN.md) covers operator-triggered device signing
and Internal TestFlight uploads. A trusted operator runs
`bun native/scripts/ios-nomac-release.ts` with an approved main commit,
build number and private output directory. It uses the NoMac REST API to allocate a paid,
disposable Mac, seal signing inputs and retrieve the signed artifacts. After
confirmed teardown and hash verification, `--upload` delivers the IPA from
the operator host. Use `--upload-only` for a verified existing directory. GitHub Actions remains unsigned.
iOS supports 17.4+, matching the web app's declared WebKit floor. macOS requires 14.4+.

The Swift project spec (`ios/project.yml`) and icons are tracked. Running
`bun run ios:generate` writes the version config and regenerates
`ios/Garcon.xcodeproj` with XcodeGen. The standalone Android Gradle project and
its icons are also tracked under `android/`.

### Mobile icon regeneration

From `native/`, run `bun scripts/mobile-icons.js ios` or `bun scripts/mobile-icons.js android`
to regenerate the corresponding standalone project assets from Jade. Omit the
argument to generate both. The current Tauri builds still use `scripts/build.js`.

## CI

`.github/workflows/native-app.yml` runs on relevant pull requests/main changes,
manual dispatch, and reusable calls from the tag-triggered executable workflow.
It does not publish releases or use signing secrets. Its artifacts are:

- Linux x64: `.deb` and AppImage, built on Ubuntu 22.04.
- Windows x64: unsigned NSIS installer.
- macOS arm64 and x64: unsigned/unnotarized DMGs, each built on a matching Mac.
- Android: Kotlin JVM tests, lint, APK and AAB verification, debug instrumentation and an R8 connection smoke test.
- iOS: unsigned simulator `.app` zip matching the runner architecture.

The [release workflow](../docs/releases.md) attaches five previews (four desktop targets and the iOS simulator) as separate
`garcon-native-preview-*` ZIPs, each containing its original package(s), blocker
manifest, and license. Hosting these previews does not change their qualification
or enable `distribution release`. Extract before installing; AppImages need
`chmod +x`. macOS Gatekeeper can block unsigned/unnotarized DMGs; these are not
represented as end-user-ready installers.

The workflow pins Rust, Bun, Tauri, SDK selections, and dependency lockfiles.
Runner images, Xcode, and the emulator's system WebView can still change.
Build Tools 37.0.0 is installed for APK verification; Gradle's pinned plugin owns
the build tool selection. Build success does not establish store acceptance or support for every
older WebView. Linux runtime WebKitGTK must support the existing web application.
Unsigned desktop packages may trigger OS security warnings or be blocked.

## Validation

```sh
bun run test
CARGO_BUILD_JOBS=1 bun run --cwd native test:host
bun run --cwd native tauri build --debug --no-bundle -- --locked
cargo install tauri-driver --version 2.1.0 --locked
xvfb-run -a bun native/scripts/smoke-x11.js
```

Build the launcher with `bun run --cwd native build` before running Rust checks
from a clean checkout. Linux smoke tests need `webkit2gtk-driver`, `xvfb`,
`xauth`, `openbox`, `xdotool`, `openssl`, and `curl`. The X11 wrapper starts and
stops its own window manager on the dedicated Xvfb display; bare Xvfb cannot
exercise raising an already-mapped chooser. On an existing desktop, run
`bun run --cwd native test:smoke` directly. Keyboard checks use OS-level input;
WebDriver DOM key events are not proof of native menu activation. Tests use
isolated app data and synthetic servers, never an existing
user server. The real native WebView is tested for launcher rendering, root and
mounted URLs, bearer HTTP and WebSocket transport, remote command denial,
navigation confinement, saved selection, and sibling-mount rejection.
External-link checks register an isolated synthetic HTTP/HTTPS application,
verifying OS dispatch without opening the user's browser or contacting external
sites. The smoke runner honors `CARGO_TARGET_DIR`, `GARCON_NATIVE_SMOKE_TMP`, and
`TMPDIR`. Root/mount fixtures also check trusted pointer/keyboard activation,
file-input assignment, multipart upload bytes, shared clipboard copy/paste, focus,
OS-level Ctrl+C/Ctrl+Z delivery to page key handlers, and unchanged socket count,
both initially and after replacing a remote window.
Set `GARCON_NATIVE_SMOKE_HOST` to an IPv4 address assigned to the test machine or
a hostname resolving to it to exercise HTTP beyond `localhost`;
fixtures still bind `0.0.0.0`.
Set `GARCON_NATIVE_SMOKE_PROFILE=release` to exercise an already-built release
executable instead of the default debug executable.
Open/cancel and same-window page reload are exercised across eight further reloads
for each root/mount fixture, requiring a fresh chooser-open event rather than
accepting stale hidden-page controls. Managed Reload additionally checks source-only
replacement, route/query/fragment retention, titlebar state and saved-name ownership.
Slow and failed loads exercise the trusted loading controls, retry and cancellation.
Linux installs its titlebar recovery button without a menubar. Windows retains
a hidden platform menu, detached before window destruction; no custom recovery
accelerators are registered. macOS retains its app-wide menu. The isolated Linux test environment
shares only system icon and MIME-type resources, not user application associations.
These checks do not qualify the OS file chooser or a real Garcon terminal session.
The Linux WebDriver probe emitted cancellation without presenting an OS dialog;
file assignment is not evidence of native picker selection/cancellation behavior.
The server WebViews disable Tauri's native file-drop handler so the browser's
`File`/`DataTransfer` events can reach the composer. Tauri otherwise replaces
WebView2's HTML5 drop handling on Windows. No native file paths or filesystem
commands are exposed to the page. Actual OS file dragging still needs platform
qualification; file and blob document navigation remain blocked in the smoke.
The smoke test uses WebKit's default renderer: forcing
`WEBKIT_DISABLE_DMABUF_RENDERER=1` stalls screenshot capture on WebKitGTK 2.50.4
under Xvfb.
The synthetic remote page executes test assertions through its own WebSocket
because WebKitGTK automation can hang when evaluating scripts in a second
app-created window. WebDriver script evaluation remains on the host chooser;
remote assertions use the fixture socket, while trusted input uses WebDriver.
This is test-fixture code only, not a production native bridge. The TLS fixture first proves it serves
HTTP using an explicitly insecure test-only curl request, then asserts that the
native client aborts after the self-signed certificate without completing its
handshake. The app never disables certificate verification.

These synthetic transport checks do not replace testing Garcon login and chat
flows on each real platform. See the [platform matrix](PLATFORM_READINESS.md#platform-matrix)
for Android emulator and iOS simulator gates, their coverage limits, and the
remaining desktop/device workflow qualification. Linux results do not establish
Windows, macOS, or mobile interaction correctness.

## Preview Boundaries

- On desktop, only the bundled launcher can invoke the native Tauri commands.
  Remote pages have no Tauri command permissions, filesystem/process access, or
  general network bridge. On iOS remote pages receive only the version 1 bridge,
  not Tauri IPC.
- On desktop/iOS, top-level navigation remains restricted to the selected origin
  and mount. Linux opens validated external links in its OS browser. iOS presents
  a native confirmation alert for validated cross-origin HTTP(S) destinations
  and rejects other schemes, same-origin sibling mounts and authentication URLs. Other platforms and same-window external
  navigation remain blocked. iOS applies the same confirmation policy to
  external links opened with `target="_blank"`.
- On desktop, the sidebar menu's **Reload** action opens the trusted loading screen and prepares
  a replacement of the requesting window, without a confirmation dialog. On iOS it revisits the
  active deployment base URL in the same WebView only when the current URL is
  unavailable or outside the deployment; otherwise it reloads the current URL.
  **Open server** opens the host-owned chooser. Neither action registers a
  hotkey; the host does not intercept Ctrl+R, Ctrl+Shift+S or Ctrl+Q. Conventional
  platform editing/system menu behavior is unchanged. The Linux in-window
  menubar is removed and the Windows menubar stays hidden. macOS retains its
  standard app/edit menu with an unaccelerated **Open server** entry under
  **Garcon**. Ordinary page/engine reloads retain the existing web unload safeguards;
  explicit native replacement can discard unsaved in-memory changes without prompting.
  Cancel preserves all pages and returns focus to the requesting window when it
  is still open, otherwise to another server window.
- Linux uses a compact, theme-aware GTK titlebar with native window controls and
  an **Open server** icon for pointer-accessible recovery. Windows/macOS retain
  their OS titlebars. Titlebar dimensions respect the system theme and scaling.
- On desktop, the sidebar menu separates native actions from **Settings** and
  lists **Open server**, **Close window**, then **Hide titlebar**. It hides the current
  server window's entire titlebar, including the drag area and window controls;
  unchecking restores them. Other windows are unaffected. The setting survives
  page reloads, but new windows and app restarts start with a titlebar.
  The native chooser always keeps its titlebar. If a server page becomes unusable
  after a successful load with its titlebar hidden, recovery may require closing the window through the
  OS and reopening it; there are no custom recovery shortcuts. The capability is absent on
  mobile and in ordinary browsers. Only two fixed, source-window-bound titlebar
  requests are admitted; remote pages gain no general Tauri command permissions.
- After its first authenticated WebSocket connection, a native-capable web page
  briefly shows **Connected to &lt;server&gt;**, including the deployment mount.
  Failed connection attempts do not show success, and routine reconnects do not
  repeat the toast. This uses the existing web notification surface, not another
  privileged window. Ordinary browsers are unchanged.
- Each iOS scene owns a WebView. On iPad, **Open server** opens a new chooser
  and **Cancel** returns to an existing scene. The version 1 bridge exposes
  `closeWindow()` on iPad and desktop. Closing the last iPad server or switching
  on iPhone returns to the chooser in place. Remote pages have no native IPC grants.
  Scene identifiers retain up to 32 server bindings and in-mount routes across
  background disconnects. Explicit close removes the binding and keeps recents.
- On desktop, opening never closes or replaces another server window. Each window has its own
  deployment-bound navigation and external-link checks. Closing one window leaves
  the others running; closing the last server window returns to the chooser.
  Closing a loading chooser cancels its attempt; otherwise closing the chooser
  returns to an existing page or exits when none remain.
  Managed Reload retains the title, deployment boundary, current allowed URL and
  titlebar state, but changes OS window identity. Size, position and maximized state
  are restored where the platform permits. Reload/Retry never update saved names.
  The source remains alive until the replacement is ready; cancellation returns
  to it if it still exists. Failed creation retains the chooser. Opening or
  closing windows does not log out or send Stop. Previously admitted server
  requests may still complete; closing is not rollback or proof of cancellation.
- The host remembers one mount per origin, across selections and restarts, with
  a maximum of 32 origins. A sibling mount is rejected because Garcon's auth,
  drafts, and caches share browser-origin storage. Different origins remain
  independent. On desktop, a process lock prevents concurrent host instances from
  admitting conflicting selections.
- Settings errors leave the launcher visible with connection disabled. On desktop,
  close the other app instance if its settings lock is held. Corrupt settings
  require a full app-data reset, not silently forgetting the saved mount
  restrictions.
- There is deliberately no "clear site data" control: upstream Android clearing
  does not reliably remove all credentials/storage. Resetting requires clearing
  **all** OS-managed app data, including browser data and native settings. Removing
  only `servers.json` is not a safe reset. Garcon's existing logout remains the
  server-session revocation operation.
- Removing a recent entry does not remove its mount reservation, credentials, or
  browser data. The previous last-server settings format is read without losing
  reservations. Removed recents remain removed across restarts.
- Remote service-worker behavior is unchanged. Where supported, cached shells
  can be stale after server upgrades; this preview does not promise offline
  operation or strict revision admission. Native cache/recovery policy must be
  resolved before general distribution.
- Browser notifications are not mobile push. Notifications, blob downloads,
  clipboard access, file pickers, and external authentication need platform
  validation and narrow native adapters where necessary.

## Loading And Recovery

Desktop Open server, managed Reload and Retry share one chooser-owned attempt.
Existing windows remain usable; another request presents the existing attempt
without replacing its target or silently queuing a reload.
If the loading window loses focus, a ready candidate stays hidden until that
window is focused again. This avoids activating a replacement over a sibling
or another application; returning to the loading window resumes presentation.

```mermaid
flowchart LR
    Request[Open / Reload / Retry] --> Loading[Trusted loading screen]
    Loading --> Candidate[Hidden candidate window]
    Candidate --> Ready[Garcon UI mounted and native chrome prepared]
    Ready --> Reveal[Show candidate, retire reload source, hide chooser]
    Loading --> Cancel[Cancel: return to source or server selection]
    Candidate --> Timeout[Not ready after 30 seconds]
    Timeout --> Loading
    Timeout --> Show[Explicit Show page anyway]
```

Readiness is reported after the server-hosted login/setup UI, application shell,
or authentication recovery surface mounts. It does not wait for every background
request or WebSocket connection, and is not proof of server authentication.
Construction success and WebView load-finished events alone never reveal a page.
Retry becomes available once native window preparation finishes; Cancel is
available throughout. A 30-second deadline reports only that Garcon has not
become ready, not an inferred network diagnosis. **Show page anyway** explicitly
reveals an unverified page after that deadline, including older server UI that
does not report readiness. TLS validation remains unchanged.
If an engine error page reports a URL outside the selected deployment, showing
it is rejected and Retry/Cancel remain available.

Ordinary `location.reload()`, engine context-menu reload, other full navigations,
and failures after successful reveal do not use this loading screen. They can
still show an engine loading/error page. No per-window loading overlay, custom
hotkeys, right-click interception or network preflight is installed.

## iOS Loading And Recovery

SwiftUI displays the chooser until an in-mount document commits. HTTP failures
show their status in the server row. A ten-second timeout stops the pending load
and shows **The server did not respond in time.** in that row. Tap the failed row
to start a fresh attempt. Cancel stops an active attempt, or returns to a page
or another scene when one is available.

Process recovery reloads the last committed in-mount route once after a
content-process termination. A failed recovery dispatch, ten seconds without a
commit, or a second termination within 15 seconds returns only that scene to the
native chooser and preserves its saved binding. Exiting and reopening the app
remains the recovery path when the WebView itself is unusable. Physical
failed-load, retry, and background/resume behavior remains unverified.

On iPhone, Open server presents the chooser over the current page. Cancel
resumes that page. On iPad, a new chooser scene can return focus to its
originating scene. Saved scene routes are validated before restoration.
The simulator upgrade job checks these routes and website data across an
in-place install.

## iOS Same-Document Routing

Garcon's `history.pushState` and SvelteKit `goto` change `WKWebView.URL` without a
`didCommitNavigation` event. The last real document commit remains proof of the
active deployment while the live same-document route changes. Native steering
accepts any current URL inside that deployment's origin/mount. Reload targets the
validated live same-document route, falling back to the last validated route or
committed URL when a provisional full navigation is in flight or the live URL is
unavailable. An uncommitted provisional target is never used. Failed provisional
navigations are handled directly by `webView(_:didFailProvisionalNavigation:withError:)`;
a timed-out native Reload calls `stopLoading` while preserving the validated live
route across uncommitted redirects. Out-of-mount or
uncommitted provisional URLs remain rejected for steering. A real document commit
replaces this state and fences older shortcut updates and external alerts.

## Chooser Contract

Remote pages get an optional top-frame-only `window.__GARCON_NATIVE__` bridge
(`version: 1`) via `web/src/lib/native/server-chooser.ts`; ordinary browsers have
none. It offers `requestServerChooser()`, `lifecycle` (`requestReload()`,
`reportReady()`), `titlebar` on desktop only, `closeWindow()` where supported, and
`appearance` and `keyboard` on iOS. It returns no settings and grants no general IPC.

On desktop, the host-injected implementation requests the exact navigation sentinel
`garcon-host://switch-server/`. A Rust `on_navigation` closure captures the
remote window's identity, rejects retired windows, opens the local chooser
idempotently, and returns `false` so the remote document does not navigate.
All other navigations are checked against that window's deployment. The
callback identifies the owning WebView, not an independently authenticated
initiating frame; even a subframe provoking this sentinel can only request the
same non-destructive chooser. The optional `lifecycle` capability exposes only
`requestReload()` and `reportReady()`, using exact `garcon-host://reload-server/`
and `garcon-host://page-ready/` sentinels. Reload captures the owning window's
native URL and checks its original deployment boundary; the page cannot supply
a target URL or another window ID. Readiness can reveal only the current candidate.
These requests share the WebView-level, not frame-authenticated, caller model;
a subframe may request a reload of its own containing window or advisory readiness.
No saved data or navigation authority is returned. Desktop routes `closeWindow()`
through `garcon-host://close-window/`. A desktop subframe can request closure of
its own committed window. Remote pages get no `launcher` Tauri capability grants.

On iOS, only a main frame on a committed in-deployment page can use the bridge.
Subframes cannot, requests are rechecked before running, and none can target
another server or window.

- Chooser: `requestServerChooser()` opens the native chooser. On iPhone Cancel
  resumes that page at its current route (recents and names kept). On iPad it opens
  a separate scene where allowed (else covers the page); Cancel there returns to
  the originating or another live scene and closes the chooser scene.
- Reload: `requestReload()` reloads the current in-mount route, or the last
  committed route when unavailable. `reportReady()` is a no-op.
- Close: `closeWindow()` exists only where multiple scenes are supported (iPad) and
  closes only the caller's scene (dropping its saved route, keeping recents); the
  last server scene returns to the chooser instead of closing.
- Scope: no Tauri IPC and no general native bridge, only these actions plus
  keyboard, pointer-policy, and background-color messages from the main frame.

All remote desktop IPC remains denied by the local-only `main` launcher
capability, avoiding wildcard remote ACLs.

The desktop caller model was checked against the pinned Tauri 2.12.5 source:
[navigation callbacks are attached to the WebView](https://github.com/tauri-apps/tauri/blob/993038c49185307dfc895ab7657d77ca0d5ed7c7/crates/tauri/src/webview/webview_window.rs#L266),
while [IPC independently checks the native-delivered request URL and window/WebView labels](https://github.com/tauri-apps/tauri/blob/993038c49185307dfc895ab7657d77ca0d5ed7c7/crates/tauri/src/webview/mod.rs#L2010).
Desktop WebView smoke coverage verifies command denial and sentinel interception;
source inspection alone does not establish cross-platform interaction support.

Local-only desktop host commands:

- `server_choices()` returns `{ generation, recents, lastUrl, currentUrl,
  canCancel, connection }`. `connection` is null or
  `{ id, server, url, message, ready, canRetry, canShow }`; it never exposes the current
  route's query or fragment. Each recent is
  `{ url, name }`; `currentUrl` identifies the chooser's requesting window, not a
  global active server. The generation fences chooser snapshots independently of
  each server window's lifetime.
- `connect_server({ url, name, generation })` validates URL/mount and
  the optional name, durably reserves the mount and saves the name, then creates a
  new window. Names are trimmed, limited to 120 characters and reject controls.
  A stale generation is rejected. Closing the chooser's source invalidates its
  snapshot without changing any surviving window's identity.
- `cancel_chooser({ generation })` hides only the chooser and focuses the existing
  page. It invalidates the snapshot so queued submissions cannot open a server
  after cancellation. It never reloads, logs out, clears storage, or sends Stop.
- `remove_recent({ url, generation })` removes only the recent-list entry.
- `retry_connection({ id })`, `cancel_connection({ id })` and
  `show_connection({ id })` act only on the current attempt. Retry allocates a
  fresh candidate identity and retains the native-captured target; late callbacks
  from retired candidates cannot complete another attempt.

Draft audit: chat text is debounced to origin-local storage (250 ms); attachments
are memory-only. File recovery checkpoints use asynchronous IndexedDB writes
(750 ms idle, 5 s maximum interval), may fail, and do not cover every pending edit.
Reload may discard recent in-memory changes. Explicit native Reload replaces its
source after readiness without a confirmation or unload flush. Existing browser
unload guards remain unchanged for ordinary reload/navigation. Opening
a server does not destroy any existing document. No async
unload flush is treated as a durability guarantee. The existing storage scopes
and executor-qualified recovery identities are unchanged.

The bundled-UI workstream must preserve this optional adapter contract, replace
the remote-navigation sentinel with an equally narrow host request if its local
origin model requires it, and independently partition credentials/drafts by
deployment. Do not grant its UI the launcher's `connect_server` permission.
The chooser, lifecycle and titlebar adapters expose only their fixed host requests
and the read-only titlebar state subscription.
Linux external-link handling is installed independently on each remote WebView
and does not extend the injected capability.

## Linux External Links

The host handles WebKitGTK new-window link activations, including keyboard Enter,
and opens validated cross-origin HTTP(S) URLs in the OS default browser. Garcon's
Markdown, pull-request, and settings documentation links already use this path.
The current WebView stays on its selected deployment; no native popup is created.
No JavaScript bridge, remote capability, plugin permission, or executor operation
is added. Browser clients are unchanged. The OS browser resolves URLs on the client;
this does not tunnel an executor's `localhost` or reinterpret executor file paths.

Admission requires a native user gesture, a link navigation, GET, no redirect,
and a current page inside the active deployment. Scripted `window.open`, synthetic
clicks without a user gesture, same-origin destinations (including sibling mounts),
credentials, non-HTTP(S) schemes, noncanonical URLs, escaped/repeated-slash paths,
and URLs over 8 KiB are rejected. Launches are capped at one per second without
queuing or retries. The URL is passed to GTK's URI launcher, never to a shell.
An OS dispatch failure shows a host-owned error dialog; successful dispatch does
not promise the browser completed loading.

Authentication paths/hosts, OAuth/device-code query fields, and token-like fragments
are conservatively excluded. These exclusions are not a general authentication URL
classifier: arbitrary websites can redirect to login. They do not implement provider
authentication, return callbacks, or credential transfer. Those workflows remain a
separate design and must not be routed through this feature.

Tauri 2.12.5's portable navigation and new-window callbacks do not expose a trusted
user-gesture flag. Other OS adapters and same-window links remain fail-closed rather
than infer user intent from remote JavaScript. The Linux hook observes only
`NewWindowAction`; the existing document-navigation guard and popup denial remain
installed. Every replacement remote WebView receives the hook. Its captured
window identity and its deployment are checked before dispatch; requests from a
retired page are rejected. Opening another window does not revoke a live page.

## iOS External Links

An external candidate must come from a currently committed page inside the
active deployment and pass the same canonical destination validator used by the
Linux host. Same-origin sibling mounts, authentication/OAuth URLs, credentials,
encoded or repeated-slash paths, oversized or ambiguous URLs, and non-HTTP(S)
schemes are denied. Navigation-triggered work is deferred to a later
main-loop turn rather than run re-entrantly from WebKit's policy callback.

A valid cross-origin destination presents a public `UIAlertController` titled
**Open external link?**, showing the target URL with **Cancel** and **Open**
actions. An already-presented view controller suppresses duplicate alerts.
**Open** rechecks the active deployment identity, generation, document revision,
committed source URL, destination, and one-second launch gate before calling
public `UIApplication.shared.open`.
That API may open an associated app or the default browser, not necessarily
Safari. No navigation callback opens another application silently.

WKUIDelegate routes eligible popup links through the confirmation prompt.
Provider authentication callbacks still need device verification.

## iPadOS Keyboard And Multitasking

The bridge exposes `keyboard.environment()` and `keyboard.subscribeEnvironment()`
reporting hardware keyboard presence and software keyboard height. Values are
seeded at document start and refreshed on hardware keyboard changes, app
activation, and software keyboard changes, so later loads start from current state.

On iPad, the host suppresses the input accessory and shortcut bars; iPhone keeps
its default accessory view and keyboard **Done** button.

Pages opt into Control+Enter steering through `keyboard.setSteerShortcutActive`.
While enabled and eligible, pure Control+Return and Control+keypad-Enter are handled
by the host as steer-or-submit instead of a newline. Only a main frame on a
committed page in the deployment can toggle it, and desired state resets on each
commit and content-process termination. Steering runs only when the session is
live and idle (no load in flight, no chooser or modal covering it) with no active
text composition, and the page applies its own gate: presented, focused composer
(plain input or rich editor), not read-only, no open completion menu, and steering
preference enabled. Ordinary browsers neither receive nor emit these events.

A page requests a paste with `keyboard.paste()`. It posts one message and the
bridge never returns clipboard text: the app answers by calling `paste(nil)` on
the web view, so the text arrives as an ordinary paste event, also over HTTP. A
hardware key press with Control, Command or Option, or a function key, arms one
paste, but only while it reaches the live, interactive page and is not swallowed
for steering; a modifier key alone does not count. The request is honored at
most once per key press and only within one second of that press. The grant
clears whenever page input resets, on navigation, on losing liveness, before
the external link prompt is shown, and on content-process termination. iPadOS
may still ask **Allow Paste** for text copied in another app; the host does not
work around that prompt.

Context-menu suppression applies to at most the next menu within one second of
the request, and secondary-click routing outside page-registered regions applies
only at minimum zoom. Unconfigured and zoomed pages keep native pointer and menu
behavior. Pointer and keyboard messages are accepted only from the main frame of
a committed in-deployment page.

`UIRequiresFullScreen` is false and all four iPad orientations are declared for
Split View and Stage Manager. These are source-level guarantees only: persistent
bar suppression, shortcut delivery, context menus, multitasking, and App Store
acceptance still require physical-device checks (see
[platform readiness](PLATFORM_READINESS.md#ipados-public-api-qualification)).

## Later Work

Full web UI bundling is deferred. The selected server continues to supply its
matching UI; only the launcher/recovery shell ships with the native app. A future,
separately approved bundled mode would need to materialize the runtime shell,
separate local routes from server endpoints, partition credentials/drafts/caches
by deployment, configure cross-origin transport, and admit only compatible
controller/client revisions. Loading the current `web/build` directly is not a
working substitute because its HTML contains controller-rendered placeholders.

Port CPU-heavy work to Rust only after profiling demonstrates a benefit and the
data ownership/IPC boundary is clear. This scaffold does not add a speculative
Rust service layer or move existing controller/provider responsibilities.

Desktop local-server bundling, native UX parity, signing/notarization, and store
submission are separate milestones. A website wrapper can face App Store
minimum-functionality review even after it is signed or its assets are bundled.

## References

- [Remote-origin capability enforcement](https://github.com/tauri-apps/tauri/blob/993038c49185307dfc895ab7657d77ca0d5ed7c7/crates/tauri/src/webview/mod.rs#L2044)
- [Android navigation callback excludes POST](https://github.com/aosp-mirror/platform_frameworks_base/blob/1cdfff555f4a21f71ccc978290e2e212e2f8b168/core/java/android/webkit/WebViewClient.java#L61)
- [Android request interception excludes redirect destinations](https://github.com/aosp-mirror/platform_frameworks_base/blob/1cdfff555f4a21f71ccc978290e2e212e2f8b168/core/java/android/webkit/WebViewClient.java#L204)
- [Apple minimum-functionality guideline](https://developer.apple.com/app-store/review/guidelines/#minimum-functionality)
