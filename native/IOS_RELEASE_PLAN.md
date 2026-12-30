# Garcon iOS release plan

## Release boundary

The shared bundle identifier is `com.garconcode.garcon` in Tauri configuration, Android instrumentation, iOS simulator checks, device verification, release scripts and the operator tool. The deployment target remains iOS 17.4 with iPhone and iPad support. Android remains a build-only preview with server connections disabled.

GitHub Actions builds and checks unsigned products. A trusted operator runs the signed workflow from a private Linux or macOS host using a disposable NoMac guest. Apple distribution starts only after the operator approves the exact reviewed commit and build number. External testing, App Review submission and public release require separate decisions.

## Current native host

The iOS app uses one WKWebView per scene. The bundled local launcher has a narrowly enumerated command capability. Remote server pages receive the version 1 host bridge with `requestServerChooser()`, `lifecycle.requestReload()`, keyboard environment and shortcut controls, pointer policy and appearance controls. On multi-scene iPad they also expose `closeWindow()`. They have no titlebar API and no permission to invoke launcher commands. Device verification requires multiple-scene support with dynamic configuration, indirect input and GameController linkage. The Rust host confines origin and mount navigation, confirms external HTTP and HTTPS links, and keeps saved server selection across launches.

The switcher tracks committed and provisional documents, connection attempts, reload generations and desired keyboard state. Cancellation, Retry, stale page-load callbacks and redirect settlement are generation-fenced. A terminated remote page reloads its allowed route. A failed recovery dispatch, ten seconds without a remote commit, or a second termination within 15 seconds even after a finished load returns only that scene to the launcher. Its saved binding survives recovery. The simulator gate covers cold restore, iPhone chooser return, iPad chooser cancellation and explicit last-window close. Verify scene disconnect and restoration on a physical iPad.

The 520 by 720 launcher window size applies only to desktop builds. The launcher viewport uses `width=device-width, initial-scale=1`. Dynamic public UIKit colors match the launcher background in light and dark appearances. Launcher CSS owns document sizing and short landscape layout. The app does not globally disable content inset adjustment because an older remote server can still use `viewport-fit=auto`.

## Icons and privacy inputs

`bun run --cwd native build` retains `launcherIcon` for the launcher, desktop and Android assets. iOS assets are rendered from `docs/brand/garcon-jade.svg` at a 1024 by 1024 viewBox. The Jade mark occupies 72 percent of the canvas width and stays centered. The generator validates opaque RGB output, exact canvas size, background corners and both Jade colors in the center. Legacy Tauri sizes remain in the separate source icon directory.

The three marketing assets are:

- `native/src-tauri/icons/ios/AppIcon-512@2x.png`: white background with the light-appearance Jade colors.
- `native/src-tauri/icons/ios/AppIcon-Dark-512@2x.png`: `#141719` background with the dark-appearance Jade colors.
- `native/src-tauri/icons/ios/AppIcon-Tinted-512@2x.png`: black background with gray and white marks.

The generated `AppIcon.appiconset/Contents.json` uses Apple's Single Size schema with exactly three universal iOS 1024px entries for light, dark and tinted appearances. `native/scripts/ios-app.js` removes every legacy fixed-size entry and stale PNG, then validates the schema and opaque assets. Device and release verification also require `Garcon.app/Assets.car` and parsed `xcrun assetutil --info` output with light, `UIAppearanceDark` and `ISAppearanceTintable` AppIcon renditions.

`native/src-tauri/Info.plist` declares `ITSAppUsesNonExemptEncryption` as false immediately after the WebView-scoped transport security policy. `native/src-tauri/PrivacyInfo.xcprivacy` declares no tracking, no tracking domains and no collected data types. It declares the file timestamp required-reason category with reason `C617.1`.

Preparation copies the manifest to `native/src-tauri/gen/apple/Sources/garcon-native/PrivacyInfo.xcprivacy` and reruns XcodeGen. Device and release verification require a parseable `Garcon.app/PrivacyInfo.xcprivacy` in both the archive and exported IPA.

The first signed NoMac archive, 0.5.2 (4), showed `_fstat` and `_stat` in `undefined-symbols.txt` from `nm -u` on the signed executable. These imports are consistent with the bundled FileTimestamp declaration `C617.1`. The manifest declares no tracking. Symbol names alone cannot establish the purpose of every call. Review dependency declarations, the exported IPA manifest and Xcode’s Privacy Report when auditing changes.

## Verification gates

Run the native launcher, scaffold, platform and release tests after building icons. Run the native Rust host tests for process recovery, navigation and generation fencing. Run `bun test scripts/__tests__/named-test-workflows.test.ts` after workflow changes. The simulator harness uses isolated iPhone and iPad devices, validates screen bounds and safe-area backgrounds, checks the remote bridge and denied invocation, exercises Reload and server chooser return, and covers connection timeout, Retry and Cancel. The stalled fixture withholds response headers and counts root GETs to verify Retry. Each device family produces an Xcode result bundle in the launch diagnostics.

GitHub's existing preview jobs retain their packaging and artifact checks. The additional `ios-device` job uses `xcode-27`, selects the newest stable `/Applications/Xcode_27*.app` (skipping beta and release-candidate bundles) with `xcode-select`, and exports the matching `DEVELOPER_DIR`. It installs only missing pinned tools, prepares the project, builds an ARM64 archive with `--no-sign --archive-only`, verifies the Single Size icon catalog and checks the application bundle and compiled icon renditions. It has no signing group, secrets, artifact upload or distribution step.

Device verification requires the shared identifier, root marketing version, iOS 17.4 minimum, both device families, an `iphoneos` SDK of at least major 27, ARM64 Mach-O platform `IOS`, the encryption declaration and the bundled privacy manifest. Simulator and device metadata checks remain separate.

## Operator release on NoMac

The Codemagic workflow has been retired. Use Bun 1.4.3 on a trusted private operator host. Keep credentials outside Git, GitHub Actions, shell history and logs. Use a clean reviewed checkout matching the release version and confirm Native App CI for the approved commit. The guest clones public main and requires HEAD and origin/main to equal the approved SHA. Use `--allow-ancestor` only after reviewing intervening changes. It requires ancestry and an unchanged `native/` tree, then checks out the exact SHA detached. The approved commit must already contain these release scripts.

Provide the following runtime environment variables through a trusted local credential manager. Protect the files with owner-only permissions. Do not use a project dotenv file or pass credential values on the command line.

| Input | Purpose |
| --- | --- |
| `NOMAC_API_KEY_FILE` | Path to the NoMac token file |
| `APP_STORE_CONNECT_PRIVATE_KEY_FILE` | Path to the App Store Connect team API private key in p8 format |
| `APP_STORE_CONNECT_KEY_IDENTIFIER`, `APP_STORE_CONNECT_ISSUER_ID` | Team API signing metadata |
| `APP_STORE_CONNECT_APP_ID`, `APPLE_DEVELOPMENT_TEAM` | Numeric App Store record and developer team |
| `CERTIFICATE_PRIVATE_KEY_FILE` | Path to the matching unencrypted distribution RSA private key in PEM format |

Authorize read access to the app, builds, uploads, certificates, bundle and profiles. Upload also needs Apple build upload permission. The operator checks the app, certificate key match, profile membership, expiration and entitlements. Provisioning must already exist. No release command provisions, revokes or renews signing assets. Ensure that the NoMac account has no stored secrets or other users able to access the guest during signing.

Set `APPROVED_SHA`, `APPROVED_BUILD_NUMBER` and `OUTPUT_DIR` to the reviewed full commit, positive unused decimal build number and a new private directory outside the repository. Its parent must exist. Even a build without upload incurs Mac charges.

```bash
bun native/scripts/ios-nomac-release.ts --sha "$APPROVED_SHA" --build-number "$APPROVED_BUILD_NUMBER" --output "$OUTPUT_DIR"
```

Use `--next-build-number` in place of `--build-number` only when authorized to use one above the largest number found across both builds and uploads. This does not reserve a number. For a fresh build with upload clearance, append `--upload` to the command. Without that flag the run ends at local verification. For a previously built and approved directory, use the following command after confirming that Apple has no pending or completed delivery of that number. It verifies the receipt and all artifacts again before checking the Apple record and build numbers. This mode requires only the App Store Connect inputs, skips NoMac and signing entirely, and cannot be combined with `--upload`, `--next-build-number`, or `--allow-ancestor`. Reconcile any uncertain delivery before retrying.

```bash
bun native/scripts/ios-nomac-release.ts --upload-only --sha "$APPROVED_SHA" --build-number "$APPROVED_BUILD_NUMBER" --output "$OUTPUT_DIR"
```

### Isolation and signing

The operator calls the NoMac REST API directly. Each allocation uses a fresh idempotency key, no drive, a 45-minute maximum, a ten-minute idle timeout and a $1.125 spending cap. Allow time for the queue. Only the operator uses the App Store Connect API key.

The guest checks Xcode and the device SDK for major version 27 or newer and requires pod and gem. Preparation uses Bun 1.4.3, the repository Rust channel, the ARM64 iOS target and XcodeGen 2.49.1. It checks tool downloads, runs frozen install, version validation, native build, native tests and host tests, then generates the project and copies the privacy manifest. Only PATH and the two Rust home paths pass through `RELEASE_ENV`. The GitHub unsigned job retains its own path and environment files.

After preparation, the archive job generates a one-time RSA key pair in memory. The operator encrypts the distribution key, certificate, profile and random password with AES-256-GCM and wraps the AES key with RSA-OAEP using SHA-256. The file API carries the public key and sealed envelope. Trust in NoMac, the guest and the approved build code is essential because the service delivers the public key. The guest passes decrypted material to Python 3 over stdin. OpenSSL produces an encrypted PKCS#12 package. The helper uses `security -i`, a temporary keychain under `/var/tmp`, a headless codesign smoke test and Xcode’s UserData profile directory. It removes the profile and keychain and restores prior keychain settings on exit.

An XcodeGen overlay under the generated Apple directory configures manual distribution signing only for the release application target. The script checks the resolved settings, archives using Tauri and exports locally with version management disabled. It independently verifies the archive and exported IPA including signatures, distribution entitlements, profile, symbols and device metadata. The operator retrieves the four artifacts in 61,000-character base64 segments. On completion, failure or cancellation, it deletes only the allocated session and waits for `cleanup_confirmed`. If allocation or cleanup remains uncertain, immediately reconcile the reported request key or session ID in the NoMac dashboard. An interrupted client can leave a billable session.

### Delivery

The NoMac allocation request key passes through `RELEASE_BUILD_ID` to the receipt’s `buildId` for reconciliation. The operator validates the commit, version, build and SHA-256 hashes of `Garcon.ipa`, `Garcon.dSYM.zip` and `undefined-symbols.txt` against `receipt.json`. Keep all four private. The receipt checks transfer integrity and depends on trust in the guest. With upload enabled, the operator rechecks build numbers, creates the build upload and file reservation, transfers Apple's requested byte ranges without the Apple bearer token, commits the checksum and prints the buildUpload ID. File delivery precedes processing. Build 4 took about 17 minutes to reach COMPLETE. The operator polls every ten seconds for about 30 minutes. If polling times out, check the reported ID before attempting another upload. Never log signed storage URLs. Reconcile failed or timed-out operations in App Store Connect before taking further action.

The export is a standard App Store Connect binary eligible for later review. The verifier rejects Apple's special Internal Only flag. Restrict distribution to internal testers in App Store Connect and check group automation before upload. The operator performs no external distribution, Beta App Review or App Store submission.

## TestFlight and App Store review

After upload, reconcile the upload status, Apple build identifier and receipt before declaring success. Wait for Apple processing to reach a valid state and confirm the intended Internal Testers group. Test the exact build on physical iPhone and iPad, including fresh install, upgrade, safe areas, rotation, keyboard behavior, streaming, draft recovery, process relaunch, server switching, logout and external links. Keep transcripts and user data out of release diagnostics.

App Review requires a separate approval and the same tested binary. Prepare accurate privacy, encryption, account, support and age-rating responses, a reviewer deployment with synthetic content, screenshots and the justification for WebView HTTP access. A changed binary or marketing version returns through the unsigned gates and TestFlight before submission.
