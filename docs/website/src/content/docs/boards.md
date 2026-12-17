---
title: "Chat Boards"
description: "Create tag-based chat boards, configure matching columns and move conversations through a visible workflow in Garcon."
---

Chat Boards turn chat tags into a workflow view. Unlike Canvas, placement is derived from metadata. Unlike Tickets, the cards are conversations rather than independent work records.

[![Chats in Planned, Building, Review and Verified columns](../../../../../screenshots/readme-chat-board-light.png)](/screenshots/readme-chat-board-light.png)

## Configure columns

Open **Chat Board** from a workspace window's add menu. Create a board and add named columns. Each column matches all or any of its configured tags.

A simple board can use `backlog`, `implement`, `review` and `done` tags. Keep column rules distinct enough that readers can understand why a chat appears. The current limits are 50 boards and 20 columns per board.

## Move a chat

Moving a chat invokes a tag transition. Review the transition before confirming it, especially when a column matches several tags. Garcon removes the source column's relevant tags and applies the destination selection while retaining unrelated tags.

Choose **None** as the destination to remove source-column tags without applying a new column's tags. This is useful when a conversation no longer belongs in that workflow.

Moving a chat does not start a new turn, stop an active agent, change its executor or assign a ticket. Tags describe workflow state; they are not an execution lock.

## Keep the board useful

Name chats for the work they represent, not only the chosen agent. Archive completed conversations when they no longer need active attention. If a card appears unexpectedly, inspect its tags and the column's all/any rule before changing the board definition.

Use [Tickets](/tickets/) when work must exist before a chat starts, needs assignment/dependencies, or must retain history after chat deletion. Use [Canvas](/canvases/) for a manually arranged plan.
