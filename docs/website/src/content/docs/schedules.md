---
title: "Scheduled prompts"
description: "Schedule one-off or recurring agent prompts, select execution targets, expand snippets and control future dispatch with pause and resume."
---

Scheduled prompts retain future execution configuration on the controller. They can continue an existing chat or create a new chat with a saved executor, directory and model selection.

## Create a schedule

Open **More actions > Scheduled prompts**. Choose the target, prompt, one-off or recurring timing, and what to do if an existing chat is busy. Verify the executor shown in the form and list before saving.

For a delayed prompt in an established chat, use:

```text
/in 30m Check the build result and summarize any failures.
```

Durations use ordered days, hours and minutes, such as `1d2h30m`, without spaces. One-off delays range from one minute through 365 days. Agent-created recurrence supports one minute through 3,650 days. Explicit times require timezone-aware values; recurring end times are inclusive.

The default busy policy is queue. Skip avoids starting another queued turn when the target is busy. Choose deliberately: pausing a schedule later does not remove a prompt already queued.

## Names, titles and snippets

An optional Task Name labels the list only. For new-chat tasks, **Set custom chat title** supports `{{chat_id}}`, `{{current_date}}` and `{{current_date_local}}`. Existing-chat schedules do not rename their target.

Insert snippets in the schedule editor so date and chat-ID tokens resolve at dispatch. Arguments and project path expand at insertion; later snippet changes do not rewrite the saved task. UTC and controller-local dates come from the same dispatch instant, not the browser or executor clock.

## Pause and resume

Use the switch beside a scheduled prompt. Pausing retains its configuration, position and run history across controller restarts. It prevents future dispatch, not already claimed, started or queued work. The switch stays available while an executor is offline.

On resume, a recurring task uses the first future slot on its original cadence. Paused occurrences are skipped without catch-up runs. An overdue paused one-off needs a future time; an expired recurring task needs an updated end date. Editing a paused task keeps it paused.

## Inspect runs

Use the run history to distinguish started, skipped and failed attempts. Missing chats, unavailable executors, invalid models or revoked provider assignments require repair, not fallback to Local. Missed runs during controller downtime are not replayed as an unlimited backlog.

Shell schedules execute literal commands after normal runtime-variable expansion. A schedule is not shell quoting or a safety check. Review the stored prompt and its target account before enabling unattended work.
