---
title: "Chat Map"
description: "Follow fork, handoff and delegation relationships in Chat Map without confusing recorded lineage with an execution scheduler."
---

Chat Map shows how conversations are related. It answers "where did this work come from?" without requiring you to reconstruct a sequence of tabs or timestamps.

[![Release review with agent reports and Chat Map beside nested chats in the sidebar](../../../../../screenshots/readme-agent-coordination-dark.png)](/screenshots/readme-agent-coordination-dark.png)

## Open and navigate

Open **Chat Map** from a workspace window's add menu. Search for a chat, expand its descendants and select an entry to open the conversation. Use expand/collapse controls to focus on one workstream in a larger workspace.

Edges distinguish forks, handoffs and delegated children. Those relationships describe conversation provenance, not Git branches or dependency locks. A child can run independently of its parent, and a completed parent does not imply every descendant has finished.

## Create meaningful lineage

Fork an existing chat for an alternate investigation. Use a handoff for a continuation with prepared context. Start delegated CLI work with `--parent <chat-id>`, or use the [Garcon Script child launch](/agent-commands/#delegated-work), when you want a direct delegation edge.

CLI `--parent` records lineage only. It does not copy the parent's transcript or inherit its execution settings. For a script launch, check the selected target and whether the parent requested a history copy. Do not infer shared memory from a line on the map.

## Missing or archived context

The map is a view over available chats and their recorded parentage. A missing parent is not proof that a chat was originally independent. Deleted source conversations cannot be reopened even when their relationship remains meaningful in retained work.

Use [search](/search/) to find a title, tag, parent ID or transcript fragment. Use a [Canvas](/canvases/) when you want a manually arranged plan; Canvas links do not rewrite Chat Map's provenance.
