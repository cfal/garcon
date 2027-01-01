# Releases

The stable release flow follows Shoes: a committed version bump, an external version tag,
CI-built draft, human publication, then Docker promotion. CI never bumps versions,
creates tags, or publishes the draft. Numeric `MAJOR.MINOR.PATCH` versions only;
native prerelease package versions have not been qualified.

```mermaid
flowchart LR
  Tag[Version tag] --> Version[Version gate]
  Version --> Web[Build web app once]
  Web --> Glibc[Static glibc binaries]
  Web --> Musl[Static musl binaries]
  Web --> Darwin[Apple Silicon binaries]
  Version --> Native[Native platform gates/builds]
  Glibc --> Assets[Verify and package same-run artifacts]
  Musl --> Assets
  Darwin --> Assets
  Native --> Assets
  Assets --> Install[Install and start on Apple Silicon]
  Install --> Draft[Checksums, attestations, draft]
  Draft --> Human[Human publication]
  Human --> Docker[Resolve source, reuse/build commit image]
  Docker --> Smoke[Native amd64 and arm64 smokes]
  Smoke --> Aliases[Exact version and eligible latest]
```

## Prepare And Rehearse

1. Update root `package.json`, `native/package.json`, the native Cargo package
   version, and the `[workspace.package]` version in `Cargo.toml` together; every
   workspace crate inherits the last. Regenerate `bun.lock` with
   `bun install --lockfile-only`, the local `garcon-native` Cargo lock entry with
   `cargo update --manifest-path native/src-tauri/Cargo.toml -p garcon-native`,
   and the workspace Cargo lock entries with `cargo update --workspace`.
   Leave unrelated dependency versions untouched. Tauri continues reading
   `../../package.json`.
2. Run `bun run release:check`, frozen installs, `bun run check`, and
   `bun run test`. Review and merge the preparation PR. Require green main CI,
   including integration/browser workflows, before tagging. The release job
   repeats server/CLI/web checks and all native gates, but does not query or
   duplicate every independent integration workflow.

   Release assembly tests require `git`, `zip`, `unzip`, `tar`, and `sha256sum`,
   provided by the Ubuntu CI runners.
3. Optionally dispatch **Build Executable** against the preparation branch.
   This builds and assembles the full `release-candidate` CI artifact without
   publishing or attesting a release. No signing secrets are used. This is the
   safe hosted-platform rehearsal before tagging.
4. Once the merged source is green, create an annotated tag on that exact commit:

   ```bash
   git tag -a v0.4.0 <full-green-main-commit-sha> -m 'Release v0.4.0'
   git push origin v0.4.0
   ```

   The workflow files must be merged before the tag: GitHub uses the tagged
   revision's workflow definitions. Never move or reuse a published version tag.

## Inventory And Verification

The Cargo workspace and packaging commands use the repository root.
Packaging stages artifacts under `dist/`. Build Executable shares one web build
across the selected parallel Cargo jobs. Each builds all three binaries once and
stages the standalone executor from the same build. Linux jobs verify static
ELF linkage. The macOS job verifies arm64 Mach-O binaries, code signatures
and system library dependencies. A second Apple Silicon job runs the installer
against the assembled stable or Canary downloads, then exercises the CLI,
web app, managed Local executor and standalone executor. Pull requests skip
this second job. To run it before merging, dispatch **Build Executable** on the
branch.

Every pull request validates the version and plans work against the tested merge.
Integration Tests builds the production app for web changes. Build Executable
builds its own copy only when a distribution needs it.
Ordinary Rust changes run both Linux builds and the separate macOS smoke test.
macOS-specific Rust, packaging and unclassified changes also build the Apple
Silicon distribution. The required `build-exe` check verifies that selected builds
succeeded and excluded builds were skipped. The `full-ci` label requests all
planned checks on the next push or when you close and reopen the pull request.
Adding the label alone does not start a run.

On branch pushes and pull requests selected for Linux distribution, the
distribution suite downloads the glibc bundle and musl executor from that run.
It compiles only the IPC and evaluator test probes. The separate Rust Parity
workflow keeps its workspace tests and release-profile builds.

GitHub cancels a macOS job that waits about 15 minutes without getting a runner.
**Rerun Unassigned Jobs** reruns such jobs, up to 20 attempts per run, while the
commit is still current. It leaves runs with any other failure alone.

The draft contains 14 assets. Both Linux x86-64 downloads are built for
`glibc` and `musl`. Prefer glibc on glibc hosts. Use musl on Alpine. Both
variants link statically. Both the full bundle and the standalone executor
include `bundle-manifest.json` with the version, tag, repository, source commit,
artifact kind and libc. Hosts configured with external glibc NSS modules
may still need matching shared libraries for hostname and account lookups.

- `garcon-v<version>-linux-x86_64-<libc>.tar.gz`: the native Linux x64 server bundle,
  with `bin/garcon-controller`, `bin/garcon-executor`, `bin/garcon-cli`,
  the web app in `bin/garcon-web.tar`, a `SHA256SUMS` covering every bundle file, and
  LICENSE. Run `bin/garcon-controller` from the extracted folder; it runs the
  bundled `garcon-executor` as its Local executor and needs no Bun or Node. The bundle is smoke-tested with Bun absent from PATH.
- `garcon-executor-v<version>-linux-x86_64-<libc>.tar.gz`: the statically linked
  Linux x64 executor with its `.sha256` file and LICENSE.
- `garcon-v<version>-darwin-arm64.tar.gz` and
  `garcon-executor-v<version>-darwin-arm64.tar.gz` provide the same two
  layouts on Apple Silicon. Their manifests record `aarch64-apple-darwin`
  and dynamic linkage to macOS system libraries. The standalone binary is
  `garcon-executor-darwin-arm64`.
- Windows server downloads return with the native Windows build.
- Five `garcon-native-preview-v<version>-<platform>.zip` files: Linux x64
  (`.deb` and AppImage), Windows x64 (NSIS), macOS arm64 and x64 (DMG),
  and Swift iOS simulator (original `.app.zip`). Each
  retains its original distribution manifest and LICENSE. iOS is not universal
  or device-installable. There is no AAB, device IPA, or Windows standalone CLI.
- `garcon-v<version>-source.tar.gz`, archived from the captured commit including
  tracked lockfiles, scripts, and license, not from a dirty working directory.
- `release-manifest.json`, recording source repository, commit, version, tag,
  payload sizes/hashes, and preview target identities.
- `SHA256SUMS`, covering the other 13 assets after final packaging.

All 14 final files receive GitHub build provenance attestations. GitHub
stores the attestations separately. Download all assets into
an empty directory and verify:

```bash
gh release download v0.4.0 --repo cfal/garcon --dir ./garcon-v0.4.0
cd garcon-v0.4.0
sha256sum --check --strict SHA256SUMS
for asset in *; do gh attestation verify "$asset" --repo cfal/garcon; done
```

Native status remains [preview-only](../native/PLATFORM_READINESS.md).
`distribution release` still refuses every target. Extraction is required before
installation; restore AppImage executable permission with `chmod +x`. Unsigned
desktop packages can be blocked by OS security policy. Android debug
APKs stay in CI. Operators build and sign the standalone Kotlin APK and AAB
with Gradle and [the Android release script](../native/ANDROID_RELEASE_PLAN.md).
iOS includes Swift unit tests and launcher interactions on iPhone and iPad,
unsigned device archive verification, and upgrade/rollback coverage. Checksums
and provenance do not confer signing,
notarization, reproducibility, or real-device/workflow qualification.

## Publish And Recover

Review generated notes, every preview warning, the source identity, and all CI
results. Publish the draft manually through GitHub or an authenticated human
`gh release edit v0.4.0 --draft=false`. A workflow using its own `GITHUB_TOKEN`
must not be relied on to trigger downstream release workflows.

Wait for **Publish Docker Image**. It verifies the current release and live tag
against `release-manifest.json`, preserves the selected commit image, runs both
architecture smokes, and assigns the exact version alias. A different existing
version digest fails closed; a matching one is a no-op. Only GitHub's current
latest non-prerelease release advances `latest`. Published download assets are
never modified to add Docker metadata; use the workflow summary for the digest.
See [Docker tags and deployment](docker.md).

The publisher deliberately refuses **any** existing release, draft or published.
Failed builds can be rerun normally before a draft exists. If upload fails after
creating a draft, inspect and explicitly delete only that unpublished draft before
rerunning the publisher; it never silently replaces reviewed notes or assets.
Never delete a published release to retry. A moved/deleted tag, API failure, or
source mismatch blocks publication/promotion.

Do not publish while the workflow is still uploading. Release-state checks and
asset uploads are not atomic. Configure a repository tag ruleset blocking `v*`
updates/deletions and immutable published releases where available. These are
repository settings, not protections this workflow can enforce. Docker aliases
are likewise immutable only by workflow policy; use digest-pinned deployments.

## Server installer

Run [install.sh](../install.sh) as the user who will run Garcon. The script
supports Linux x86-64 and macOS on Apple Silicon. It uses a POSIX shell,
curl, tar with gzip support and either sha256sum (Linux) or shasum (macOS).
No GitHub login is required.

To install or update to the latest stable release, run

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
```

To install or update to the rolling [Canary prerelease](#rolling-canary), run

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

The positional `canary` also works. Use `-h` or `--help` to print usage.

On Linux, the installer defaults to glibc unless `ldd --version` identifies
musl. To override detection, pass `glibc` or `musl` after the channel, for
example `sh -s -- stable musl` or `sh -s -- --canary glibc`.

On macOS, use a native arm64 terminal. The server binaries retain the
linker’s ad hoc signatures and have no Developer ID signature or notarization.
Gatekeeper may block archives downloaded in a browser. The server downloads
are separate from the desktop preview DMGs.

The installer reads the channel's `SHA256SUMS`,
selects exactly one full bundle for the platform and checks its SHA-256 before
extraction. Stable downloads use the version tag from the selected filename.
The pre-Rust releases lack these bundles. A missing build or a failed download
leaves the active version unchanged.

The installer links `garcon-controller`, `garcon-executor` and `garcon-cli` in
`~/.local/bin` through a single `~/.local/share/garcon/current` symlink. Add
`~/.local/bin` to your `PATH` if needed. Rerun the installer to switch all three
commands together. Restart running processes to use the new version.

Only switching to a different build triggers cleanup. The installer keeps the
newly active bundle and the one it replaced in `~/.local/share/garcon/versions`,
even when switching between stable and Canary. It also keeps older bundles
still in use so a running controller can find its web archive and Local executor.
After a process exits, its bundle becomes eligible for cleanup on the next
switch. Reinstalling the same build leaves all bundles in place.

Cleanup skips unrecognized directories. It requires a recognized local
filesystem and a reliable process listing. If either check fails, the installer
warns and keeps the bundles.

Only one installation can run at a time. If an interrupted install leaves
`~/.local/share/garcon/.install.lock`, confirm no installer is running before
removing the empty lock directory with `rmdir`. A hard interruption can also
leave a bundle in `versions/.retiring.*/bundle`. The installer leaves these
directories alone. Inspect them manually and remove them only after confirming
that no running process needs their files.

## Rolling Canary

Pushes to `cfal/garcon`'s `main` branch update the existing
[Canary prerelease](https://github.com/cfal/garcon/releases/tag/canary) after
both Linux builds, the macOS build, archive and installation smoke tests and
**Validate Linux Distribution** pass.
New pushes cancel superseded builds. Pull requests selected for both Linux and
Apple Silicon distributions verify the archives without publishing. A manual
**Build Executable** run with `canary` set to `dry-run` checks the archives and
prints the publication plan with read-only permissions.

The title `Canary (YYYY-MM-DD) at <hash8>` gives the UTC update date and first
eight characters of the commit. GitHub's original publication date stays fixed.
The notes give the exact timestamp, full commit and source run. Canary is
unstable. It never becomes GitHub's latest stable release.

- `garcon-v<version>-<hash8>-linux-x86_64-<libc>.tar.gz` contains the controller,
  managed Local executor, CLI and web archive.
- `garcon-executor-v<version>-<hash8>-linux-x86_64-<libc>.tar.gz` contains the
  remote executor and CLI.

On Apple Silicon the same archives use `darwin-arm64` in place of
`linux-x86_64-<libc>`. On Linux choose glibc or musl.
Each archive includes LICENSE, binary checksums and
`canary-manifest.json` with the version, full commit, role and target. The
controller and executor each launch their own [confined evaluator](cli.md#python-evaluator).
Read [SHA256SUMS](https://github.com/cfal/garcon/releases/download/canary/SHA256SUMS)
for the current filenames and hashes.

### Updating and recovering Canary

The serialized publisher requires an existing mutable prerelease and a
lightweight `canary` tag. It refuses drafts, unexpected assets, short-hash
collisions and non-fast-forward updates. It uploads the new archives alongside
the old ones and stages the new checksums under a commit-specific name. After
checking the uploaded sizes and digests, it advances the tag, switches
`SHA256SUMS`, edits the release in place and removes obsolete Canary assets.
The checksum switch takes two requests. If a download fails during an update,
fetch the checksum list again and retry.

If publication is interrupted, rerun the failed job with the same verified
artifacts or let the next successful main push finish the update. Matching
uploads are reused. Investigate conflicting bytes or unexpected assets before
retrying. Preserve the release and its tag.

## Opt-in Linux aarch64 executor verification

Dispatch Rust Windows Smoke with the smoke choice `linux-aarch64-musl`. On native ARM64 Linux with musl-tools and the Rust musl target, `cargo xtask dist aarch64-musl --executor-only` writes `dist/smoke-aarch64-musl.tar.gz`. It contains the static executor, its SHA-256 file and LICENSE. The smoke checks the ELF and checksum, probes isolated script evaluation through the executor and controller themselves, and connects the extracted executor to a native controller. Published downloads and installation are unchanged.

## Opt-in Windows x64 dist verification

Dispatch Rust Windows Smoke with the smoke choice `windows-x64-dist`. On native x64 MSVC with Git Bash, `cargo xtask dist windows-x64` consumes a prebuilt `garcon-web.tar` and stages the controller, executor and CLI in `dist/smoke-windows-x64/bin`. The workflow passes the absolute path of the running Git Bash to xtask. For a custom Git installation, set `GARCON_XTASK_BASH` to the absolute Windows path of its bash.exe. The default is `Git/bin/bash.exe` under Program Files. The workflow archives the directory with SHA256SUMS. It expands the ZIP into a fresh path containing a space and checks PE headers, checksums, a production web asset, isolated script evaluation through both hosts, managed Local, PTY lifecycle, workspace reopen and executor retirement. The ZIP is a verification artifact only. Release assembly continues to accept the existing server targets.
