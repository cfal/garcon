# Android release

The tracked Gradle project in `native/android` uses JDK 25, Gradle 9.6.1,
AGP 9.3.1, platform `android-37.0` and Build Tools 37.0.0. Set `ANDROID_HOME`.
Version name follows the root package. Assign an increasing version code between
1 and 2100000000. The default for local and CI builds is 1.

## Qualification

Run the Android build commands in [README](README.md#android). CI runs JVM
tests, release lint, unsigned APK and AAB verification, API 35 instrumentation
and an R8 smoke test with a throwaway key and a local fixture. The fixture asks
for the chooser from an opened page and checks that its saved server is current.
Test reports and the debug preview are CI artifacts only. The smoke test
uninstalls the app.

Before merge, start the release APK signed with a disposable key on an API 24
emulator with its original WebView. Record a screenshot of “Update Android
System WebView”, check for no requests and no crash. Keep this evidence separate
from API 35 results. Before distribution, test LAN permission grant, denial and
Retry on Android 17, file selection, process death and same-key upgrades on
physical hardware. An ephemeral debug key cannot provide a stable update path.

## Operator signing

Start with a clean checkout and a private empty output directory outside the
repository. Supply these environment variables at runtime.

- `ANDROID_KEYSTORE_FILE` points to the stable private keystore.
- `ANDROID_KEY_ALIAS` selects the signing identity.
- `ANDROID_STORE_PASSWORD_FILE` points to a private single-line file. One
  trailing line ending is removed; additional blank lines are rejected.
- `ANDROID_SIGNING_CERT_SHA256` pins the public certificate as 64 hex digits.

Keep all signing files outside the checkout with owner-only access. Back up
the key securely. Signing variables are removed before invoking Gradle.
From the repository root, with approved inputs set, run

```sh
bun native/scripts/android-release.ts --sha "$APPROVED_SHA" --version-code "$VERSION_CODE" --output "$OUTPUT"
```

The operator script runs JVM tests and builds both release formats. It signs
with apksigner and jarsigner, checks final APK alignment and the single pinned
certificate on both formats, and verifies the bundle strictly with the signing
keystore. Verification requires the exact package and versions, target SDK 37,
production flags, disabled backup, complete data extraction rules, system-only
network trust, and only Internet, local network and AndroidX private receiver
permissions. The only permitted shared library is
`libandroidx.graphics.path.so` in a supported ABI directory. Each format
must also carry the app code and the bridge script: `classes.dex` and
`assets/bridge.js` in the APK, `base/dex/classes.dex` and
`base/assets/bridge.js` in the bundle.

Retain `Garcon-<version>-<code>.apk`, `Garcon-<version>-<code>.aab` and
`receipt.json` together. The receipt records the approved commit, versions,
signer fingerprint, file sizes and SHA-256 digests. The script performs no
store submission.
