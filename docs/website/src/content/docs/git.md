---
title: "Git and worktrees"
description: "Review diffs and history, stage individual lines or hunks, manage worktrees and commit changes on the correct machine."
---

Review the repository state, not only an agent's summary. Git views run against the selected executor and checkout, using that account's Git configuration and credentials.

## Inspect and compare

Open Git alongside the chat. Confirm the machine, folder and branch. Inspect staged, unstaged and untracked files, then open the relevant diff. Use history or comparison views to review a revision range rather than only the working tree.

The interface includes repository status, branches, history, comparisons, blame, graph views and conflict state. Comparison preferences are retained per chat where applicable. Refresh after external changes before acting on an older diff.

## Stage precisely

Stage individual lines, hunks, files or folders. Inspect the staged result separately: a file with both staged and unstaged changes does not mean all its edits will be committed. Unstage unintended changes before writing the commit.

Run the project's focused tests in a terminal and inspect their output. A green message in the conversation is not a substitute for checking the actual result. Keep user-authored changes outside the agent task intact.

## Commit and push

Use the commit surface to review the staged set and enter a meaningful message. Optional commit-message generation uses the configured model and executor from **Settings > Server > Automation**. Its execution placement is independent of the repository's Git executor.

Configure Git identity, SSH/HTTPS credentials and remote access on the repository machine or inside its container. Pushing uses those credentials, not your browser login. Review destructive actions such as discard or revert carefully; stopping an agent does not undo a commit.

## Worktrees and concurrent work

Use separate Git worktrees when two agents may edit the same files. Select the intended worktree in New Chat or the destination picker. Forking a chat alone does not make a worktree or copy uncommitted files.

Branches, stashes, remotes, worktrees and conflicts remain repository operations. On remote machines, loss of bulk transport can affect Git reads while chat controls remain connected. Inspect the executor's connection state before treating a failed refresh as an empty diff.

For connected GitHub repositories and automated review collection, see [pull request reviews](/pull-request-reviews/).
