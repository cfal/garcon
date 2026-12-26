---
title: "Workspace navigation"
description: "Arrange up to 25 desktop windows as space allows, navigate tabs and project surfaces, organize chats and use the workspace from a phone."
---

The workspace brings chats, files, Git and terminals into the same browser. Desktop windows organize views; they do not start separate controllers or isolate repository changes.

## Windows and tabs

Use a window's add menu to open chats, Files, Git, [pull requests](/pull-requests/), history, comparison, Chat Map, Canvas, Chat Board, Tickets, a [browser tab](/browser/) or a terminal. Open [Workflows](/workflows/) from the sidebar's **More actions** menu. Split beside an existing view and resize the partition to suit the task. Move tabs between windows when the work changes.

The desktop workspace supports up to 25 windows. Each split must leave both new windows at least 360 pixels wide and 240 pixels tall. If you cannot split a window, exit fullscreen and give the window more space.

Each window has its own active tab. A fullscreen window temporarily concentrates on one view without discarding the rest of the layout. Closing a view is not the same operation as deleting a chat or stopping an agent. Check running work in the sidebar before leaving it unattended.

For code review, open Git Workbench beside the chat. Use Chat Map to trace forks and handoffs, or follow delegated work in the sidebar. Avoid opening more windows than your screen can show comfortably.

[![Revision-aware caching chat with TypeScript and regression test results beside Git Workbench showing staged, unstaged and untracked files](../../../../../screenshots/readme-development-loop-dark.png)](/screenshots/readme-development-loop-dark.png)

## Sidebar organization

Rename chats to describe their outcome. Tag related work, pin conversations you return to, and archive completed work rather than deleting useful context. Filters and saved searches make large collections manageable; manual ordering lets you position a chat at the top or bottom of its section.

The sidebar loads chats and [workflow runs](/workflows/#runs-in-the-sidebar) as one list. A run uses the same row, grouping, ordering, pins and archive as a chat, and the chats it created sit under it. [Search](/search/) opens a chat or run directly, and `workflow:` narrows the list to runs.

Archive Undo restores confirmed archived chats, including the confirmed subset of a partially successful batch. Undo changes archive state, not your selection. Deletion is a separate destructive operation.

## Project and machine context

Inspect the executor and directory before opening a terminal, changing files or staging Git work. New Chat scopes directory browsing, pins, worktrees and models to the chosen machine. Views can remain pointed at different repositories; the selected chat is not a reason to assume every open pane changed target.

## Mobile

On narrow screens, use the Chat, Git and Files navigation. **Open Terminal** in the chat menu returns to a running terminal on the chat's machine or starts one there. **Terminal** stays in the bar until you terminate every terminal, and returns to the one you used last; to keep it there all the time, turn it on under **Settings > App > Appearance > Mobile navigation bar**. Other views are available through their menus rather than squeezing the desktop tab strip onto the phone. **Open PRs** in the chat menu shows the [pull requests](/pull-requests/) of the selected project. Return navigation preserves the invoking context where available.

Use Canvas list view for structured reading on a small screen. Layout and visual preferences belong to your browser; a phone does not need to mimic your desktop arrangement.

[![Release review chat on mobile](../../../../../screenshots/readme-mobile-coordination-dark.png)](/screenshots/readme-mobile-coordination-dark.png)

## Keyboard and appearance

Open **Settings > App > Shortcuts** to inspect, change or disable bindings. The command palette defaults to Cmd/Ctrl+P. Use **Appearance** for themes and mobile navigation and **Behavior** for file placement and snippet triggers.

For detailed tasks, continue to [chat controls](/chats/), [Git review](/git/), or [tickets](/tickets/).

## More workspace tasks

<div>
<p id="model"><a href="/concepts/">Core concepts</a>: execution, projects and organization.</p>
<p id="first-chat"><a href="/getting-started/#start-your-first-chat">Start a first chat</a> with an explicit project and model.</p>
<p id="control"><a href="/queues-and-steering/">Control live turns</a>: queue, steer, pause and stop.</p>
<p id="organize"><a href="/boards/">Chat Boards</a>, <a href="/canvases/">Canvas</a> and <a href="/chat-map/">Chat Map</a> organize different aspects of work.</p>
<p id="context"><a href="/preambles/">Preambles</a>, <a href="/snippets/">snippets</a> and <a href="/executors/handoffs/">forks and handoffs</a> manage context.</p>
<p id="search"><a href="/search/">Find chats</a> using filters and transcript search.</p>
<p id="review"><a href="/git/">Review Git changes</a> and <a href="/pull-requests/">browse pull requests</a>.</p>
<p id="shortcuts"><a href="/keyboard-shortcuts/">Keyboard shortcuts</a> are configurable per browser.</p>
<p id="persistence"><a href="/backups/">Storage and backups</a> distinguish controller, executor and browser state.</p>
</div>
