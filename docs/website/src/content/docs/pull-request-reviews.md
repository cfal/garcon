---
title: "Pull request reviews"
description: "Connect GitHub repositories, scan pull requests, run review chats and choose whether to publish saved review summaries."
---

Garcon can scan connected GitHub repositories, run reviews as ordinary agent chats and retain their final responses. Publishing to GitHub is a separate action, disabled by default for automatic reviews.

## Connect a repository

Open **Settings > Server > GitHub** or the Repositories dialog in the GitHub Views inbox. Select an executor and a folder containing the checkout. That executor needs an authenticated `gh` CLI with the required JSON/pagination support.

Connecting for browsing leaves reviews disabled. For a chat reviewer, choose the agent, model, effort, permissions, tags, preambles and review prompt. The executor resolves the GitHub host, owner/name and current login. The same repository on the same executor cannot be connected twice. Identical names on different GitHub hosts remain distinct.

## Workflow triggers

To transfer an existing review connection, disable automatic reviews and automatic posting first. Wait for queued and running reviews to finish and resolve outstanding posts. Verify the GitHub login on the selected executor before confirming the handover in the browser.

Handover preserves history and stops legacy launches and posting for that connection. Preview and approve a [saved workflow version](/workflows/#start-real-work) separately. Results stay in Garcon unless you authorize GitHub posting.

A trigger stays pinned to its approved save. When the trigger is not on the latest save, the dialog shows **Uses earlier save** or **Uses a different save** with **Review & update**. Replacing an enabled trigger requires pausing it first. Review shows source changes, input mapping changes, target, limits and posting consequences and requires a fresh preview. A replacement starts a fresh firing allowance. Accepted runs and comments stay on their original record. A different workflow requires **Review replacement**.

## Scan and review

The controller scans open pull requests every five minutes and after connect, edit or Scan now. An unreachable executor marks its repository paused and retains the last list; it is not shown as having no pull requests.

Manual review is independent of automatic filters. With automatic review enabled, configure base branches, included/excluded labels, maximum changed lines, attempts per head, daily starts and debounce. Automatic review excludes forks and skips drafts or outside authors by default.

At most two reviews run at once, with one per repository. Each starts a visible chat tagged `auto-review`. Review chats have the same permission and Stop controls as other chats. A push during a review does not silently update the reviewed commit.

## Read and publish

The final response must contain exactly one `Reviewed commit: <sha>` line. Garcon retains the response; missing or invalid commit identification makes the review fail. A result for an older head is outdated.

Reviews stay inside Garcon unless you select **Post to GitHub** or enable **Post reviews to GitHub automatically** for that repository. The controller posts through the repository executor's `gh` account after checking the checkout, account and current PR head. Reviews are comments, not approvals or requests for changes.

If a post has an unknown outcome, use reconciliation rather than posting a new duplicate. Retry cleanup only retries minimizing older comments. Abandoning an unresolved post may release its connection lock, but does not delete a comment that may already exist.

## Limits and recovery

Policy edits remain available while an executor is offline. Queued/running reviews interrupted by controller restart are marked interrupted; the next scan makes a fresh decision. A permission request left unanswered for 30 minutes fails the review.

Deleting a completed review chat removes Open Chat, not the saved review. Closing a PR archives its review chats. Unresolved posts and failed cleanup are retained for recovery.

Current reviews do not create inline GitHub review comments, automatically create PR-head worktrees, or ask an agent to fix review comments. Treat pull request content as untrusted input and choose permissions accordingly.
