## Script approvals for scheduled prompts

A workflow prompt scheduled for an existing chat may need approval again
after the upgrade if the chat had a Script rule set to Ask. Garcon checks
the saved permissions before delivery. If it reports that the approved
permissions changed, review the target and schedule the prompt again.

## Replacing XML preambles

Garcon no longer ships the six original `Garcon:` XML preambles, so new
workspaces do not receive them. Existing copies stay unchanged as custom text
preambles and can be deleted by the user. An unedited copy that a Canary build
already marked **Built in** shows an error and is no longer applied; delete it
and select its replacement in the chats and scheduled prompts that used it.

Use `Script: all calls` for chat identity, `Script: garcon-message` for
inter-chat messages, `Script: garcon-task` for delegated agents,
`Script: garcon-schedule` for scheduled prompts, `Script: garcon-ticket`
for tickets and `Script: garcon-captain` for Captain.

## Preamble backups and rollback

On first start Garcon keeps the original catalog as `preambles.v1.json` or
`preambles.v2.json`, then converts it to version 3. If a backup or body file
already exists with different contents, Garcon starts with the old list
read-only and shows the reason. Keep both copies and resolve the conflict
before restarting.

Back up `preambles.json` and the entire `preambles/` folder together.
Older versions cannot read version 3. To roll back, stop Garcon and copy
the saved original over `preambles.json` before starting the older version.
This loses changes made since conversion. If you edit preambles in the older
version, stop Garcon and move the `preambles/` folder and `preambles.v2.json`
(or `preambles.v1.json`) to a safe place before upgrading again.

## Upgrading from the Bun server

Garcon now ships a Rust controller, executor and CLI. Back up your workspace
before upgrading. If your workspace predates format 10, open it with
[Garcon 0.4.2](https://github.com/cfal/garcon/releases/tag/v0.4.2) first.
Open any chats with unimported carryover history in 0.4.2 as well. The Rust
server cannot import those segments. Upgrade controllers and remote executors
together and update launch commands to use the new binaries.

## Canvas Drafts Before A Future Upgrade

This release does not change Canvas draft recovery. Before a future upgrade that introduces viewer-scoped recovery, return to the original signed-in tab, open Canvas, and resolve any unsaved work there. Save the edits or save a copy, then verify that the result is saved before upgrading. Older drafts stored only in the tab will not be imported by viewer-scoped recovery. Saved canvases are unaffected.

## Downloads And Qualification

Linux x86-64 downloads include the full `garcon-` bundle (`garcon-controller`, `garcon-executor`, `garcon-cli`, and the web app, with `SHA256SUMS`), smoke-tested without Bun on PATH, and a standalone `garcon-executor-` archive with its checksum. Both ship as static glibc and musl builds. Prefer glibc on glibc systems and musl on Alpine. Extract the bundle and run `bin/garcon-controller`, which runs the bundled `garcon-executor` as its Local executor; Bun and Node are not needed. Windows downloads return with the native Windows build.

Apple Silicon Macs can use `install.sh` to install the `darwin-arm64` server bundle. A separate executor archive is also available. The binaries use macOS system libraries and ad hoc signing. They have no Developer ID signature or notarization, so Gatekeeper may block browser downloads.

The release has 14 assets, including five native previews. All `garcon-native-preview-*` downloads are engineering previews, not signed production distributions. Each ZIP contains the original package(s), `distribution-<target>.json` with qualification blockers, and LICENSE. Desktop packages are unsigned; macOS packages are not notarized and can be blocked by Gatekeeper. Android debug APKs stay in CI. iOS is a Swift simulator archive matching its builder architecture, not a device IPA.

Extract archives before use. AppImages require executable permission (`chmod +x`). Verify downloaded bytes using `SHA256SUMS` and GitHub artifact attestations. Provenance verifies build origin, not signing, reproducibility, or native workflow qualification. See `docs/releases.md` and `native/PLATFORM_READINESS.md` in the included source archive.

Docker version tags are promoted by a separate workflow after human publication, only after both amd64 and arm64 runtime smokes pass. Wait for that workflow before pulling the new exact version tag. Pin deployments to the reported image digest.
