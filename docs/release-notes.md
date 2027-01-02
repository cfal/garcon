## Script watch and turn lookup removed

Own scripts that call `watch_child_turns`, `watch_turns`, `get_child_turn` or
`get_turn` become unavailable until they are changed; chats go on without them.

## Agents can write snippets

Select **garcon-snippets** to ask an agent to write a text snippet or a
script snippet. The new `snippets` rule controls reading contents and saving
changes. Existing custom rule sets deny both until you enable them.
Standard asks before each save. Privileged saves immediately.

For text snippets, `list_preambles()` now returns `kind: "text"` instead of `"prompt"`.

The names `get_snippet`, `check_script`, `create_text_snippet`,
`create_script_snippet` and `update_snippet` are now reserved. A script
that defines one of these names appears as unavailable with the reason.
Rename the definition and its uses in **Snippets**.

## Snippets

Snippets and preambles are now one library, **Snippets**. It holds text snippets for reusable text and script snippets for Python code.
On the first start, snippets are imported
with their alias as the title, their default arguments preserved, and automatic
use switched off. `snippets.json` stays in place, and the previous
`preambles.json` and `preambles/` folder are kept as backups before conversion.

The new catalog is version 5, which older versions of Garcon cannot read. To go
back, stop Garcon and restore the saved `preambles.json`, the entire
`preambles/` folder, and `snippets.json` from before the update. Restoring loses
changes made after conversion. If a backup or body file already contains
different contents, Garcon keeps the old list read-only until you resolve the
conflict and restart.

Projects, agents and tags now control only automatic use; those automatic
filters do not limit picking a snippet by hand. Entries that were previously
skipped because of their project are removed once from the chats and scheduled
prompts that had them.
Agents allowed to read the library can now see former snippets as well as
earlier preamble entries.

An alias is optional and unique across the library. Built-in script snippets
receive a shipped alias only when it is free; a user entry keeps its name and
the script is found by title instead. If you clear an alias, it stays empty
after restarts and updates. Aliases work with `/s` in any case and with the
shared picker. `/snippet` is gone.

`garcon-cli list prompts` and `garcon-cli list scripts` replace `list
preambles`. `garcon-cli show <alias|uuid>` prints an entry. `--preamble` accepts
an alias or UUID, with an optional script group, and `--no-preamble` still
selects nothing. `/s` outside the app remains literal.

The six original `Garcon:` XML entries are no longer shipped. Existing copies
stay unchanged as custom text snippets and can be deleted. Use `All calls` for
chat identity and the `garcon-` scripts for messages, delegated tasks,
scheduled prompts, tickets, Captain, Amp specialists, managed teams and
workflows. XML commands and Python calls use the same Script rules.

Back up `preambles.json` and `preambles/` together before updating. Version 1
and 2 catalogs remain available as `preambles.v1.json` and `preambles.v2.json`;
version 3 moves forward in place. Move those older backups aside before a new
upgrade only if you edited them in the older version.


## Script approvals for scheduled prompts

A workflow prompt scheduled for an existing chat may need approval again
after the upgrade if the chat had a Script rule set to Ask. Garcon checks
the saved permissions before delivery. If it reports that the approved
permissions changed, review the target and schedule the prompt again.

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

The release has 14 assets, including five native previews. All `garcon-native-preview-*` downloads are engineering previews, not signed production distributions. Each ZIP contains the original package(s), `distribution-<target>.json` with qualification blockers, and LICENSE. Desktop packages are unsigned; macOS packages are not notarized and can be blocked by Gatekeeper. Android debug APKs stay in CI. The standalone Kotlin app connects through a guarded WebView. Operators produce signed APKs and app bundles separately with Gradle and the Android release script. iOS is a Swift simulator archive matching its builder architecture, not a device IPA.

Extract archives before use. AppImages require executable permission (`chmod +x`). Verify downloaded bytes using `SHA256SUMS` and GitHub artifact attestations. Provenance verifies build origin, not signing, reproducibility, or native workflow qualification. See `docs/releases.md` and `native/PLATFORM_READINESS.md` in the included source archive.

Docker version tags are promoted by a separate workflow after human publication, only after both amd64 and arm64 runtime smokes pass. Wait for that workflow before pulling the new exact version tag. Pin deployments to the reported image digest.
