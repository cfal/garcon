## Upgrading from the Bun server

Garcon now ships a Rust controller, executor and CLI. Back up your workspace
before upgrading. If your workspace predates format 10, open it with
[Garcon 0.4.2](https://github.com/cfal/garcon/releases/tag/v0.4.2) first.
Open any chats with unimported carryover history in 0.4.2 as well. The Rust
server cannot import those segments. Upgrade controllers and remote executors
together and update launch commands to use the new binaries.

## Upgrading from v0.5.1 or earlier

Check your Script permissions after the upgrade. Settings saved by v0.5.1 or
earlier use an older format, so Garcon resets them. Script can be off where it
was on before.

Local and the defaults for executors added later become **Off** if Script or
CLI settings were saved for the workspace. A remote executor becomes **Off**
if its own Script or CLI rules were saved. The older switch **Allow workspace
CLI access** on its own does not count, so check each remote executor.
Everything without saved settings uses **Privileged** Script rules. Script
scope is always **This executor only**.

To switch Script on again, open **Settings > Server > Executors**, open
**Permissions** on the Local row or a remote executor, choose a preset or
**Custom**, and select **Save**. **Defaults** covers executors added later and
leaves existing ones unchanged.

Chats set to **Off**, **Custom** or **Bypass** become **Off**. Chats on
**Global** keep following their executor. To change a chat, open **Script
permissions** in the composer. The old agent command switches are ignored.

Workflows and runs saved by v0.5.1 are not carried over. Keep the old
workspace and a copy of the Python sources, then create the workflows again
and start new runs. Garcon removes schedules whose saved workflow grants it
cannot read.

The upgrade grants no additional CLI rules. Workspace CLI defaults reset to
**Off** with every action denied and **This executor only**. A saved
**Global** executor choice becomes **Off**, and **Global** entries in a
**Custom** choice become **Deny**. A saved **Full** or **Off** choice stays as
saved. A saved **Custom** choice keeps its explicit rules and scope. An older
**Allow workspace CLI access** grant without saved CLI rules stays **Full**.
With **Direct access to other executors** and transcript access, the CLI can
now read a chat on another executor by its ID. Executor administration with
every CLI action denied stops working until an action is allowed. The former
agent command and ticket switches no longer block ticket changes made with
`--from-chat`.

## Canvas Drafts Before A Future Upgrade

This release does not change Canvas draft recovery. Before a future upgrade that introduces viewer-scoped recovery, return to the original signed-in tab, open Canvas, and resolve any unsaved work there. Save the edits or save a copy, then verify that the result is saved before upgrading. Older drafts stored only in the tab will not be imported by viewer-scoped recovery. Saved canvases are unaffected.

## Downloads And Qualification

Linux x86-64 downloads include the full `garcon-` bundle (`garcon-controller`, `garcon-executor`, `garcon-cli`, and the web app, with `SHA256SUMS`), smoke-tested without Bun on PATH, and a standalone `garcon-executor-` archive with its checksum. Both ship as static glibc and musl builds. Prefer glibc on glibc systems and musl on Alpine. Extract the bundle and run `bin/garcon-controller`, which runs the bundled `garcon-executor` as its Local executor; Bun and Node are not needed. Windows downloads return with the native Windows build.

Apple Silicon Macs can use `install.sh` to install the `darwin-arm64` server bundle. A separate executor archive is also available. The binaries use macOS system libraries and ad hoc signing. They have no Developer ID signature or notarization, so Gatekeeper may block browser downloads.

All `garcon-native-preview-*` downloads are engineering previews, not signed production distributions. Each ZIP contains the original package(s), `distribution-<target>.json` with qualification blockers, and LICENSE. Desktop packages are unsigned; macOS packages are not notarized and can be blocked by Gatekeeper. Android is a build-only universal debug APK with connections disabled and an ephemeral signing key, not a stable upgrade channel. iOS is a simulator archive matching its builder architecture, not a device IPA.

Extract archives before use. AppImages require executable permission (`chmod +x`). Verify downloaded bytes using `SHA256SUMS` and GitHub artifact attestations. Provenance verifies build origin, not signing, reproducibility, or native workflow qualification. See `docs/releases.md` and `native/PLATFORM_READINESS.md` in the included source archive.

Docker version tags are promoted by a separate workflow after human publication, only after both amd64 and arm64 runtime smokes pass. Wait for that workflow before pulling the new exact version tag. Pin deployments to the reported image digest.
