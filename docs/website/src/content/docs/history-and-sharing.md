---
title: "History, export and sharing"
description: "Reload native history, clear displayed messages, export private transcripts and manage revocable public share snapshots in Garcon."
---

The visible Garcon transcript, the agent's native history and an exported/shared snapshot are different records. Treat each according to its retention and disclosure rules.

## Reload native history

Manual Reload imports available native history for the current session. It is useful after uncertainty or a reconnect, but it does not recreate every Garcon-only presentation row or inherited fork context. Native availability depends on the integration and execution machine.

Do not Reload as a substitute for checking whether a mutation ran. Inspect the filesystem, Git state or external service as appropriate before retrying a lost request.

## Clear displayed history

In Shell and Notes chats only, the standalone, lowercase `/clear` action requires confirmation and an idle chat without pending input. It clears the current ledger view. **Clear before message**, also limited to Shell and Notes, retains the selected saved user message and everything after it.

Cleared rows disappear from future search, exports and ledger-derived handoff context. Existing shares, forks, downloaded exports and command side effects remain. Clearing is not an Undo for executed commands or secure erasure.

AI-agent chats do not support these clearing actions. Use native Reload to inspect available history, or [fork or hand off](/executors/handoffs/) to continue in another chat where supported.

## Export privately

Export Markdown for reading or XML for structured context exchange. CLI export reads the current retained ledger and supports exclusions for categories such as tool content:

```sh
garcon-cli --runtime controller export <chat-id>
garcon-cli --runtime controller export <chat-id> --help
```

Check the exported content before attaching it elsewhere. Tool output, prompts and explicit file context may contain credentials or proprietary code. A private export does not itself publish a share URL.

## Share a snapshot

Sharing creates or updates a persisted snapshot, not a live view into the chat. Opening the share dialog can create/update that snapshot. Review the content and audience before copying its link. Revoke the share when access is no longer intended.

Someone with the public URL can read the shared snapshot without your authenticated workspace access. Updating or deleting a local transcript does not recall copies already downloaded or shared elsewhere. Configure the controller's public URL correctly behind a reverse proxy.

## Archive or delete

Archive keeps a conversation available for later retrieval. Delete is distinct and removes the chat's retained workspace data. Ticket history persists independently; deleting a source chat removes the ability to open that chat from a ticket activity entry, not the ticket itself.
