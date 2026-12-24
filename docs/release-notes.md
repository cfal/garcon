## Upgrading from the Bun server

Garcon now ships a Rust controller, executor and CLI. Back up your workspace
before upgrading. If your workspace predates format 10, open it with
[Garcon 0.4.2](https://github.com/cfal/garcon/releases/tag/v0.4.2) first.
Open any chats with unimported carryover history in 0.4.2 as well. The Rust
server cannot import those segments. Upgrade controllers and remote executors
together and update launch commands to use the new binaries.

## Upgrading from v0.5.1 or earlier

Limits saved by v0.5.1 or earlier use an older format and are replaced with
**Privileged** Script access for every chat and executor. This covers scripts
or agent commands switched off, executor read limits, chat **Off** or
**Custom** choices and launch limits on delegated, scheduled or workflow
chats. Only turn rules and launch restrictions saved in the current format
still apply. Set limits again before you resume chats from v0.5.1 or earlier.

CLI access granted to executors never widens. Rules and scope inherited from
workspace CLI defaults become **Deny** and **This executor only**, so set
**CLI rules** and **Where can the CLI work?** again. Executor administration
with every CLI action denied stops working until an action is allowed. The
former agent command and ticket switches no longer block ticket changes made
with `--from-chat`.

To narrow access again, open **Script permissions** in the composer for a chat
and choose **Off**, **Read-only**, **Standard** or **Custom**.
**Settings > Server > Executors** lists Local and remote executors. Open
**Permissions** on a row, narrow **Script rules** and select **Save**.
**Defaults** there covers executors added later and leaves existing ones
unchanged. Its CLI rules reset to **Off**.

## Canvas Drafts Before A Future Upgrade

This release does not change Canvas draft recovery. Before a future upgrade that introduces viewer-scoped recovery, return to the original signed-in tab, open Canvas, and resolve any unsaved work there. Save the edits or save a copy, then verify that the result is saved before upgrading. Older drafts stored only in the tab will not be imported by viewer-scoped recovery. Saved canvases are unaffected.

## Downloads And Qualification

Linux x86-64 downloads include the full `garcon-` bundle (`garcon-controller`, `garcon-executor`, `garcon-cli`, and the web app, with `SHA256SUMS`), smoke-tested without Bun on PATH, and a standalone `garcon-executor-` archive with its checksum. Both ship as static glibc and musl builds. Prefer glibc on glibc systems and musl on Alpine. Extract the bundle and run `bin/garcon-controller`, which runs the bundled `garcon-executor` as its Local executor; Bun and Node are not needed. Windows downloads return with the native Windows build.

Apple Silicon Macs can use `install.sh` to install the `darwin-arm64` server bundle. A separate executor archive is also available. The binaries use macOS system libraries and ad hoc signing. They have no Developer ID signature or notarization, so Gatekeeper may block browser downloads.

All `garcon-native-preview-*` downloads are engineering previews, not signed production distributions. Each ZIP contains the original package(s), `distribution-<target>.json` with qualification blockers, and LICENSE. Desktop packages are unsigned; macOS packages are not notarized and can be blocked by Gatekeeper. Android is a build-only universal debug APK with connections disabled and an ephemeral signing key, not a stable upgrade channel. iOS is a simulator archive matching its builder architecture, not a device IPA.

Extract archives before use. AppImages require executable permission (`chmod +x`). Verify downloaded bytes using `SHA256SUMS` and GitHub artifact attestations. Provenance verifies build origin, not signing, reproducibility, or native workflow qualification. See `docs/releases.md` and `native/PLATFORM_READINESS.md` in the included source archive.

Docker version tags are promoted by a separate workflow after human publication, only after both amd64 and arm64 runtime smokes pass. Wait for that workflow before pulling the new exact version tag. Pin deployments to the reported image digest.
