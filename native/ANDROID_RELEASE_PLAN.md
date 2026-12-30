# Garcon Android native architecture and release plan

## Scope and release boundary

This document specifies the architecture, pre-network security boundary, shared single-WebView Rust host, Android UI/lifecycle contract, CI verification, and signed operator release pipeline required to move Garcon's Android client (`com.garconcode.garcon`) from its disabled build-only preview (`ConnectionMode::Disabled`) to a functional, guarded Android app with signed APK and Google Play AAB release outputs.

- Application identifier: `com.garconcode.garcon`, shared across desktop, iOS, instrumentation, and release tooling.
- Platform targets: `minSdk = 24` (matching pinned Tauri `2.12.5`), `compileSdk = 37`, `targetSdk = 37`, Build Tools `37.0.0`, NDK `29.0.13846066`, JDK `25`. Runtime WebView feature checks (`GET_WEB_VIEW_CLIENT`, `WEB_MESSAGE_LISTENER`, `DOCUMENT_START_SCRIPT`, `SERVICE_WORKER_BASIC_USAGE`) gate remote connections on un-updated API 24–25 WebViews.
- Public GitHub Releases policy: GitHub Actions remains free of release signing secrets and **stops publishing the debuggable Android APK into public GitHub Releases**. A functional debug APK has `android:debuggable="true"`, WebView remote debugging enabled, and an ephemeral CI signing key; shipping it publicly would expose a debuggable build whose next upgrade wipes app data. Android debug and unsigned-release artifacts stay CI verification artifacts only (`native-android-debug`, `native-android-safety`), and `scripts/release-assets.js` removes `android` from `nativePlatforms`. Installable release APKs and Play AABs are built and signed by a trusted operator with a persistent private keystore verified against a pinned public certificate SHA-256.
- Explicitly documented boundaries and deferred milestones:
  - Android `WebViewClient` callbacks govern top-level document navigations and subresource/reserved-origin boundaries; explicit `<a download>` triggers (not flagged `kDocument` in Chromium `download_utils.cc:539-579`) and HTTP subframe redirect destinations sit outside `WebViewClient` pre-network callbacks, while launcher IPC (`window.ipc`) and all host commands remain strictly isolated to the local launcher origin regardless of network callbacks.
  - Android push notifications (FCM) live in the separate native-notifications plan and layer cleanly onto the tracked `native/android/` overlay established here.
  - Automated Google Play Console upload and Android blob/file download manager integration (`DownloadListener`) remain separate follow-ups.

## Canonical launcher origin, reserved hosts, and IPC isolation

### Verified pinned runtime behavior

Pinned inputs from `native/src-tauri/Cargo.lock` and `native/package.json`: Tauri `2.12.5` (`993038c49185307dfc895ab7657d77ca0d5ed7c7`), Tauri CLI `2.12.4`, `tauri-runtime` `2.12.2`, `tauri-runtime-wry` `2.12.3`, Wry `0.57.1` (`2446feadae623d6f2ac8d2136e3ccef3d7197e0e`), `tao` `0.37.2`, `androidx.webkit:webkit:1.14.0`, and `jni` `0.21.1`.

1. **Canonical Android launcher URL is `http://tauri.localhost/`:** `tauri-runtime` `2.12.2` defaults `use_https_scheme` to `false`, `native/src-tauri/src/lib.rs` uses the programmatic builder without `.use_https_scheme(true)`, `tauri.conf.json` sets `connect-src ipc: http://ipc.localhost`, and Wry intercepts only the configured scheme. Every Android return-to-launcher, recreation, IPC origin allowlist, and test uses `http://tauri.localhost/` in production (and exact `dev_url` in dev mode, while retaining `http://tauri.localhost` for `PROXY_DEV_SERVER`).
2. **Exact reserved-host hardening (`platform.rs`):** Tauri (`webview/mod.rs:1961-1969`) classifies launcher URLs by scheme/domain without checking port. `is_reserved_launcher_origin` and deployment admission must reject:
   - `tauri://` and `ipc://` schemes on any host/port.
   - `http://` and `https://` for exact host `tauri.localhost` or `ipc.localhost` on **any port** (preventing a user from persisting `http://ipc.localhost/` or `http://tauri.localhost:8080/` as a server).
   - Exact `dev_url` origin in dev mode.
   - Do **not** reserve wildcard `tauri.*` or `ipc.*` domains globally (which would break `https://tauri.app` links and unrelated servers); because remote requests never delegate to Wry's `RustWebViewClient`, Wry's `custom_protocol_workaround.rs` prefix matcher is unreachable from remote pages.
3. **Origin-bound Android IPC (`removeJavascriptInterface("ipc")` + `WebViewCompat.addWebMessageListener` + background executor):**
   - Pinned Tauri (`scripts/ipc-protocol.js:20,71-84`) invokes `window.ipc.postMessage(data)` on Android (with a `fetch` fallback to `http://ipc.localhost/...` only for channel data).
   - Wry's default `Ipc.kt:11-18` injects `@JavascriptInterface` `"ipc"` into every frame and origin and authenticates callers via a non-`@Volatile` `RustWebViewClient.currentUrl` updated asynchronously on the UI thread.
   - **Fix:** In `MainActivity.setContentView(view)` (strictly before the posted `loadUrlMainThread` runs), call `view.removeJavascriptInterface("ipc")` and install `WebViewCompat.addWebMessageListener(view, "ipc", allowedLauncherOrigins, listener)` where `allowedLauncherOrigins` is strictly `setOf("http://tauri.localhost")` (plus `devOrigin` in dev).
   - In `onPostMessage(view, message, sourceOrigin, isMainFrame, replyProxy)` (which runs on the Android UI thread): validate `isMainFrame == true`, `sourceOrigin.toString() in allowedLauncherOrigins`, `epoch == activeEpoch`, and non-null `message.data`, then dispatch `Rust.ipc(rustWebView.id, "${sourceOrigin}/", payload)` onto a dedicated single-thread background executor (`Executors.newSingleThreadExecutor()`, fenced by `epoch`) so synchronous Tauri commands (`remove_recent` fsyncing `servers.json`, `server_choices`, `retry_connection`) never block the UI thread or deadlock `MainPipe`.
   - Do **not** drop launcher IPC merely because `onPageCommitVisible` has not yet fired: `launcher.js` invokes `server_choices` on mount, and `sourceOrigin` + `isMainFrame` + `epoch` already uniquely authenticate the local launcher document (remote pages never receive `window.ipc` at all). Finalize `chooser_return_pending` on `onPageStarted("http://tauri.localhost/")` before `launcher.js` mounts. The initial query then sees the final state without a redundant `onPageFinished` refresh. If a blocked redirect or synthetic 204 fails an attempt while the launcher remains mounted, send `garcon-chooser-update` in place.

## Closing the Android loading blocker

### Verified Chromium and Wry lifecycle rules

1. Chromium's [`AwContentBrowserClient::ShouldOverrideUrlLoading`](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/android_webview/browser/aw_content_browser_client.cc) skips `shouldOverrideUrlLoading` when `request_method != "GET"`, skips `application_initiated` (`loadUrl` and `PAGE_TRANSITION_FORWARD_BACK`) unless `is_redirect == true`, and skips HTTP(S)/about subframes. Every main-frame `GET` redirect (`301`/`302`/`303`/`307`/`308`), including redirects from initial `loadUrl`, satisfies `request_method == "GET" && is_redirect` and invokes `shouldOverrideUrlLoading` pre-network.
2. Android's [`WebViewClient.shouldInterceptRequest`](https://github.com/aosp-mirror/platform_frameworks_base/blob/1cdfff555f4a21f71ccc978290e2e212e2f8b168/core/java/android/webkit/WebViewClient.java#L215) fires pre-network on Chromium's IO thread for initial main-frame requests (including `POST`) and subresources, but not for HTTP redirect destinations. Service Workers bypass `WebViewClient.shouldInterceptRequest` and lose `isForMainFrame` when forwarding `fetch(event.request)` (Blink `fetch_manager.cc:1830-1841`, `aw_web_resource_request.cc:21-27`).
3. Chromium's [`AwContentsClientBridge.java`](https://raw.githubusercontent.com/chromium/chromium/main/android_webview/java/src/org/chromium/android_webview/AwContentsClientBridge.java) (lines 393–404) posts **`onPageStarted(failingUrl)` BEFORE `onReceivedError(request, error)`**, followed by `onPageFinished(failingUrl)` on main-frame network failures. Empty-body HTTP `>= 400` responses trigger `onReceivedHttpError` and post `onPageStarted` + `onPageFinished` with the server URL (never `chrome-error://`).
4. Pinned Wry [`src/android/main_pipe.rs`](https://github.com/tauri-apps/wry/blob/2446feadae623d6f2ac8d2136e3ccef3d7197e0e/src/android/main_pipe.rs#L235-L342) executes `CreateWebView` synchronously in one UI-thread `ThreadLooper` dispatch:
   1. `activity.setWebView(webview)` (before `RustWebViewClient` exists).
   2. `load_url(..., main_thread = true)` -> `webview.post { loadUrl(url) }` (enqueued after `MainPipe::recv` finishes).
   3. `webview.setWebViewClient(RustWebViewClient(webview, activity))`.
   4. `webview.setWebChromeClient(RustWebChromeClient(activity, id))`.
   5. `webview.addJavascriptInterface(Ipc(webview, webview_client), "ipc")`.
   6. `activity.setContentView(webview)`.
   7. `on_webview_created` -> `PluginManager.onWebViewCreated` (which skips `plugin.load` when `plugin.loaded == true` on recreation).
5. On activity recreation (`ActivityScenario.recreate()` or runtime config change), Wry [`src/android/mod.rs`](https://github.com/tauri-apps/wry/blob/2446feadae623d6f2ac8d2136e3ccef3d7197e0e/src/android/mod.rs#L139-L147) re-sends `CreateWebView` without re-running Rust `setup()` and does not destroy the previous `WebView` in `WryActivity.onDestroy`.

### Pre-network guard and installation

Garcon's web client is a SvelteKit SPA; every `<form>` in `web/src/` uses `onsubmit` + `fetch()` (`isForMainFrame == false`). Garcon performs zero top-level document (`isForMainFrame == true`) `POST` navigations.

Inside `MainActivity.setContentView(view: View?)`:
1. If `view is WebView`:
   - Assign a fresh monotonic `epoch = GarconAndroidBridge.nextEpoch()`.
   - Check required AndroidX WebView features (`GET_WEB_VIEW_CLIENT`, `WEB_MESSAGE_LISTENER`, `DOCUMENT_START_SCRIPT`, `SERVICE_WORKER_BASIC_USAGE`). If any required feature is unsupported on an un-updated API 24–25 WebView, fail closed: notify Rust to keep Android connections disabled, stop/discard the WebView, and display a native "Update Android System WebView" screen instead of throwing or loading remote pages.
   - Retrieve Wry's client via `WebViewCompat.getWebViewClient(view)`.
   - Harden `WebSettings`: `javaScriptCanOpenWindowsAutomatically = false`, **`setSupportMultipleWindows(false)`** (so `<a target="_blank">` Markdown, PR, Settings, and workflow links funnel through `shouldOverrideUrlLoading`), `allowFileAccess = false`, `allowContentAccess = false`.
   - Replace `"ipc"` with the origin-restricted, background-executor-backed `WebViewCompat.addWebMessageListener("ipc", allowedLauncherOrigins, ...)`.
   - Install `WebViewCompat.addWebMessageListener(view, "garconAppearance", setOf("*"), ...)` validating `isMainFrame == true`, `epoch == activeEpoch`, and Rust `isTrustedAppearanceSource(epoch, sourceOrigin, view.url)` (matching origin + full validated active mount path).
   - Install `GarconWebViewClient(this, view, wryDelegate, epoch)` as `view.webViewClient`.
   - Configure `ServiceWorkerControllerCompat.getInstance()`: disable `allowFileAccess = false`, `allowContentAccess = false`, set `blockNetworkLoads = true`, and install a `ServiceWorkerClientCompat` whose `shouldInterceptRequest` unconditionally returns synthetic `403 Forbidden`. Garcon's live SPA inside the native client relies on normal Chromium HTTP caching rather than a service worker, so disabling worker network loads closes worker-mediated fetch/navigation bypasses cleanly without relying on `isForMainFrame`.
   - Notify Rust synchronously via `GarconAndroidBridge.onWebViewAttached(epoch)` **before** any posted `loadUrl` runs: Rust snapshots any committed `(deployment, last_in_mount_url)` into a `pending_restore` slot and resets `Switcher` to launcher state so Wry's initial `http://tauri.localhost/` load is always admitted.
   - Wrap `view` inside a parent `FrameLayout` that owns edge-to-edge `WindowInsets` padding and theme background color, pass that container to `super.setContentView(container)`, and register our lifecycle-owned Back callback via `view.post { installBackCallback(view, epoch) }` (strictly after Step 7's `PluginManager` / `AppPlugin`).
2. In `MainActivity.onDestroy()`: call `super.onDestroy()` **first** (so `WryActivity.onPause()` / `onDestroy()` finish touching `mWebView`), then perform single-owner idempotent teardown (`webView.stopLoading()`, detach if still attached, `webView.destroy()`, `GarconAndroidBridge.onWebViewDestroyed(epoch)`).

#### Request, navigation, error, and lifecycle matrix

| Path | Hook | Policy |
| --- | --- | --- |
| Main-frame non-`GET` (`POST`, `PUT`, `DELETE`, `HEAD`, etc.), including `<form method="POST">` to `/allowed/redirect` (307/308), `/sibling/`, or external origin | `shouldInterceptRequest` (`isForMainFrame == true`) | Return synthetic **`204 No Content`** (`statusCode = 204`, empty stream) pre-network. Initial `POST` never leaves the device, so 307/308 `POST` redirects never occur, and Chromium aborts without replacing the live DOM or firing `onPageStarted(blockedUrl)`. Fail any pending initial `attempt` explicitly in Rust. |
| Main-frame `GET` | `shouldInterceptRequest` (`isForMainFrame == true`) | The IO-thread `main` decision sets `local_document` on launcher admission before launcher assets can race the UI callback. `ALLOW_LOCAL` (exact canonical local launcher URL while launcher is allowed) delegates to `wryDelegate.shouldInterceptRequest`; `ALLOW_REMOTE` (inside active deployment or pending attempt target) returns **`null` directly** (never touching `RustWebViewClient` or its non-thread-safe `interceptedState` map); `DENY` returns **`204 No Content`** (and fails any pending attempt so it does not wait 10s). |
| Subresource / `fetch()` / `XHR` / `<iframe>` | `shouldInterceptRequest` (`isForMainFrame == false`) | Query Rust `decideSubresourceRequest(epoch, url)`: reserved launcher/IPC origins (`tauri://`, `ipc://`, `http(s)://tauri.localhost` any port, `http(s)://ipc.localhost` any port, exact dev origin) require `local_document` and exact launcher asset or IPC admission before delegation to Wry. Deny the launcher root document as a subresource, including iframe requests, with **`403 Forbidden`**. All non-reserved subresources return **`null` directly** (native Chromium cookies, TLS, POST bodies, streaming untouched). |
| Main-frame `GET` navigation and all `GET` redirects (`301`/`302`/`303`/`307`/`308`), including redirects from initial `loadUrl` | `shouldOverrideUrlLoading` (`isForMainFrame == true`) | Never forward to `wryDelegate.shouldOverrideUrlLoading`. Query Rust `handleNavigation(epoch, url, currentUrl, isMainFrame, isRedirect, hasGesture)`. When `isRedirect == true`, never allow redirecting back to the local launcher via `attempt_pending` and never trigger `PromptExternal`. Allow in-mount, dispatch `garcon-host://switch-server/` and `garcon-host://reload-server/`, prompt for external HTTP(S) only when `!isRedirect && hasGesture`, deny all else (return `true`). |
| Subframe `shouldOverrideUrlLoading` (`isForMainFrame == false`) | `shouldOverrideUrlLoading` | Deny any `garcon-host://` sentinel, any reserved launcher/IPC origin, and any non-`http`/`https` scheme (`intent:`, `file:`, `tel:`, `javascript:`, `content:`, `blob:`, `data:`). |
| Host-initiated `RustWebView.loadUrl(url)` | Tauri `.on_navigation` | Pure allow/deny predicate (never firing side effects). Because `tauri-runtime-wry` `2.12.3` unwraps unparseable URLs to `true`, every programmatic navigation constructs a validated Rust `Url` before posting to Kotlin, and Kotlin rejects unparseable strings before calling `loadUrl`. |
| Provisional start vs verified commit | `onPageStarted`, `onReceivedError`, `onReceivedHttpError`, `onPageCommitVisible`, `onPageFinished`, `doUpdateVisitedHistory` | Android does **not** wire Wry's `.on_page_load` and `GarconWebViewClient` does **not** delegate `onPageStarted`/`onPageFinished` to `wryDelegate`. `onPageStarted(view, url, favicon)` increments `loadSeq`, stores `expectedUrl = stripFragment(url)`, and clears `loadFailed`/`loadCommitted` (provisional only; does not complete `ConnectionAttempt`). `onReceivedError` (main frame) sets `loadFailed = true`, never delegates to `wryDelegate.onReceivedError`, calls Rust `onMainFrameError(epoch, url)` (which fails a pending attempt/reload and resets/stages launcher admission **before** navigating), stops loading, and posts `loadUrl("http://tauri.localhost/")`. `onReceivedHttpError` (main frame, `statusCode >= 400`) calls Rust `onMainFrameHttpError(epoch, url, statusCode)`: while an initial attempt or reload is pending, sets `loadFailed = true`, fails the attempt with `"The server returned HTTP <code>."`, resets/stages launcher admission, stops loading, and returns to `http://tauri.localhost/` (preventing empty-body 502 error pages from committing as success). A launcher start finalizes `chooser_return_pending` before mount. A blocked redirect or 204 that leaves the launcher visible triggers an in-place `garcon-chooser-update`. Normal page finish needs no chooser refresh. The visible commit callback checks the live epoch, failure flags, provisional URL and error-page exclusions. Rust validates the pending sequence and provisional URL before committing. If SPA `replaceState` has already changed `view.url`, Rust retains that live route only if it passes the remote mount check. Otherwise it uses the verified commit URL. `onPageFinished` can retry the same commit checks or reconcile idle history before clearing transition history and synchronizing Back. `doUpdateVisitedHistory` updates the live same-document URL and re-syncs Back state. |
| TLS certificate errors | `GarconWebViewClient.onReceivedSslError` | Always call `handler.cancel()` (never `handler.proceed()`). Only fail a pending connection attempt and return to launcher (resetting/staging launcher admission first) if `attempt.is_some()` and `error.url` matches the pending attempt's main-frame target (never eject an active session over a subresource SSL error). |
| Renderer crash / OOM kill | `GarconWebViewClient.onRenderProcessGone` (API 26+) | Immediately invalidate `activeEpoch`, clear `pending_restore` and reset Rust state to launcher (with a bounded crash-loop guard), detach `view` from its parent `FrameLayout`, return `true`, and call `activity.recreate()` (deferring `view.destroy()` to `MainActivity.onDestroy()` after `super.onDestroy()` so `WryActivity.onPause()` never touches a destroyed `WebView`). |
| Activity recreation (`ActivityScenario.recreate()`, font/density change) | `MainActivity.setContentView` -> `onWebViewAttached(epoch)` | Old `WebView` is destroyed after `super.onDestroy()`. New `WebView` gets a new `epoch`, snapshots any committed `(deployment, last_in_mount_url)` into `pending_restore`, and resets `Switcher` to launcher state before `http://tauri.localhost/` loads. Once `http://tauri.localhost/` commits, Rust calls `consume_restore` to begin a pending restore and emits `garcon-chooser-update` so the mounted launcher reflects the attempt. Restore respects Android 17 `ACCESS_LOCAL_NETWORK`. Without a saved deployment or after renderer failure, the launcher keeps `servers.json` intact. |
| History & Back confinement | `onPageFinished` + `doUpdateVisitedHistory` + `copyBackForwardList` | Set `clearHistoryOnFinish` on every launcher <-> remote transition and prune inside `onPageFinished` (verifying `copyBackForwardList().currentIndex == 0` afterward). Keep Back disabled across transitions; allow `webView.goBack()` only when `currentIndex > 0` and **every** backward entry `0 until currentIndex` is inside the active deployment and not a reserved launcher origin (immune to Chromium's `GetIndexForGoBackWithSkipping`). |

### Threading and JNI safety invariants

On Android, `tao`'s event loop (`app.run_on_main_thread`) runs on a **background thread**, Wry's `MainPipe::recv` runs on the **Android UI thread** over a `bounded(8)` channel, `WebMessageListener.onPostMessage` runs on the **Android UI thread**, and `shouldInterceptRequest` / `ServiceWorkerClient.shouldInterceptRequest` run on **Chromium IO threads**.

1. **All Android View/WebView/Dialog mutations** (`loadUrl`, `stopLoading`, `clearHistory`, `showExternalLinkDialog`, `applyBackgroundColor`, `evaluateJavascript`, `requestLocalNetworkPermission`) dispatch via Android's `Handler(Looper.getMainLooper()).post` on the live `MainActivity` (fenced by `epoch`), never directly from `app.run_on_main_thread`.
2. **All `window.ipc` deliveries** execute `Rust.ipc(...)` on a dedicated single-thread background executor (`Executors.newSingleThreadExecutor()`, fenced by `epoch`), never synchronously on the Android UI thread.
3. **Zero blocking `MainPipe` calls from UI-thread JNI callbacks:** Never call `window.url()`, `window.eval()`, or synchronous `MainPipe` getters inside `shouldOverrideUrlLoading`, `onPageStarted`, `onPageCommitVisible`, `onPageFinished`, `onReceivedError`, or `onPostMessage`. Always pass `view.url` directly from Kotlin.
4. **Strict lock discipline:** Copy policy/target data under a short `Mutex<Switcher>` lock and drop the guard **before** calling into Kotlin/JNI, `window.navigate`, `window.eval`, or UI `Handler.post`.
5. **Epoch fencing & panic safety:** Every JNI entry point validates `epoch == active_epoch` (returning fail-closed on mismatch), handles null `JString`s safely, and wraps its body in `std::panic::catch_unwind` returning fail-closed values. Add `jni = "=0.21.1"` under `[target.'cfg(target_os = "android")'.dependencies]` in `native/src-tauri/Cargo.toml` (already pinned in `Cargo.lock`).

## Shared single-WebView Rust host, bridge, and Android UX

### Rust host generalization (`native/src-tauri/src/`)

- `platform.rs`: map `"ios" | "android" => ConnectionMode::SingleWebview`. Keep `CLOSE_WINDOW_REQUEST`, `CHOOSER_REQUEST`, `RELOAD_REQUEST`, `READY_REQUEST` available on **`#[cfg(any(desktop, target_os = "ios", target_os = "android", test))]`** (preserving desktop imports in `host.rs`). Widen `SingleWebviewNavigation`, `single_webview_navigation`, and `is_local_launcher_url` to `#[cfg(any(target_os = "ios", target_os = "android", test))]`. Add an `is_redirect: bool` parameter (or redirect guard) so redirects never re-enter the local launcher via `attempt_pending` and never trigger `PromptExternal`. Add unit-tested `should_prompt_local_network_permission(url: &Url) -> bool` for proactive Android 17 LAN prompting (RFC1918, CGNAT `100.64.0.0/10`, IPv4/IPv6 link-local, IPv6 ULA `fc00::/7`, `.local`, single-label hostnames; excluding loopback). Update `platform::tests` and both workflow test-name lists (`.github/workflows/native-app.yml:110,118` and `scripts/__tests__/named-test-workflows.test.ts:605`).
- `connection.rs` & `external_links.rs`: widen `#[cfg(any(target_os = "ios", ...))]` to include `target_os = "android"`.
- `switcher.rs`: keep `begin_for`, `start_named_attempt`, and shared `ConnectionAttempt` helpers enabled on **`#[cfg(any(desktop, target_os = "ios", target_os = "android", test))]`** (so desktop `Switcher::begin` keeps compiling in non-test builds!). Extract a mobile `begin_single_webview` wrapper alongside `begin_ios`, widen single-webview fields and methods on `WindowState` to `#[cfg(any(target_os = "ios", target_os = "android", test))]`, and keep iOS-only scene/keyboard state (`ios_windows`, `scene_id`, `desired_steer_shortcut`, `steer_shortcut_generation`, `forget_scene_on_local_commit`) gated under `#[cfg(any(target_os = "ios", test))]`.
- `android_webview.rs`: new `#[cfg(target_os = "android")]` module holding `JavaVM`, live `(epoch, GlobalRef<MainActivity>)`, `AppHandle`, `pending_restore`, JNI callbacks, 10s connection timeout (armed only after any Android 17 permission prompt finishes), 5s chooser-return timeout, 10s reload timeout, and UI-thread helper calls into `MainActivity`.
- `host.rs` & `lib.rs`: enable `ServerSelection::load`, widen `emit_chooser_update` to Android, inject Android `bridge.js`, wire `connect_server`, `retry_connection`, and `cancel_connection` for Android, keep `show_connection` desktop-only, and omit `.on_page_load` on Android (committing solely through `GarconAndroidBridge.onPageCommitted`).

### Bridge and web compatibility (`bridge.js`, `web/src/app.html`)

- Add a 6th parameter `nativeKeyboard = singleWebview` to `native/src-tauri/bridge.js`:
  - iOS passes `(false, true, devOrigin, canCloseWindow, hardwareKeyboard)` — unchanged script text (`nativeKeyboard` defaults to `true`).
  - Android passes `(false, true, devOrigin, false, false, false)` — exposes `version: 1`, `requestServerChooser()`, `lifecycle.{requestReload,reportReady}`, and `appearance.setBackgroundColor(hex)`, omitting `titlebar`, `closeWindow`, and iOS-only `keyboard` (so `root.dataset.nativeIos` and `hasNativeKeyboardHost()` remain `false` on Android).
  - Capture `const androidAppearance = window.garconAppearance` at document start before page scripts run; `appearance.setBackgroundColor(hex)` posts normalized `#rrggbb` to `window.webkit?.messageHandlers?.garconAppearance` if present, else `androidAppearance`. In Kotlin, queue any bootstrap appearance color arriving before `onPageCommitVisible` and replay/apply it on commit (since `bridge.js` deduplicates repeated identical hex values).
- In `web/src/app.html`: call `host.appearance?.setBackgroundColor?.(profile.themeColor)` whenever `host?.version === 1`, while keeping `root.dataset.nativeIos = 'true'` and `viewport-fit=cover` gated on `host.keyboard`. Update `web/src/lib/theme/__tests__/theme-bootstrap.logic.test.ts` to cover Android hosts without `keyboard`.

### Android platform UX (`MainActivity.kt`)

- **Local network permission (Android 17 / `targetSdk = 37`):** Declare `<uses-permission android:name="android.permission.ACCESS_LOCAL_NETWORK" />` in `AndroidManifest.xml`. Register `ActivityResultContracts.RequestPermission()` in `MainActivity.onCreate`.
  - Use `should_prompt_local_network_permission(url)` only to prompt proactively on `Build.VERSION.SDK_INT >= 37` when the grant is missing.
  - Start the 10-second connection timer **after** the permission prompt closes.
  - If the user **denies** the prompt, still attempt the connection (so VPN routes like Tailscale `100.64/10` or single-label VPN hosts connect without requiring LAN permission).
  - If **any** connection fails on API 37+ (including dotted DNS hostnames that resolve to a LAN IP) while `ACCESS_LOCAL_NETWORK` is not granted, surface an actionable message ("Allow local network access in Android settings or tap Retry to request permission.") and let **Retry** trigger the permission request before retrying.
- **Back navigation:** Register Garcon's `OnBackPressedCallback` via `view.post { onBackPressedDispatcher.addCallback(this, backCallback) }` (lifecycle-owner form so it remains above `AppPlugin.kt`'s callback even after background/foreground `ON_START`). Inside `handleOnBackPressed`, verify `list.currentIndex > 0` and every entry `0 until list.currentIndex` passes `canGoBackInDeployment(epoch, entry.url)` before calling `webView.goBack()`; otherwise call `moveTaskToBack(true)` (never falling through to `AppPlugin`).
- **Edge-to-edge & IME insets:** Call `enableEdgeToEdge()` in `MainActivity.onCreate`. Wrap `RustWebView` in a parent `FrameLayout`. Pad the container by `systemBars() or displayCutout() or ime()`, paint the launcher light/dark or `garconAppearance` background on the container + window decorView, sync `WindowInsetsControllerCompat` light/dark bar icon contrast from relative luminance, and return `WindowInsetsCompat.Builder(insets).setInsets(handledMask, Insets.NONE).setInsetsIgnoringVisibility(systemBarsMask, Insets.NONE).build()` (zeroing handled types before they reach `WebView` so WebView 139+/144+ does not double-offset IME or safe areas). Set `android:windowSoftInputMode="adjustResize"` in `AndroidManifest.xml` for API 24–29.
- **External links:** Present an `AlertDialog` titled `"Open external link?"` showing the exact URL with **Cancel** and **Open** (suppressing duplicates while shown). On **Open**, call Rust `confirmExternalOpen(epoch, url, captureId, generation, documentGeneration)` (revalidating deployment, generation, document generation, and 1-second `LaunchGate`) before starting `Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)`.
- **Backup hardening:** Set `android:allowBackup="false"` and `android:dataExtractionRules="@xml/data_extraction_rules"` (excluding all shared prefs, databases, and files from cloud backup and device transfer).

## Deterministic Android overlay and signed release pipeline

### Tracked overlay (`native/android/` + `native/scripts/android-prepare.js`)

Generated `native/src-tauri/gen/` remains gitignored. Tracked Android sources live under `native/android/`:
- `native/android/src/MainActivity.kt`
- `native/android/src/GarconWebViewClient.kt`
- `native/android/src/GarconAndroidBridge.kt`
- `native/android/res/xml/network_security_config.xml`: permits cleartext HTTP (`cleartextTrafficPermitted="true"`) in both debug and release builds for LAN/Tailscale servers while pinning HTTPS trust anchors strictly to `<certificates src="system" />`.
- `native/android/res/xml/data_extraction_rules.xml`: disables cloud backup and device transfer of app data/cookies.
- `native/android/garcon-proguard.pro`: explicit `-keep` and `-keepclassmembers` rules preserving `GarconAndroidBridge` native methods and every Rust->Kotlin JNI target method signature on `MainActivity` against R8 release optimization. (Tauri's generated `app/build.gradle.kts` automatically includes every `**/*.pro` file in `app/`.)

`native/scripts/android-prepare.js` runs idempotently right after `bun run tauri android init --ci --skip-targets-install`:
1. Verifies pinned template anchors (`id("com.android.application")`, `namespace = "com.garconcode.garcon"`, `compileSdk = 37`, `targetSdk = 37`).
2. Copies the Kotlin sources, XML resources, and `garcon-proguard.pro` into `native/src-tauri/gen/android/app/`.
3. Patches `AndroidManifest.xml` idempotently to declare `ACCESS_LOCAL_NETWORK`, set `android:allowBackup="false"`, `android:dataExtractionRules="@xml/data_extraction_rules"`, `android:networkSecurityConfig="@xml/network_security_config"`, and `android:windowSoftInputMode="adjustResize"`, while verifying `android:configChanges` retains `orientation|keyboardHidden|keyboard|screenSize|locale|smallestScreenSize|screenLayout|uiMode`.

### Operator signed release workflow (`native/scripts/android-release.ts` & `verify-android-release.ts`)

**Zero signing secrets ever enter Gradle, Gradle's daemon, Gradle's configuration cache, Git, or GitHub Actions.** All signing runs post-build via Build Tools `zipalign` + `apksigner` (APK) and JDK 25 `jarsigner` (AAB), reading passwords exclusively from owner-only password files.

Required operator environment variables:

| Input | Purpose |
| --- | --- |
| `ANDROID_KEYSTORE_FILE` | Path to persistent private JKS/PKCS12 release keystore (owner-only permissions) |
| `ANDROID_KEY_ALIAS` | Release key alias inside the keystore |
| `ANDROID_STORE_PASSWORD_FILE` | Path to owner-only file containing keystore password |
| `ANDROID_KEY_PASSWORD_FILE` | Path to owner-only file containing key password |
| `ANDROID_SIGNING_CERT_SHA256` | Expected 64-hex public signing certificate SHA-256 |

```bash
bun native/scripts/android-release.ts \
  --sha "$APPROVED_SHA" \
  --version-code "$APPROVED_VERSION_CODE" \
  --output "$OUTPUT_DIR"
```

Pipeline steps:
1. Validates clean checkout matching `--sha` and root `package.json` version, validates `--version-code` is an integer in `1..2100000000`, validates all five signing inputs exist and are non-empty (failing closed on partial config, trimming only trailing `\r\n` from password files), and requires a fresh empty `--output` directory outside the repository.
2. Removes any stale `native/src-tauri/gen/android`, runs `bun run --cwd native build`, `bun run --cwd native test`, `bun run --cwd native tauri android init --ci --skip-targets-install`, and `bun native/scripts/android-prepare.js`.
3. Runs **one** Tauri release build command with `GRADLE_OPTS="-Dorg.gradle.workers.max=1 -Dorg.gradle.daemon=false -Dorg.gradle.configuration-cache=false"` producing both unsigned universal release APK and unsigned release AAB with R8 optimization enabled and exact `versionCode`:
   ```sh
   bun run --cwd native tauri android build --ci --apk --aab --target aarch64 --target x86_64 \
     --config '{"bundle":{"android":{"versionCode":<N>}}}'
   ```
4. Aligns the APK with Build Tools 37.0.0 **`zipalign -P 16 -f 4`** (16 KB ZIP alignment) and signs with `apksigner sign --ks ... --ks-key-alias ... --ks-pass file:... --key-pass file:...`. When both passwords share a single-line file, omit `--key-pass` so apksigner reads that file once. Signs the AAB with JDK 25 `jarsigner -keystore ... -storepass:file ... -keypass:file ... -digestalg SHA-256`.
5. Runs `native/scripts/verify-android-release.ts` on both signed outputs:
   - For both ABIs in both formats, NDK `llvm-readelf -lW` must show at least 16 KB alignment (`p_align >= 0x4000`) for every ELF `PT_LOAD` segment. APK verification requires `dexdump` to confirm all eight pinned JNI names and descriptors, six on `MainActivity` and two on `GarconAndroidBridge`. The activity’s `reloadOnUi(epoch, target)` uses `WebView.reload()` for fragment-safe reloads.
   - **APK:** `apksigner verify --verbose --print-certs` confirms valid single signer matching `ANDROID_SIGNING_CERT_SHA256`; **`zipalign -c -P 16 4`** confirms 16 KB alignment; `aapt2 dump badging` + `aapt2 dump xmltree --file AndroidManifest.xml` confirm `com.garconcode.garcon`, exact `versionName`, exact `versionCode`, `targetSdkVersion=37`, **not** `application-debuggable`, `allowBackup=false`, and `networkSecurityConfig` reference resolved through `aapt2 dump resources` -> `aapt2 dump xmltree --file <resolved-path>` confirming `cleartextTrafficPermitted=true` + `<certificates src="system">` (resilient to R8 resource path shortening); ZIP entries confirm `lib/arm64-v8a/libgarcon_native.so` and `lib/x86_64/libgarcon_native.so`.
   - **AAB:** extracts the public signer certificate via `keytool -printcert -rfc -jarfile <aab>`, asserts exactly one PEM certificate whose `node:crypto` `X509Certificate.fingerprint256` equals `ANDROID_SIGNING_CERT_SHA256` (locale-independent), imports that PEM into a temporary PKCS12 truststore, runs `jarsigner -verify -strict -keystore <truststore> -storepass:env TRUST_PASSWORD <aab>`, and decodes protobuf `base/manifest/AndroidManifest.xml` (`aapt.pb.XmlNode`, unit-tested pure-TS decoder) confirming exact package, `versionName`, `versionCode`, `targetSdkVersion=37`, `debuggable != true`, `allowBackup == false`, references to `dataExtractionRules` and `networkSecurityConfig`, and `base/lib/{arm64-v8a,x86_64}/libgarcon_native.so`.
   - The verifier follows the compiled `networkSecurityConfig` resource ID through the package, type and entry in `base/resources.pb`. It requires one XML file, accepts canonical and shortened paths such as `base/res/q.xml`, then decodes the policy and requires cleartext in the base configuration with exactly one system certificate source.
   - Play App Signing note: if Google Play App Signing uses a separate Play-managed app signing key while the operator key is the upload key, sideloaded APKs signed with the upload key cannot in-place upgrade Play Store installs (and vice versa).
6. Copies `Garcon-<version>-<versionCode>-universal.apk` and `Garcon-<version>-<versionCode>.aab` into `--output` and writes `receipt.json` with commit SHA, version, versionCode, verified signer SHA-256, and artifact sizes/SHA-256 digests.

## Verification gates and coordinated contract updates

### Coordinated production & test updates

- Production/workflow files: `.github/workflows/native-app.yml`, `scripts/release-assets.js` (remove `android` from `nativePlatforms`), `native/scripts/distribution.js` (update Android preview metadata/blockers), `web/src/app.html`, `native/README.md`, `native/PLATFORM_READINESS.md`, `docs/releases.md`, `docs/release-notes.md`.
- Unit & contract tests: `native/tests/bridge.test.js`, `native/tests/android-release.test.js`, `native/tests/scaffold.test.js`, `native/tests/platform-gates.test.js`, `scripts/__tests__/named-test-workflows.test.ts`, `scripts/__tests__/release-assets.test.js`, and `web/src/lib/theme/__tests__/theme-bootstrap.logic.test.ts`.

### Automated CI gates (`.github/workflows/native-app.yml`)

1. Desktop Linux non-test build + host tests + no-debug/custom-protocol `platform::tests` check (verifying `begin_for` and sentinel constants stay intact on desktop).
2. `Android APK and navigation regressions` job on `ubuntu-24.04` + API 35 x86_64 KVM emulator:
   - `tauri android init --ci --skip-targets-install` -> `bun native/scripts/android-prepare.js` -> build and verify the unsigned R8 APK and AAB -> `tauri android build --ci --debug --apk --target aarch64 --target x86_64`. Building debug last leaves the shared `jniLibs` links pointing to debug libraries for instrumentation.
   - `bun run test:android:prepare` -> `:app:assembleUniversalDebugAndroidTest -x :app:rustBuildUniversalDebug` -> emulator run `:app:connectedUniversalDebugAndroidTest -x :app:rustBuildUniversalDebug` executing `NavigationBoundaryTest.kt` inside one shared `ActivityScenario` (preserving Tauri's last-activity instrumentation lifetime) covering:
     - Launcher connects to synthetic non-root mount (`/allowed/`); remote page receives `window.__GARCON_NATIVE__` (`requestServerChooser`, `lifecycle`, `appearance`, no `titlebar`, no `keyboard`) and `window.ipc` is **undefined** on the remote page and subframes.
     - Direct `<form method="POST">` to `/sibling/escape` and external origin -> blocked pre-network (`0` requests, live DOM preserved).
     - `<form method="POST" action="/allowed/redirect">` (`307` and `308` to `/sibling/escape` and external origin) -> blocked pre-network (`0` requests to `/allowed/redirect` or destination, live DOM preserved).
     - `GET` redirects (`302`, `307`, `308`) from both initial `connect_server` and in-page links to `/sibling/escape` and external origin -> blocked pre-network (`0` requests to destination).
     - `fetch('/allowed/api', { method: 'POST', body: 'synthetic=payload' })` with cookies -> succeeds natively.
     - `<iframe src="http://tauri.localhost/">` from remote page -> blocked pre-network (`403`, zero IPC).
     - `appearance.setBackgroundColor('#141719')` accepted on non-root mount `/allowed/` and rejected from subframe/untrusted origin.
     - `lifecycle.requestReload()` reloads active route; `requestServerChooser()` returns cleanly to launcher with enabled controls; Back press does not leak back to `http://tauri.localhost/`; unreachable server AND empty-body HTTP 502 fail cleanly to launcher Retry/Cancel without false commit; `ActivityScenario.recreate()` preserves the guard and restores/maintains session integrity.
   - **Unsigned release + R8 runtime smoke gate (CI-only, never published):**
     - Build unsigned release APK and AAB via `bun run tauri android build --ci --apk --aab --target aarch64 --target x86_64`.
     - From `native/`, run `bun scripts/verify-android-release.ts --unsigned --include-aab`. CI checks both manifests, backup and network policies, and 16 KB ELF alignment for both ABIs in each format. The APK gate also checks JNI descriptors. Operator signing and signature validation remain separate.
     - Uninstall debug package (`adb uninstall com.garconcode.garcon`), align with `zipalign -P 16 -f 4` and sign a temporary non-uploaded copy with a throwaway `keytool` key, install it on the API 35 emulator, and launch `MainActivity`. Poll the UI hierarchy up to 15 times at one-second intervals for an enabled **Open server** button on a single node. This checks that the launcher completed `server_choices` over IPC. Reject fallback screens, lost foreground focus, missing JNI methods, Java exceptions and fatal signals.
   - Validate debug preview manifest via `bun run distribution preview android` and upload debug/safety diagnostics under non-release CI artifact names (`native-android-debug`, `native-android-safety`) so `build-exe.yml` never publishes a debuggable APK to GitHub Releases.

### Physical device QA checklist before public distribution

Verify on a physical Android phone and tablet (including Android 17 / API 37 for `ACCESS_LOCAL_NETWORK` on a real LAN server and a dotted LAN DNS hostname) with a release-signed APK:
- Fresh install and same-key upgrade preserve saved server recents, mount reservations, and login cookies.
- Connecting to HTTPS servers and internal HTTP (LAN and Tailscale) servers works, with the red HTTP warning on the launcher, Android 17 local-network permission prompt/denial/retry flow on LAN and dotted LAN hostnames, and strict HTTPS TLS rejection on invalid certificates.
- Streaming chat responses, Markdown/code rendering, file uploads, clipboard copy/paste, and terminal input work cleanly.
- Soft keyboard (Gboard/Samsung Keyboard) and hardware keyboard resize the composer smoothly without clipping under system bars or display cutouts.
- Light/dark theme switches update status bar and navigation bar background/icon contrast.
- **Open server** and **Reload** from the sidebar work; hardware/gesture Back navigates inside the server without leaking to the launcher; `<a target="_blank">` external links prompt and open in the default browser.
- Background/resume, font-size/density recreation, and foreground renderer crash recovery recover cleanly.
