# Garcon iOS release plan

## Release boundary

The shared bundle identifier is `com.garconcode.garcon` in Tauri configuration, Android instrumentation, iOS simulator checks, device verification, release scripts and Codemagic. The deployment target remains iOS 17.4 with iPhone and iPad support. Android remains a build-only preview with server connections disabled.

GitHub Actions builds and checks unsigned products. A trusted operator uses the local Codemagic API or CLI on a trusted Mac to start the signed workflow on Codemagic's hosted `mac_mini_m2` runner. Apple distribution starts only after the operator approves the exact reviewed commit and build number. External testing, App Review submission and public release require separate decisions.

## Current native host

The iOS app uses one WKWebView per scene. The bundled local launcher has a narrowly enumerated command capability. Remote server pages receive the version 1 host bridge with `requestServerChooser()`, `lifecycle.requestReload()`, keyboard environment and shortcut controls, pointer policy and appearance controls. On multi-scene iPad they also expose `closeWindow()`. They have no titlebar API and no permission to invoke launcher commands. Device verification requires multiple-scene support with dynamic configuration, indirect input and GameController linkage. The Rust host confines origin and mount navigation, confirms external HTTP and HTTPS links, and keeps saved server selection across launches.

The switcher tracks committed and provisional documents, connection attempts, reload generations and desired keyboard state. Cancellation, Retry, stale page-load callbacks and redirect settlement are generation-fenced. A terminated remote page reloads its allowed route. A failed recovery dispatch, ten seconds without a remote commit, or a second termination within 15 seconds even after a finished load returns only that scene to the launcher. Its saved binding survives recovery. The simulator gate covers cold restore, iPhone chooser return, iPad chooser cancellation and explicit last-window close. Verify scene disconnect and restoration on a physical iPad.

The 520 by 720 launcher window size applies only to desktop builds. The launcher viewport uses `width=device-width, initial-scale=1`. Dynamic public UIKit colors match the launcher background in light and dark appearances. Launcher CSS owns document sizing and short landscape layout.

The WebView scroll view defaults to `.automatic` for `contentInsetAdjustmentBehavior` and resets to it on each document commit and content process termination. The launcher and older `viewport-fit=auto` servers keep automatic safe-area insets. A trusted, committed remote main frame using `viewport-fit=cover` can call `host.appearance.setEdgeToEdge(true)` to select `.never` and manage safe areas in CSS. Passing `false` restores `.automatic`.

## Icons and privacy inputs

`bun run --cwd native build` retains `launcherIcon` for the launcher, desktop and Android assets. iOS assets are rendered from `docs/brand/garcon-jade.svg` at a 1024 by 1024 viewBox. The Jade mark occupies 72 percent of the canvas width and stays centered. The generator validates opaque RGB output, exact canvas size, background corners and both Jade colors in the center. Legacy Tauri sizes remain in the separate source icon directory.

The three marketing assets are:

- `native/src-tauri/icons/ios/AppIcon-512@2x.png`: white background with the light-appearance Jade colors.
- `native/src-tauri/icons/ios/AppIcon-Dark-512@2x.png`: `#141719` background with the dark-appearance Jade colors.
- `native/src-tauri/icons/ios/AppIcon-Tinted-512@2x.png`: black background with gray and white marks.

The generated `AppIcon.appiconset/Contents.json` uses Apple's Single Size schema with exactly three universal iOS 1024px entries for light, dark and tinted appearances. `native/scripts/ios-app.js` removes every legacy fixed-size entry and stale PNG, then validates the schema and opaque assets. Device and release verification also require `Garcon.app/Assets.car` and parsed `xcrun assetutil --info` output with light, `UIAppearanceDark` and `ISAppearanceTintable` AppIcon renditions.

`native/src-tauri/Info.plist` declares `ITSAppUsesNonExemptEncryption` as false immediately after the WebView-scoped transport security policy. `native/src-tauri/PrivacyInfo.xcprivacy` declares no tracking, no tracking domains and no collected data types. It declares the file timestamp required-reason category with reason `C617.1`.

Preparation copies the manifest to `native/src-tauri/gen/apple/Sources/garcon-native/PrivacyInfo.xcprivacy` and reruns XcodeGen. Device and release verification require a parseable `Garcon.app/PrivacyInfo.xcprivacy` in both the archive and exported IPA.

On the first signed Codemagic TestFlight build, retrieve `undefined-symbols.txt` (captured via `nm -u` on the signed `Garcon.app/Garcon` binary), `Garcon.ipa`, `Garcon.dSYM.zip` and `receipt.json` from the Codemagic build artifacts in the Codemagic UI or via the Codemagic Builds API (`GET /builds/{id}` with the operator's token). Compare observed file timestamp symbols in `undefined-symbols.txt` with Apple's current required-reason documentation and the declared `C617.1` reason, and verify the bundled `PrivacyInfo.xcprivacy` inside the IPA (plus generate Xcode's Privacy Report whenever a local signed archive is produced). The unsigned GitHub Actions `ios-device` archive is an earlier build gate and does not satisfy this signed-artifact review. Record the exact evidence before changing the manifest, and review every linked dependency's privacy declarations. First-archive evidence remains pending.

## Verification gates

Run the native launcher, scaffold, platform and release tests after building icons. Run the native Rust host tests for process recovery, navigation and generation fencing. Run `bun test scripts/__tests__/named-test-workflows.test.ts` after workflow changes. The simulator harness uses isolated iPhone and iPad devices, validates screen bounds and safe-area backgrounds, checks the remote bridge and denied invocation, exercises Reload and server chooser return, and covers connection timeout, Retry and Cancel. The stalled fixture withholds response headers and counts root GETs to verify Retry. Each device family produces an Xcode result bundle in the launch diagnostics.

GitHub's existing preview jobs retain their packaging and artifact checks. The additional `ios-device` job uses `xcode-27`, selects the newest stable `/Applications/Xcode_27*.app` (skipping beta and release-candidate bundles) with `xcode-select`, and exports the matching `DEVELOPER_DIR`. It installs only missing pinned tools, prepares the project, builds an ARM64 archive with `--no-sign --archive-only`, verifies the Single Size icon catalog and checks the application bundle and compiled icon renditions. It has no signing group, secrets, artifact upload or distribution step.

Device verification requires the shared identifier, root marketing version, iOS 17.4 minimum, both device families, an `iphoneos` SDK of at least major 27, ARM64 Mach-O platform `IOS`, the encryption declaration and the bundled privacy manifest. Simulator and device metadata checks remain separate.

## Local Codemagic operation

Use the local Codemagic API or CLI on the operator's trusted Mac to start the root `codemagic.yaml` workflow `ios-testflight`. The workflow executes on Codemagic's hosted `mac_mini_m2` runner. Never run `native/scripts/ios-archive.sh` directly on a personal Mac because `keychain initialize` changes the user keychain search list.

Signing secrets persist in Codemagic's app-scoped encrypted `garcon_ios_signing` group until an authorized operator deletes them. Guard the local Codemagic API token with the same care as the signing keys. The public repository has no Codemagic GitHub App, webhooks, automatic triggers, GitHub Secrets or GitHub Actions Codemagic trigger. A local manual API or CLI start is the only signed release entry point.

Before starting, confirm that Native App CI passed for the intended full commit SHA. Codemagic sets `CM_BRANCH=main`, `CM_COMMIT` and its own `PROJECT_BUILD_NUMBER` counter. The operator explicitly supplies `APPROVED_SHA` as that same 40-character commit and a positive, unused `APPROVED_BUILD_NUMBER` greater than prior App Store Connect uploads (preflight rejects runs that omit `APPROVED_BUILD_NUMBER` even when Codemagic provides `PROJECT_BUILD_NUMBER`). `APPLE_DEVELOPMENT_TEAM` and the four App Store Connect and certificate inputs come from the protected group.

Keep `CHECK_LATEST_TESTFLIGHT=false` for the initial upload before any TestFlight build exists. For later uploads, setting it to true rejects a build number at or below Apple's latest TestFlight build and requires the numeric `APP_STORE_CONNECT_APP_ID` resource ID.

Preflight validates branch, identifier, approved SHA, current SHA, checked-out HEAD, a clean working tree, absence of a pre-existing generated Apple project, build number and required signing variables. Failures name only the invalid or missing variable. Preparation removes signing variables from its environment before installing tools, building, testing or generating the project. Existing Bun, Rust and XcodeGen installations are reused only after exact version checks. Newly installed binary directories are exported through `GITHUB_PATH` on GitHub. When preparation installs Rust, it exports the temporary Rust homes through both `CM_ENV` and `GITHUB_ENV` as applicable and prepends the concrete toolchain sysroot `bin` so `cargo-mobile2` child processes retain working Rust binaries. Tool downloads are HTTPS-only and checksum-verified for Bun 1.4.3, rustup-init 1.29.3 and XcodeGen 2.49.1. The Rust channel comes from `rust-toolchain.toml`.

`tauri ios init --skip-targets-install` skips only Rust target installation. The pinned `cargo-mobile2` dependency still checks XcodeGen, `idevicesyslog` and `pod`, then runs `gem list`. Missing packages otherwise trigger Homebrew or gem installation. Preparation requires preinstalled `pod` and `gem` (failing closed with a named error if absent) and, when `idevicesyslog` is absent, supplies a fail-closed (`exit 1`) stub scoped strictly to `tauri ios init` without adding it to `PATH`, `CM_ENV` or `GITHUB_PATH`, because `idevicesyslog` is only checked for presence and never executed during project generation or archiving. macOS 14 and later uses the `devicectl` path, so `ios-deploy` is not requested on the Xcode 27 runners.

Signing-file creation is disabled during steady-state runs. Keep `ALLOW_SIGNING_CREATE` unset or false so `app-store-connect fetch-signing-files` only uses existing signing files. Set `ALLOW_SIGNING_CREATE=true` only for an authorized provisioning change. Archive steps report a stable step name without printing signing inputs or captured signing output. Immediately after profile application, the workflow removes the four raw Apple and certificate secrets before options validation, archiving, device checks, export and release staging. `APPLE_DEVELOPMENT_TEAM` remains available for verification. The archive script runs the final verifier in the same scrubbed environment.

The archive uses Codemagic profiles, disables Xcode's automatic version and build management, sets `bundle.iOS.bundleVersion`, and exports locally with App Store options. Verification rejects debug or enterprise entitlements, device lists, internal-only exports, expired or mismatched profiles, wrong teams, ambiguous artifacts and dSYM UUID mismatches. It checks the archive and unpacked IPA independently.

A successful run stages one IPA, one dSYM ZIP, `undefined-symbols.txt` (`nm -u` of the signed binary) and `receipt.json` under `native/artifacts/ios-release/`. The receipt records the commit, marketing version, approved build number, optional Codemagic `CM_BUILD_ID`, tool versions and SHA-256 hashes. Both `submit_to_testflight` and `submit_to_app_store` remain false. These flags withhold external Beta App Review and App Store submission. The App Store Connect publishing step can still upload the verified IPA, so a manual start requires upload clearance.

## TestFlight and App Store review

After upload, reconcile the Codemagic delivery, Apple build identifier and receipt before declaring success. Wait for Apple processing to reach a valid state and confirm the intended Internal Testers group. Test the exact build on physical iPhone and iPad, including fresh install, upgrade, safe areas, rotation, keyboard behavior, streaming, draft recovery, process relaunch, server switching, logout and external links. Keep transcripts and user data out of release diagnostics.

App Review requires a separate approval and the same tested binary. Prepare accurate privacy, encryption, account, support and age-rating responses, a reviewer deployment with synthetic content, screenshots and the justification for WebView HTTP access. A changed binary or marketing version returns through the unsigned gates and TestFlight before submission.
