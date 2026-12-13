# Garcon iOS: Tauri to TestFlight and the App Store

Proposed plan, 2026-12-13. Baseline: [Garcon 33bd55d7e6](https://github.com/cfal/garcon/tree/33bd55d7e6ac03bafca412d127531df10a6603ad/native).

**First milestone:** an internal tester can install Garcon from TestFlight, connect to their own server, use a chat, recover from a failed connection and upgrade without losing the selected server. Use **`com.garconcloud.app`** for iOS only. Keep iPhone and iPad support and the iOS 17.4 deployment target.

**GitHub Actions verifies; Codemagic signs and uploads; a human approves distribution.** One authorized start of `ios-testflight` runs the whole signed pipeline. No signing on pushes, PRs, canaries or GitHub release tags. No automatic external beta review, App Review submission or public release.

```mermaid
flowchart TD
    A[Reviewed main commit] --> B[GitHub: tests, simulator and unsigned device archive]
    B --> C{Exact SHA approved for upload?}
    C -->|No| D[Hold]
    C -->|Yes| E[Codemagic: verify SHA, sign, archive, export and check IPA]
    E --> F[Upload once to App Store Connect]
    F --> G[Apple processing and Internal Testers access]
    G --> H[Physical iPhone and iPad QA]
    H -->|Fix needed| A
    H -->|Separate approval| I[Select tested build and submit for App Review]
    I --> J[Manual release after approval]
```

## What exists

- [Tauri 2.12.5](src-tauri/Cargo.toml) and [CLI 2.12.4](package.json) already build an iOS app. The bundled launcher selects a deployment; the same WKWebView loads the server's matching Svelte app. The Rust controller supplies the [runtime shell](../crates/garcon-http/src/static_assets.rs). Keep same-origin HTTP and WebSocket behavior, including base paths. Do not package the controller, executor or a second copy of the frontend, or change the wire protocol.
- [GitHub's simulator job](../.github/workflows/native-app.yml) builds, archives and launches twice. The [December 11 run](https://github.com/cfal/garcon/actions/runs/48746811197/job/149852409802) passed, but both screenshots show clipped controls and a black bottom strip. The strip starts at 2160 pixels on a 3x display, consistent with [the fixed 520 x 720 window](src-tauri/src/lib.rs#L51). Verify causality on a simulator. The artifact was built with Xcode 16.4 / simulator SDK 18.5, not a distribution toolchain.
- [Current iOS navigation](src-tauri/src/host.rs#L99) marks the attempt complete immediately after requesting navigation, even on an immediate error. Desktop loading controls and the injected chooser bridge are not installed on iOS. Process survival does not prove a working login, server switch or recovery.
- [Preview distribution](scripts/distribution.js) deliberately refuses release. [GitHub release assembly](../scripts/release-assets.js) checks an exact inventory, including the simulator ZIP. Keep that inventory and refusal intact. A signed IPA belongs to a separate Codemagic workflow, not a public GitHub artifact.

## Execution plan

### 1. Establish identity and fix the launcher

Add `native/src-tauri/tauri.ios.conf.json` with `{"identifier":"com.garconcloud.app"}`. Leave [the shared config](src-tauri/tauri.conf.json) at `com.garconcloud.garcon` for desktop and Android. Use the override in [simulator validation](scripts/ios-app.js) and [launch](scripts/smoke-ios.js); independently assert the expected literal in tests. Regenerate the ignored Apple project from a clean checkout. The new ID is a distinct installation, not an upgrade from the old simulator ID.

Apply the fixed window size only on desktop. Check [launcher CSS](src/launcher.css) and the loaded workspace separately. Generate an opaque 1024px iOS marketing icon from the [Carbon master](../docs/brand/garcon-fork-tail-carbon.svg), not the transparent 512px web export. Verify the generated asset catalog after the build hooks run. Keep customizations in tracked inputs or deterministic scripts, never hand-edited files under `src-tauri/gen/`.

**Gate:** extend [scaffold](tests/scaffold.test.js) and [platform gates](tests/platform-gates.test.js) for platform isolation, wrong ID/version and device-versus-simulator rejection. Extend `smoke-ios.js` with synthetic launcher interaction and screen-bound assertions on iPhone and iPad: both input edges and the submit button visible, no bottom gap, keyboard dismissed and rotation handled. Confirm the old capture fails the new check. Retain diagnostic screenshots on failure.

### 2. Make connection recovery usable

Keep [one WebView](src-tauri/src/platform.rs) and the [local-only launcher capability](src-tauri/capabilities/launcher.json). In `host.rs`, `switcher.rs` and `lib.rs`, distinguish opening, ready, failed and cancelled attempts. Cancel on immediate navigation error; accept readiness only for the current attempt and deployment. Reuse the web [ready signal](../web/src/lib/components/layout/NativeReadySignal.svelte) and [chooser actions](../web/src/lib/components/sidebar/NativeServerChooserItem.svelte) through narrow host requests, without desktop titlebar APIs or remote Tauri command permissions.

Provide a host-owned way back to the chooser even if the page never loads or its process dies. On return, retire the active deployment before reopening the bundled launcher. Preserve [origin and mount isolation](src-tauri/src/selection.rs); removing a recent is not logout. Preserve the HTTP warning for trusted VPNs, prefer HTTPS and never bypass certificate validation.

**Gate:** Rust host tests plus a simulator UI test with disposable root and mounted servers. Cover unreachable host, TLS failure, timeout, retry, stale completion, cancel, switch and relaunch. Verify the remote page cannot invoke launcher commands. Exercise authenticated chat delivery, draft recovery and reconnect against a real test controller; reuse [WebKit smoke scenarios](../integration-tests/tests/webkit/workspace-smoke.test.ts), not browser emulation as device evidence.

### 3. Add a credential-free device gate in GitHub

Extend `.github/workflows/native-app.yml` and its path filters to cover the new root `codemagic.yaml` and release inputs. Preserve simulator packaging. Add a separate, clean ARM64 `ios-device` job with no signing group or upload step. Both `scaffold.test.js` and `platform-gates.test.js` currently require every job to upload a preview. Keep that requirement for packaging jobs and explicitly assert **no** upload and **no** signing for `ios-device`.

Use GitHub's [`xcode-27` runner](https://github.com/actions/runner-images/blob/main/images/macos/xcode-27-arm64-Readme.md) with `DEVELOPER_DIR=/Applications/Xcode_27.2.app/Contents/Developer` and the [Codemagic 27.2 image](https://docs.codemagic.io/specs-macos/xcode-27-2/) for signed builds. Check `xcodebuild -version` and `xcrun --sdk iphoneos --show-sdk-version` before building. Require a device SDK major of at least 27 both there and in the built app's `DTSDKName` (`iphoneos`, not `iphonesimulator`). This is a project pin, not a change to the minimum iOS version. Recheck [Apple's upload requirements](https://developer.apple.com/news/upcoming-requirements/) at release time.

Share the following preparation between clean macOS jobs. Use pinned Bun 1.4.3, [Rust 1.99.1](../rust-toolchain.toml), XcodeGen and libimobiledevice. Install the simulator target as well in the simulator job. From the repository root:

```bash
set -euo pipefail
export CARGO_BUILD_JOBS=1
rustup target add aarch64-apple-ios
bun install --frozen-lockfile
bun run release:check
bun run --cwd native build
bun run --cwd native test
bun run --cwd native test:host
bun run --cwd native tauri ios init --ci --skip-targets-install
```

GitHub device job only: `bun run --cwd native tauri ios build --ci --target aarch64 --no-sign --archive-only`. Require exactly one `native/src-tauri/gen/apple/build/*.xcarchive` with one Garcon application. Validate identifier, root marketing version, deployment target, device family, SDK and arm64 Mach-O platform `IOS`, not `IOSSIMULATOR`. Keep the separate [simulator checks](scripts/ios-app.js) strict. Test the proposed device validator against synthetic metadata, including swapped platforms and stale archives.

### 4. Provision Garcon, once

The release owner completes these steps before enabling a signed run. Nothing in the repository establishes that these accounts or resources are ready.

1. Confirm paid Apple Developer membership, agreements and intended team. Register the explicit ID `com.garconcloud.app`, create its iOS App Store Connect record and record its numeric Apple ID. Configure **Internal Testers** with automatic distribution. Enable only implemented capabilities.
2. Connect Garcon as its own Codemagic app using repository YAML. Restrict signed builds to trusted operators and reviewed `main` sources at the service level. A branch check inside mutable YAML alone is not a trust boundary. Keep untrusted PRs and forks away from signing inputs.
3. Configure an app-scoped encrypted group `garcon_ios_signing`: `APP_STORE_CONNECT_PRIVATE_KEY`, `APP_STORE_CONNECT_KEY_IDENTIFIER`, `APP_STORE_CONNECT_ISSUER_ID`, `CERTIFICATE_PRIVATE_KEY`. The App Store Connect API key and persistent distribution signing key are different. Authorize and back them up separately. Set the verified `APPLE_DEVELOPMENT_TEAM` for Tauri. Do not copy another app's signing group, IDs, provisioning files or account access.

### 5. Sign and upload from Codemagic

Add one root `codemagic.yaml` workflow. Use `mac_mini_m2`, Xcode `'27.2'`, a 60-minute initial limit and no automatic triggers. Keep the working directory at repository root. Use tracked scripts under `native/scripts/` for preparation, archive/export and verification. The intended workflow contract is:

```yaml
workflows:
  ios-testflight:
    name: Garcon iOS - Internal TestFlight
    instance_type: mac_mini_m2
    max_build_duration: 60
    environment:
      xcode: '27.2'
      groups: [garcon_ios_signing]
      vars:
        BUNDLE_ID: com.garconcloud.app
        CARGO_BUILD_JOBS: '1'
    scripts:
      - name: Verify approved checkout and release inputs
        script: bash native/scripts/ios-preflight.sh
      - name: Install pinned tools, validate and generate the Apple project
        script: bash native/scripts/ios-prepare.sh
      - name: Sign, archive and export
        script: bash native/scripts/ios-archive.sh
      - name: Verify and stage the sole upload candidate
        script: bun native/scripts/verify-ios-release.ts
    artifacts:
      - $CM_BUILD_DIR/native/artifacts/ios-release/*.ipa
      - $CM_BUILD_DIR/native/artifacts/ios-release/*.dSYM.zip
      - $CM_BUILD_DIR/native/artifacts/ios-release/receipt.json
    publishing:
      app_store_connect:
        api_key: $APP_STORE_CONNECT_PRIVATE_KEY
        key_id: $APP_STORE_CONNECT_KEY_IDENTIFIER
        issuer_id: $APP_STORE_CONNECT_ISSUER_ID
        submit_to_testflight: false
        submit_to_app_store: false
```

**Preflight.** Require `CM_BRANCH=main` and equality of `git rev-parse HEAD`, [`CM_COMMIT`](https://docs.codemagic.io/yaml-basic-configuration/environment-variables/) and the operator-supplied full `APPROVED_SHA` from the green GitHub run. If path filters skipped Native App, dispatch it on that same SHA before clearance. Require all signing inputs, expected team and a positive, unused `PROJECT_BUILD_NUMBER` above prior uploads. Compare the Codemagic project counter with actual Apple uploads before dispatch. Serialize signed builds. A branch name alone does not identify the approved commit.

**Signing.** Generate the Tauri project first. In Bash with `set -euo pipefail` and `nullglob`, require exactly one generated project and one new archive. Use [Codemagic CLI signing](https://docs.codemagic.io/yaml-code-signing/alternative-code-signing-methods/), not a second signing configuration in Tauri:

```bash
set -euo pipefail
shopt -s nullglob
projects=(native/src-tauri/gen/apple/*.xcodeproj)
test "${#projects[@]}" -eq 1
keychain initialize
app-store-connect fetch-signing-files "$BUNDLE_ID" \
  --platform UNIVERSAL --type IOS_APP_STORE --strict-match-identifier --create
keychain add-certificates
options="$HOME/export_options.plist"
xcode-project use-profiles --project "${projects[0]}" \
  --export-options-plist "$options" \
  --custom-export-options='{"manageAppVersionAndBuildNumber":false}'
config=$(printf '{"bundle":{"iOS":{"bundleVersion":"%s"}}}' "$PROJECT_BUILD_NUMBER")
bun run --cwd native tauri ios build --ci --target aarch64 --archive-only --config "$config"
archives=(native/src-tauri/gen/apple/build/*.xcarchive)
test "${#archives[@]}" -eq 1
xcodebuild -exportArchive -archivePath "${archives[0]}" \
  -exportOptionsPlist "$options" -exportPath "$CM_BUILD_DIR/native/artifacts/ios-export"
```

Keep the marketing version from [root package.json](../package.json). The pinned CLI [appends `--build-number`](https://github.com/tauri-apps/tauri/blob/993038c49185307dfc895ab7657d77ca0d5ed7c7/crates/tauri-cli/src/mobile/ios/build.rs#L426-L435); use [`bundle.iOS.bundleVersion`](https://github.com/tauri-apps/tauri/blob/993038c49185307dfc895ab7657d77ca0d5ed7c7/crates/tauri-cli/src/mobile/ios/mod.rs#L132-L164) instead. [Archive-only](https://github.com/tauri-apps/tauri/blob/993038c49185307dfc895ab7657d77ca0d5ed7c7/crates/tauri-cli/src/mobile/ios/build.rs#L457-L475) keeps Tauri's Rust build integration but gives Xcode the [Codemagic-generated export options](https://github.com/codemagic-ci-cd/cli-tools/blob/1b6ebaccb436189c88a88b9832bc2752dd6afe21/src/codemagic/tools/xcode_project.py#L103-L166). Require App Store distribution, local export rather than direct upload, matching team/profile and no automatic renumbering. Do not pass `--no-sign` or enable a competing Tauri signing environment in this job.

**Verify before publishing.** In a clean staging directory, require exactly one exported IPA. Inspect both the archive and unpacked `Payload/Garcon.app`: run `codesign --verify --deep --strict`, apply the device checks from step 3 and verify build number, team, signed application identifier, profile expiry and distribution entitlements. Reject debug signing, device lists, enterprise profiles and internal-only exports. Match application and dSYM UUIDs. Stage only verified IPA, zipped symbols and a receipt with SHA, version/build, tool versions and SHA-256 hashes. Never log credentials, provisioning contents, private URLs or user data.

**Gate:** test YAML and scripts in `native/tests/ios-release.test.js` (included by the current test glob). Fail on a wrong SHA, missing inputs, nonnumeric counter, ambiguous output, signature/identity mismatch or absent IPA. Assert absolute artifact paths, no automatic triggers and both submission flags false. Verify the first actual archive/export on a cloud Mac; the template above is a plan, not evidence of a signed run.

### 6. Deliver to internal TestFlight

Before the first upload, review distribution rights under the [license](../LICENSE), required-reason APIs and third-party SDKs. Package applicable privacy manifests, verify their presence in the IPA and prepare accurate encryption/export answers. Do not assume the simulator preview meets Apple's upload rules.

Start one build from Codemagic only after explicit upload clearance. A start authorizes upload; there is no intervening hold. [Codemagic publishing](https://docs.codemagic.io/yaml-publishing/app-store-connect/) uploads the IPA even with both submission flags false. These flags withhold external Beta App Review and App Store submission. Use a normal App Store export, **not** [TestFlight Internal Only](https://developer.apple.com/help/app-store-connect/test-a-beta-version/add-internal-testers/), so the tested binary can later be promoted.

1. Verify checkout SHA, artifact gathering, successful Publishing and delivery ID. A green archive alone is insufficient. Retain the IPA, symbols, checksums and private receipt with GitHub, Codemagic and Apple build IDs.
2. Match the exact app/version/build in App Store Connect. Require `processingState=VALID`, not expired, `internalBuildState=IN_BETA_TESTING`, actual Internal Testers group membership and build-specific **What to Test**. Resolve export compliance or processing issues before retrying. Never infer an install from group membership.
3. Test the exact build on physical iPhone and iPad: fresh install and next-build upgrade, safe areas, keyboard, rotation, [touch scrolling](../web/src/lib/virt/DESIGN.md#L2403), streaming and draft restoration, background/lock, Wi-Fi and VPN changes, HTTP/WS and HTTPS/WSS, logout, attachments, clipboard and external links. Record device, OS, build and pass/fail without transcript data.

### 7. Promote the tested build to the App Store

Before public submission, review [Apple's guidelines](https://developer.apple.com/app-store/review/guidelines/) on minimum functionality, remote code, accounts and third-party AI data sharing. Provide a working reviewer deployment with synthetic content, privacy policy, data disclosures, age rating, support URL, screenshots and a justification for [WebView HTTP access](src-tauri/Info.plist). Do not assume a WebView wrapper will pass review. Native sharing and APNs are separate features, not part of the first upload.

With separate approval, select the tested build in App Store Connect, submit for review and choose manual release. Do not rebuild on promotion: a changed binary or marketing version goes through TestFlight again. External testing also requires a separate decision. Update [native instructions](README.md), [platform status](PLATFORM_READINESS.md) and [release docs](../docs/releases.md) as each gate actually passes.

**Recovery:** on a timeout or ambiguous upload, reconcile the existing build IDs with Apple before restarting. Stop distribution of a bad beta, preserve the last known good build and ship a reviewed correction with a higher build number. An App Store rollback requires a new approved version. Do not revoke shared certificates, change paid plans or widen account access as a recovery step.
