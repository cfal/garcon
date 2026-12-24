---
title: "Pull requests"
description: "Browse the open pull requests of a project, read checks, diffs and existing comments, and automate reviews with a workflow."
---

The pull request view is read-only. It lists the open pull requests of one project and shows the checks, diff, review status and existing comments of each. Garcon has no repository connections, automatic reviews or pull request triggers, and this view never comments or posts.

## Open a project

Select a chat, or a project in [Git](/git/), and choose **Open PRs** in the current chat menu. You can also open **Pull Requests** from the window's add menu. The view follows the selected project on its executor and reads the repository with that executor's `gh` login, so there is nothing to connect or configure.

That executor needs `gh` installed and signed in under the account that runs Garcon, and the checkout must exist there. A project on a remote executor stays on that executor. To look at another project, use the executor and folder controls at the top of the view. When no project is selected, choose one first.

## Read a pull request

Browse the groups **Needs my review**, **Needs my team's review**, **Authored by me** and **Other open**, or search and paste a pull request link. Select a pull request to read its **Overview**, **Changes** and **Checks**. Existing review comments appear on the diff as they are on GitHub. **Open on GitHub** opens the pull request on its GitHub host. Choose **Refresh** to update the list. Switching to another project or executor closes the open pull request.

## Check GitHub CLI status

Open **Settings > Server > GitHub**. Each executor shows whether its GitHub CLI is installed and authenticated, such as **Connected as login@host** or **Not authenticated**. Choose **Refresh** to check again. When an executor is not authenticated, the card shows the `gh auth login` command to run on that executor. This page only reports status. It has no setup and links nothing.

## Automate reviews with a workflow

Garcon starts no review on its own. To review each new pull request, write a [workflow](/workflows/#watching-for-pull-requests) with an ordinary agent that can reach GitHub through `gh` or the API. Prompt it to wait, check again until it finds a new pull request, and then emit a workflow signal. Add a review agent for each signal and a decision step where you want control. A Shell step is one optional way to run a check.
