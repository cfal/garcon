---
title: "Scheduled prompts"
description: "Schedule one-off or recurring agent prompts, select execution targets, expand prompts and control future dispatch with pause and resume."
---

Scheduled prompts retain future execution configuration on the controller. They can continue an existing chat or create a new chat with a saved executor, directory and model selection.

## Create a schedule

Open **More actions > Scheduled prompts**. Choose the target, prompt, one-off or recurring timing, and what to do if an existing chat is busy. Verify the executor shown in the form and list before saving. Save keeps the editor open. Use the back arrow to return to the list or open **Runs** to inspect this prompt’s history.

In the schedule list, click **Name**, **Goes to**, **Next run**, **Last run** or **Active** to sort (a third click returns to the saved order). Sorting never changes the saved order; reordering is unavailable while sorted. **Last run** shows relative times such as "3 hours ago".

For a delayed prompt in an established chat, use:

```text
/in 30m Check the build result and summarize any failures.
```

Durations use ordered days, hours and minutes, such as `1d2h30m`, without spaces. One-off delays range from one minute through 365 days. Agent-created recurrence supports one minute through 3,650 days. Explicit times require timezone-aware values; recurring end times are inclusive.

If the chat is busy, has pending input or has a paused queue, **Wait** saves the input for later and **Skip** drops that occurrence. The editor defaults to **Wait** for new schedules targeting an existing chat. Pausing a schedule leaves already queued input in place.

**`/in` always skips sending** in every chat mode. Use the editor and choose **Wait** if you want the prompt to wait.

## Delayed Shell commands and Notes

**In a saved Shell chat, `/in` leaves an unattended command pending.** Review it in **More actions > Scheduled prompts** and pause it before dispatch if you no longer want it to run. In Notes, the delayed input creates a note.

- The requested time rounds up to a minute. Garcon consumes one whitespace separator after the duration, counting CRLF as one, and preserves the remaining payload whitespace.
- At dispatch, templates expand and Shell uses the chat's then-current confirmed working directory. Absolute paths and `/md` prefixes are allowed. Garcon does not parse the payload again for composer actions. For example, `/in 5m /clear` passes `/clear` to the shell as a command.
- The saved owner and mode must still match. Recreate the schedule to target a different mode. Editing the existing schedule keeps the original capture.
- Missed, skipped and failed one-offs are never retried. Only the dispatched input enters native history, without the `/in` wrapper.

## Names, titles and prompts

An optional Task Name labels the list only. For new-chat tasks, **Set custom chat title** supports `{{chat_id}}`, `{{current_date}}` and `{{current_date_local}}`. Existing-chat schedules do not rename their target.

Insert prompts in the schedule editor so date and chat-ID tokens resolve at dispatch. Arguments and project path expand at insertion; later prompt changes do not rewrite the saved task. UTC and controller-local dates come from the same dispatch instant, not the browser or executor clock.

## Pause and resume

In a chat, open **Scheduled tasks** in the composer tray to find, manage or add a task for that chat. The count shows enabled tasks. Paused tasks also appear in the picker.

A one-off chat prompt created by a workflow can be removed or paused permanently. You cannot edit it or resume it after pausing.

Use the switch beside a scheduled prompt. The configuration, position and paused state survive controller restarts. History covers only the latest 200 dispatch outcomes across the workspace since the controller started. It prevents future dispatch, not already claimed, started or queued work. The switch stays available while an executor is offline.

On resume, a recurring task uses the first future slot on its original cadence. Paused occurrences are skipped without catch-up runs. An overdue paused one-off needs a future time; an expired recurring task needs an updated end date. Editing a paused task keeps it paused.

## Workflow schedules

Timed prompts live in Scheduled prompts. Setting up a schedule for a [saved workflow](/workflows/) from the Workflows dialog is deferred. A published workflow schedule that already exists stays pinned to the revision it approved. Missed slots are skipped. The CLI can list these schedules and show their history. Enrollment and re-enabling require browser approval.

A later save does not replace the pinned save. A schedule shows **Uses earlier save** with **Review & update** in Scheduled prompts and under its workflow in Workflows when the pinned save is behind the latest. Review shows source changes, current and proposed inputs, target and launch limit and requires a fresh preview. The schedule ID, name, enabled state, cadence, end and remaining firings stay fixed. No extra firings are granted. Cancel leaves the original pin untouched. Exhausted schedules can be deleted but not re-enabled. To change cadence, end, name or firing allowance, pause or delete the old schedule.

## Inspect runs

```sh
garcon-cli schedule list --json
garcon-cli schedule history --limit 50 --json
```

A successful workflow launch records `started-workflow` and a `workflowRunId`. Open that run from the sidebar to check its outcome.

Use the run history to distinguish started, skipped and failed attempts. Missing chats, unavailable executors, invalid models or revoked provider assignments require repair, not fallback to Local. Missed runs during controller downtime are not replayed as an unlimited backlog.

Review template values before scheduling a Shell command. Expansion does not quote values for the shell.
