---
title: "Chat Map"
description: "Trace forks and handoffs in Chat Map and find delegated children with sidebar filters."
---

Chat Map shows how conversations are related. It answers "where did this work come from?" without requiring you to reconstruct a sequence of tabs or timestamps.

[![Release review with agent reports and Chat Map beside nested chats in the sidebar](../../../../../screenshots/readme-agent-coordination-dark.png)](/screenshots/readme-agent-coordination-dark.png)

## Open and navigate

Open **Chat Map** from a workspace window's add menu. Search for a chat, expand its descendants and select an entry to open the conversation. Use expand/collapse controls to focus on one workstream in a larger workspace.

Each connection follows a fork or handoff back to its recorded source chat. To find just the immediate forks and handoffs from one chat, use `source:<chat-id>` in [sidebar search](/search/).

## Create meaningful lineage

Fork a chat to explore an alternative or use a handoff to continue with prepared context. Either action creates a connection in Chat Map. Neither assigns a delegation parent by default.

For delegated work, use sidebar nesting or the `parent:<chat-id>` filter. A CLI start with `--parent` or a fresh [Garcon Script](/agent-commands/#delegated-work) `start_child_chat` assigns a parent without creating a map connection. Changing the parent with `set-parent` leaves the map unchanged.

A script launch with `start_child_chat(..., copy_history=True)` records both relationships. The sidebar shows the delegation parent and Chat Map shows a fork from the chat whose history was copied.

## Missing or archived context

Drafts are excluded. If the recorded source is unavailable, the map can show a missing source in its place. Try [search](/search/) to locate an archived conversation. A deleted source cannot be reopened.

Use a [Canvas](/canvases/) to draw your own connections without changing fork or handoff history.
