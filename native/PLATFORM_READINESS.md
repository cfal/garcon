# Native Platform Gates

The native packages remain previews. A package build, a valid container, and a
successful process launch are distinct from workflow qualification and signed
distribution. The [release workflow](../docs/releases.md) may host these packages
as explicitly labeled previews with their original blocker manifests. No signing
credentials, store upload, production distribution, or update channel is enabled
by these gates.

## Desktop

Linux has a WebView smoke gate. Windows and macOS have packaging gates.
See the [platform matrix](#platform-matrix) for outstanding qualification.

## Android

See [README](README.md#android) for the Kotlin host, build and verification
commands, and [the release plan](ANDROID_RELEASE_PLAN.md) for operator signing
and device qualification. The R8 smoke replaces the installed app and clears
its data. Use a disposable emulator. CI retains `native-android-debug` and
`native-android-safety`.

## iOS

### iPadOS Public API Qualification

The Swift app in `native/ios` uses UIKit scenes and a SwiftUI chooser, with a WKWebView in each scene. The chooser,
loading and recovery, keyboard, multitasking, and external-link behavior are
documented once in [README.md](README.md#ios-loading-and-recovery). The simulator
jobs use the macOS 15 default Xcode for Swift unit tests and launcher interactions
on iPhone and iPad, plus upgrade and rollback against Tauri baselines. The
`ios-device` job verifies the unsigned archive and runs the same Swift unit tests
on iPhone and iPad with Xcode 27 after the archive. Simulators are
created and deleted by the harness and do not establish physical-device behavior.

Before release, a physical iPad with a hardware keyboard must verify all of the
following in both source and formatted composer modes:

- A first server connection right after a device reboot connects and loads the
  server UI.
- Control+Enter follows the steering preference and existing submission gate,
  does not submit during IME composition or an open completion menu, and does
  not steal focus from another control.
- The iPad form accessory and shortcut bars stay suppressed after first focus,
  repeated focus changes, chat switches, reloads, and background/resume. An
  iPhone retains its native keyboard **Done** button.
- Control+Enter is delivered only to the eligible composer and never steals the
  shortcut from dialogs, terminal, browser surfaces, completion menus, or IME.
- Native selection, Copy, Paste, Cut, Undo, Redo, and context menus still work in
  the composer and terminal. Menu behavior remains unmodified and unqualified
  until this check passes.
- A Paste shortcut pastes exactly once per key press into the focused composer,
  dialog, or terminal, does nothing without a Control, Command or Option chord or
  a function key pressed within one second, and shows **Allow Paste** only for
  text copied in another app.
- External-link alerts show the target, suppress duplicates, and open an
  associated app or the default browser only after **Open** revalidates the
  request, document revision, and cooldown. **Cancel** and stale alerts never
  leave the app. Non-web schemes remain blocked, and external
  authentication and return callbacks need separate verification.
- Split View, Stage Manager, all orientations, software/hardware keyboard
  transitions, and window resizing preserve composer layout and focus.

Signing, a device archive, TestFlight, physical-device testing, App Store
metadata review, and minimum-functionality review remain mandatory release
qualification. Public-API source usage alone is not an App Store approval claim.

## Platform Matrix

| Platform | Automated gate | Remaining qualification |
| --- | --- | --- |
| Linux x64 | Existing real WebView transport/security smoke; host tests; package checks | Real Garcon workflows, signed delivery/update policy |
| Windows x64 | Host tests; unsigned NSIS build/container check | All interaction; Authenticode/update policy |
| macOS arm64/x64 | Host tests; unsigned DMG build/container check | All interaction; Developer ID/notarization/update policy |
| Android | JVM policy, lint, API 35 instrumentation, R8 connection, APK and bundle verification | API 24 fallback capture, physical devices and stable signing |
| iOS | Swift unit tests on iPhone and iPad; launcher UI checks; upgrade/rollback; simulator metadata; unsigned device archive verification | Public-API interaction checks, device signing, physical-iPad testing, TestFlight/App Store |

iOS native gates are configured for CI but unrun on this Linux VM. Xcode/macOS
are absent. Their success must not be inferred from Linux tests. iOS simulators
exercise app behavior rather than only process launch, but physical-device
qualification remains separate.

Every platform still needs real Garcon login/streaming, large-PR review,
switch/recovery, attachments/downloads, terminal/clipboard/keyboard, TLS errors,
background/resume, and upgrade/cache testing. Browser and Local/remote executor
semantics are unchanged. Mobile push is a separate capability milestone.

## Distribution Preflight

From `native/`, `bun run distribution preview <target>` requires exactly one
artifact of each expected format. Targets are the four desktop Rust triples and
`ios-simulator`. Desktop output honors `CARGO_TARGET_DIR`.

The preflight rejects missing, empty, symlinked, ambiguous, and incorrectly
identified containers and writes `artifacts/distribution-<target>.json` with
size, SHA-256, package version, preview signing status, required runtime gate,
and explicit release blockers. Container magic is not a full installer validation
or proof of authenticity. Runtime results are explicitly not attested by this
script. CI uploads the manifest with packages only after their gates succeed.

iOS archiving checks bundle identifier, version, executable, simulator platform,
and Mach-O build platform before creating the archive; device apps are rejected.
Debian packages also pass `dpkg-deb` content/version/architecture checks, DMGs pass
`hdiutil verify`, and simulator archives pass ZIP integrity checks. These do not
replace installation or signature/notarization verification.

`bun run distribution release <target>` always fails with the outstanding gates.
It never reads signing credentials and cannot publish. Before implementing an
actual release pipeline, the owner must provision stable inputs separately:

- Windows: stable Authenticode identity and trusted timestamping; verify the
  installer signature and publisher after signing.
- macOS: Developer ID identity, notarization authorization, hardened-runtime and
  entitlement review; verify/staple the notarization ticket on the final artifact.
- iOS: matching team, distribution certificate, provisioning profile, bundle ID,
  device archive/export options, and separately authorized TestFlight/App Store
  delivery. A simulator zip is never an IPA.

No credentials were requested or accessed. None of these external milestones,
including notarization, TestFlight, physical devices, or mobile push, is complete.
