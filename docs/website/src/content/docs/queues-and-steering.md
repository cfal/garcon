---
title: "Queues, steering and Stop"
description: "Queue and reorder follow-ups, steer supported agents, pause dispatch and understand interruptions or uncertain turn outcomes."
---

Queueing, steering and stopping solve different problems. Choose the control according to whether the instruction should affect the next turn or the turn already in progress.

## Queue a follow-up

Send another instruction while the agent is busy to retain it for a later turn. The queue shows pending entries and controls for editing, deleting and reordering them. Keep dependencies in order: a test instruction should follow the change it tests.

If a turn starts in another tab just as you send a message, Garcon queues the message and its attachments. If Garcon asks you to re-select a permission mode, choose the mode before sending again. If the queue also refuses the message, Garcon restores the draft unless you have already edited it. If you send a slash command, switch agents, override the model or send while settings are being saved, a busy response restores the draft instead.

Pause the queue when you want to inspect the current result before any follow-up starts. Resuming allows pending work to proceed; it is not a request to rerun the completed turn.

Queue controls display why dispatch paused, including manual pause, turn failure and uncertain completion. Resolve the stated condition rather than repeatedly clicking Send. An entry with an uncertain outcome may already have reached the executor.

## Steer active work

When supported, use the steering control or `/steer <guidance>` (`/st` is an alias) to guide the active turn. For example:

```text
/steer Keep the patch limited to the parser. Do not update generated bindings.
```

Steering is capability-dependent and is not equivalent to a durable next-turn prompt. If the integration cannot steer, use the queue or stop and send a new instruction. Attachments and other input features may not be accepted by the steering path.

## Interrupt or stop

Use interrupt-and-send when replacing the active task with a queued instruction is intentional. Use Stop to request that active work stop. Inspect retained queue state afterward; stopping does not mean every pending instruction was deleted.

Neither operation rolls back file edits, Git commits, network calls or other side effects already performed. Review the actual repository state before restarting the work.

## Disconnects and restarts

Controller restart clears queued entries and pending approvals. Check the transcript and executor before resubmitting work. Use [scheduled prompts](/schedules/) for persisted future configuration, while recognizing that missed or uncertain runs are not blindly replayed.

When a remote executor disconnects, its work does not move to Local. Inspect the machine and transcript after reconnection. An unknown outcome is a reason to investigate, not automatic permission to repeat a command.
