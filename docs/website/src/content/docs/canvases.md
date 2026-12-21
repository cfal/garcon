---
title: "Chat Canvas"
description: "Arrange chats, named boxes and labelled connections on saved canvases, independently of automatic lineage and agent execution."
---

Canvas is a durable visual arrangement of live chats. Use it to group research, implementation, review and release work without changing the chats themselves.

[![Canvas with chats grouped into Discovery, Implementation and Validation](../../../../../screenshots/readme-chat-canvas-dark.png)](/screenshots/readme-chat-canvas-dark.png)

## Build a canvas

1. Open **Canvas** from a workspace window's add menu.
2. Create a named canvas or select an existing one.
3. Add chats and arrange their cards.
4. Add named boxes for workstreams or phases.
5. Connect related items and label the connections where the relationship needs explanation.

Use Fit canvas and zoom controls to navigate. Search within the canvas to locate a chat. The list view provides a more compact way to scan the same grouped work, particularly on mobile.

[![Discovery chats in the mobile Canvas List view](../../../../../screenshots/readme-mobile-canvas-light.png)](/screenshots/readme-mobile-canvas-light.png)

## Keep the distinction clear

Canvas positions, boxes and connections are organization data, not an execution graph. Connecting two chats does not send a message, start an agent or make one wait for another. Use [skills and commands](/skills/) for actual coordination.

Likewise, grouping a chat into an Implementation box does not assign a ticket or change a Chat Board column. Those views have their own explicit state.

## Save and recover

Canvas edits are saved as a versioned document. Check the saved state before closing after a connectivity problem. If another browser changes the same canvas, resolve the conflict rather than assuming your older layout overwrote the newer one.

Rename for clarity or save a copy when making a different view of the same project. Removing a chat card from a canvas removes its placement, not the underlying chat. Deleting a canvas does not mean its agents were stopped.

Use [Chat Map](/chat-map/) for automatic lineage and [Chat Boards](/boards/) for tag-based flow. They complement Canvas rather than replace it.
