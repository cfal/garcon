---
title: "Tickets"
description: "Track durable work with ticket properties, comments, dependencies and history, then connect tickets to agent chats."
---

Tickets are durable workspace work records. Create them before choosing an agent, retain their history after a chat is deleted, and use them to coordinate work that outlives one conversation.

## Create and organize

Open **Tickets** from a window's add menu. Switch between list and board, and filter by project, status, priority, label, assignee or readiness. The detail pane keeps properties, comments, relationships and activity together.

Statuses are Open, In progress, In review and Closed. Closing asks for Done or Canceled. Priorities run from Urgent through High, Normal and Low. Board movement changes status only, not assignment; status menus provide a keyboard alternative to dragging.

Project is an editable grouping label, not a filesystem boundary. The suggested value comes from the owning executor's primary checkout or folder. Matching names intentionally group work across machines; use distinct labels when repositories with the same name are unrelated.

## Start a chat from a ticket

**New chat from ticket** opens the normal New Chat dialog with an editable prompt. **Create & open chat** saves the new ticket first, then opens that dialog. Choose the executor, directory/worktree, agent, model, permissions, prompts, and scripts before starting.

Opening or starting a chat does not assign the ticket or change status. Canceling New Chat leaves the ticket unchanged. With [Garcon Script](/garcon-script/), an assistant can call `tickets.read(ticket_id)` and pass the returned revision to `tickets.claim(ticket_id, expected_revision)`. Reading and writing have separate rules. If the revision changed, read again before deciding whether to claim.

Configure the prompt in **Settings > Server > Automation > Ticket chat prompt**. Supported variables are `{{ticket_id}}`, `{{ticket_title}}`, `{{ticket_project}}` and `{{ticket_description}}`. Only the ID is required. An empty template restores the default; ticket content is not recursively expanded.

## Ownership and dependencies

Claim assigns the requesting chat and advances Open work to In progress. Release clears that assignment. A claim records responsibility; it is not a mutual-exclusion lock against other changes.

Use a blocking relationship when one ticket must finish before another is ready. Related links are undirected; parent grouping alone does not block work. Ready means Open, unassigned and unblocked. Canceled blockers remain unresolved, so review downstream dependencies when canceling.

## Comments, history and recovery

Activity records attributed changes. Removing a comment preserves its earlier text in history; it is not redaction. **Open source** navigates to the originating command result when available, or to the chat with a notice when the precise row is missing.

Draft recovery is browser-tab storage, not a backup. After an uncertain save, use **Retry same request** to confirm the original operation; do not create a new mutation blindly. Conflicts retain your text for review against current values.

Tickets live in the controller workspace's `tickets.sqlite`. Back up a live database with SQLite's backup API or `VACUUM INTO`, not by copying only the main file during WAL writes. See [backup guidance](/backups/).
