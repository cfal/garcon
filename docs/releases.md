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
  Version --> Native[Native platform gates/builds]
  Glibc --> Assets[Verify and package same-run artifacts]
  Musl --> Assets
  Native --> Assets
  Assets --> Draft[Checksums, attestations, draft]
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
across two parallel Cargo jobs. Each job builds all three binaries once, checks
their ELF headers, stages the standalone executor from the same build
and smoke-tests both layouts. On branch pushes and pull requests, the distribution
suite downloads the glibc bundle and musl executor from that run. It compiles
only the IPC and evaluator test probes. The separate Rust Parity workflow keeps its workspace
tests and release-profile builds.

The draft contains 13 assets. Both Linux x86-64 downloads are built for
`glibc` and `musl`. Prefer glibc on glibc hosts. Use musl on Alpine. Both
variants link statically. Hosts configured with external glibc NSS modules
may still need matching shared libraries for hostname and account lookups.

- `garcon-v<version>-linux-x86_64-<libc>.tar.gz`: the native Linux x64 server bundle,
  with `bin/garcon-controller`, `bin/garcon-executor`, `bin/garcon-cli`,
  the web app in `bin/garcon-web.tar`, a `SHA256SUMS` covering every bundle file, and
  LICENSE. Run `bin/garcon-controller` from the extracted folder; it runs the
  bundled `garcon-executor` as its Local executor and needs no Bun or Node. The bundle is smoke-tested with Bun absent from PATH.
- `garcon-executor-v<version>-linux-x86_64-<libc>.tar.gz`: the statically linked
  Linux x64 executor with its `.sha256` file and LICENSE.
- There is no Windows or macOS server download; Windows downloads return with
  the native Windows build.
- Six `garcon-native-preview-v<version>-<platform>.zip` files: Linux x64
  (`.deb` and AppImage), Windows x64 (NSIS), macOS arm64 and x64 (DMG), Android
  (universal build-only debug APK), and iOS simulator (original `.app.zip`). Each
  retains its original distribution manifest and LICENSE. iOS is not universal
  or device-installable. There is no AAB, device IPA, or Windows standalone CLI.
- `garcon-v<version>-source.tar.gz`, archived from the captured commit including
  tracked lockfiles, scripts, and license, not from a dirty working directory.
- `release-manifest.json`, recording source repository, commit, version, tag,
  payload sizes/hashes, and preview target identities.
- `SHA256SUMS`, covering the other 12 assets after final packaging.

All 13 final files receive GitHub build provenance attestations. Attestations
are stored by GitHub, not added as a fourteenth asset. Download all assets into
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
desktop packages can be blocked by OS security policy. Android keys are ephemeral,
connections are disabled, and upgrade continuity is not promised. iOS is simulator
launch/relaunch evidence only. Checksums and provenance do not confer signing,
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

## Linux installer

Run [install.sh](../install.sh) as the user who will run Garcon. The script
supports Linux x86-64 and needs a POSIX shell, curl, tar with gzip support,
sha256sum and standard Linux utilities. No GitHub login is required.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh -o install.sh
sh install.sh                 # Latest stable release
sh install.sh canary          # Daily prerelease
sh install.sh main            # Latest tested main build
sh install.sh stable musl     # Explicit libc, also accepts glibc
```

Choose one command after downloading the script. The default is glibc unless
`ldd --version` identifies musl. The installer reads the channel's `SHA256SUMS`,
selects exactly one full bundle for that libc and checks its SHA-256 before
extraction. Stable downloads use the version tag from the selected filename.
The pre-Rust releases lack these bundles. A missing build or a failed download
leaves the active version unchanged.

The installer links `garcon-controller`, `garcon-executor` and `garcon-cli` in
`~/.local/bin` through a single `~/.local/share/garcon/current` symlink. Add
`~/.local/bin` to your `PATH` if needed. Rerun the installer to switch all three
commands together. Restart running processes to use the new version. Older
bundles stay in `~/.local/share/garcon/versions` so running controllers can
still find their web archive and Local executor. Once stopped, unused versions
can be removed. Leave the directory pointed to by `current` in place.

## Rolling Canary

The [Canary prerelease](https://github.com/cfal/garcon/releases/tag/canary)
publishes the full bundle and the remote executor for each Linux x86-64
libc, normally once a day. It is unsigned and unstable, and is never GitHub's
latest release. Use `glibc` by default or `musl` on Alpine. The musl controller, executor and CLI
use jemalloc through `tikv-jemallocator`. The controller and executor each launch their own
[confined evaluator](cli.md#python-evaluator) with a separate memory ceiling.
Each archive includes `LICENSE`, `canary-manifest.json`, and `bin/garcon-cli`. Each binary has a checksum file at the archive root.

- `garcon-linux_x86_64-<hash8>-<libc>.tar.gz`: `bin/garcon-controller`,
  `bin/garcon-executor` for its managed Local executor, and `bin/garcon-web.tar`. Start
  it with `--without-local-executor` to run agents only on remote executors.
- `garcon-executor-linux_x86_64-<hash8>-<libc>.tar.gz`: `bin/garcon-executor` and
  its checksum sidecar. Use it on a remote executor host. The included CLI can
  access the controller through the worker's local gateway when enabled.

The tag stays `canary`, but the archive addresses change with the commit. The
[stable checksum URL](https://github.com/cfal/garcon/releases/download/canary/SHA256SUMS)
lists the four current archive names and their hashes. Download the archive for your
role and verify its hash against `SHA256SUMS` before extracting it. For a stable
install, use a versioned release.

A scheduled Build Executable run at 06:17 UTC builds main's head and publishes
it unless the canary already has that commit. A manual run with `canary` set to
`publish` does the same out of cycle. Pull requests build and verify the
archives without publishing them. Pushes to main leave the canary unchanged. The
notes give the built commit and the actual publication time, which can be later
than the schedule.

## Rolling main builds

The [main-build prerelease](https://github.com/cfal/garcon/releases/tag/main-build)
advances on pushes to `cfal/garcon`'s `main` branch after **Build Executable**
passes both Linux builds, archive smoke tests and **Validate Linux Distribution**.
It does not wait for unrelated workflows. A newer commit still building or a
failed build leaves the last successful download available. The job reuses the
same run's binaries and the canary archive format, with a separate
[`SHA256SUMS`](https://github.com/cfal/garcon/releases/download/main-build/SHA256SUMS).
Both rolling channels are unsigned prereleases.

## Publishing rolling builds

Each publication creates a draft release for the built commit, uploads and
verifies its assets, deletes the previous release, moves the tag, and publishes
the draft. The release date and target therefore match the build. Between
deletion and publication, normally a few seconds, downloads by tag fail.
Retry them. An interrupted publication leaves either the previous release or none,
never a partial one, and the next run publishes again because a missing release
or tag never counts as current. A run refuses to move the tag to a commit that
does not descend from the current tag. Every publication has a new release
ID, so link to the release by tag; watchers subscribed to releases are notified
of each one.

GitHub's documentation does not say whether a draft can be created while a
published release holds its tag. If creating the draft is refused for that
reason, the run stops with the previous canary untouched. The remedy is to
create the draft under a temporary staging tag name and set the `canary` tag
name when publishing it.

To rehearse publication, manually run Build Executable with `canary` set to
`dry-run`. A read-only job packs and extracts each archive on its own, runs the
role's smoke checks, and prints the plan without changing the tag or release.
The publisher rechecks the verified artifact's inventory and hashes without
extracting or executing it.

## Opt-in Linux aarch64 executor verification

Dispatch Rust Windows Smoke with the smoke choice `linux-aarch64-musl`. On native ARM64 Linux with musl-tools and the Rust musl target, `cargo xtask dist aarch64-musl --executor-only` writes `dist/smoke-aarch64-musl.tar.gz`. It contains the static executor, its SHA-256 file and LICENSE. The smoke checks the ELF and checksum, probes isolated script evaluation through the executor and controller themselves, and connects the extracted executor to a native controller. Published downloads and installation are unchanged.

## Opt-in Windows x64 dist verification

Dispatch Rust Windows Smoke with the smoke choice `windows-x64-dist`. On native x64 MSVC with Git Bash, `cargo xtask dist windows-x64` consumes a prebuilt `garcon-web.tar` and stages the controller, executor and CLI in `dist/smoke-windows-x64/bin`. The workflow passes the absolute path of the running Git Bash to xtask. For a custom Git installation, set `GARCON_XTASK_BASH` to the absolute Windows path of its bash.exe. The default is `Git/bin/bash.exe` under Program Files. The workflow archives the directory with SHA256SUMS. It expands the ZIP into a fresh path containing a space and checks PE headers, checksums, a production web asset, isolated script evaluation through both hosts, managed Local, PTY lifecycle, workspace reopen and executor retirement. The ZIP is a verification artifact only. Release assembly continues to accept the existing server targets.
