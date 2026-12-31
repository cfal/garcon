---
title: "Files and editing"
description: "Browse and edit files on the selected executor with revision-aware saves, conflict handling and recoverable browser drafts."
---

The Files view browses the selected executor's filesystem inside its configured project boundary. A file on Local is not an uploaded browser file, and a remote path is not resolved on the controller.

## Browse and open

Open **Files** from the workspace add menu. Confirm the executor and directory, browse the tree and open a file in the editor. Text, Markdown and image views use the relevant viewer; placement preferences are in **Settings > App > Behavior**.

Use file search and editor navigation for larger repositories. Directory listings and reads are bounded; a large tree or binary is not guaranteed to load as an unlimited text document. File mentions in chat use the same executor-qualified project context.

To show a generated image in chat, ask the agent to save a PNG of up to 4 MiB as `example.png` in the chat’s project directory on its executor. Ask it to include this Markdown in its reply.

```markdown
![Example](example.png)
```

If the image is outside the accessible folder, ask for a copy in the project. A `sandbox:` link still uses the same folder limits.

## Edit safely

Save from the editor or use Cmd/Ctrl+S while the file view is focused. Garcon uses revision-aware saves to detect changes made since the file was read. If an agent or another tool changed the file, compare current content before overwriting it.

Keep concurrent edits in separate files or worktrees when possible. Multiple browser panes do not isolate writes to the same checkout. A failed save should leave your draft available for review rather than being treated as a successful write.

## Recovery and boundaries

Browser file-draft recovery is a convenience, not a repository backup. Check recovery warnings before closing a tab. After a disconnected save, refresh or compare the actual file before retrying; the write may already have completed.

If a folder cannot be opened, check the target executor, readiness, allowed project base, symlinks and account permissions. An explicit remote failure never triggers controller-local file access. If primary control works but file contents fail, inspect the executor's bulk connection.

Use [Git](/git/) to inspect the final patch and [terminals](/terminals/) for project checks. A configured project boundary limits Garcon file services; it is not process isolation for arbitrary agent commands.
