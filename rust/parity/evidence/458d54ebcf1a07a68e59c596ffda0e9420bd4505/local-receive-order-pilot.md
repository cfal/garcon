# Local receive-order pilot

Harness: `458d54ebcf1a07a68e59c596ffda0e9420bd4505`. Three serial samples per stack and title, Bun 1.4.3; Local original/original/original and rust/rust/rust.
Original: **29 stable, 4 unstable, 0 unverified**. Native against stable originals: **1 match, 28 differ, 0 unverified**. 28 titles had a pure reorder; 28 of those and 28 titles overall matched the old oracle in at least one deviating run.

Twenty-seven titles reordered in all three native samples. Ignoring
`chat-session-created` for diagnosis only leaves two titles: the queue
interrupt-and-send publishes execution-control version 2 earlier in all
three samples, and the Shell queue edit delays `settings-changed` in one.
This is the baseline before the session-created fix in `2d5b424dd`; the
pilot goldens do not exclude any of these frame types.

A stable original title had three passing JUnit results and identical socket projections. Only those sequences are eligible for goldens.
Positions below are zero-based, end-exclusive, aligned to unchanged frames. The legacy column reports the first difference from the old oracle.

## queue-lifecycle

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| queue lifecycle > dispatches queued entries in FIFO order | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > edits and deletes queued inputs by stable identity | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > interrupts and sends without assigning a false failure to the successor | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > keeps a fork transcript snapshot out of every processing projection | Unstable (samples 2, 3 differ from 1) | Not classified | n/a |
| queue lifecycle > rebases a move to the remaining head when its target dispatches first | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > removes a failed committed head and preserves the rebased tail order | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > reorders queued entries idempotently and rejects stale move observations | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > repairs a stale client processing level before resolving an idle Stop | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > stops active work and leaves queued input paused until resume | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > stops an actively draining entry without dispatching its queued successor | Unstable (samples 2, 3 differ from 1) | Not classified | n/a |
| queue lifecycle > treats a second unique Stop after interruption as already idle | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > treats repeated Stop commands after terminal settlement as already idle | Unstable (samples 2 differ from 1) | Not classified | n/a |
| queue lifecycle > uses pause identities and resumes without aborting the active turn | Stable | 3/3 passing samples differ (reordering) | matched |
| queued attachments > dispatches queued attachments with their own turn and keeps payloads out of queue state | Stable | 3/3 passing samples differ (reordering) | matched |
| queued attachments > pauses on a queued attachment when the model changes to one without image support | Stable | 3/3 passing samples differ (reordering) | matched |
| queued attachments > rejects queued attachments the chat selection cannot accept | Stable | 3/3 passing samples differ (reordering) | matched |

## per-chat-preambles

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-01] saves a changed selection, notices it, and applies it in chat order on the next ordinary input | Stable | 3/3 passing samples differ (reordering) | matched |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-02] saving an empty selection notices None applicable and consumes the boundary without an application | Stable | 3/3 passing samples differ (reordering) | matched |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-03] conflicts by revision, replays duplicates, and rejects unsafe compositions | Stable | 3/3 passing samples differ (reordering) | matched |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-04] forks copy the source selection and deleted IDs stay saved as missing | Stable | 3/3 passing samples differ (reordering) | matched |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-05] previews and creation share automatic filters while explicit drafts bypass them | Stable | 3/3 passing samples differ (reordering) | matched |

## claude-scripted-steer

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| scripted Claude strict steering > delivers two FIFO steers with distinct message identities | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude strict steering > keeps next-priority guidance in one turn ahead of a paused future queue | Stable | 3/3 passing samples differ (reordering) | matched |

## claude-scripted-permissions

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| scripted Claude permissions > [TLV5-PERM.07-CLAUDE-SCRIPTED-01] keeps permission history inert after a server restart | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude permissions > answers AskUserQuestion through the permission channel | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude permissions > executes Bash with alwaysAllow=false | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude permissions > executes Bash with alwaysAllow=true | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude permissions > keeps bypass after a restart and explains the removal check Claude Code still raises | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude permissions > records a denied Bash result without executing the command | Stable | 3/3 passing samples differ (reordering) | matched |
| scripted Claude permissions > renders and decides one exact permission occurrence safely through the CLI | Stable | 3/3 passing samples differ (reordering) | matched |

## shell-deferred-surrogates

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| refuses an ill-formed Shell queue create before execution | Stable | Matched 3/3 | n/a |
| refuses an ill-formed Shell queue edit before execution | Stable | 1/3 passing samples differ (reordering) | matched |
| refuses persisted ill-formed Shell schedules after controller restart | Unstable (samples 2, 3 differ from 1) | Not classified | n/a |

## Changed Positions

### queue-lifecycle: queue lifecycle > dispatches queued entries in FIFO order

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > edits and deletes queued inputs by stable identity

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > interrupts and sends without assigning a false failure to the successor

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
- Socket 1: Original `[25,25)` vs. Native 1, 2, 3 `[25,26)`
  - Original: `[[23,["{{chatId1}}","chat-processing-updated",null]],[24,["{{chatId1}}","chat-activity-updated",null]],[25,["{{chatId1}}","chat-processing-updated",null]],[26,["{{chatId1}}","chat-activity-updated",null]]]`
  - Native 1, 2, 3: `[[23,["{{chatId1}}","chat-processing-updated",null]],[24,["{{chatId1}}","chat-activity-updated",null]],[25,["{{chatId1}}","chat-execution-control-updated",2]],[26,["{{chatId1}}","chat-processing-updated",null]],[27,["{{chatId1}}","chat-activity-updated",null]]]`
- Socket 1: Original `[30,31)` vs. Native 1, 2, 3 `[31,31)`
  - Original: `[[28,["{{chatId1}}","chat-processing-updated",null]],[29,["{{chatId1}}","chat-activity-updated",null]],[30,["{{chatId1}}","chat-execution-control-updated",2]],[31,["{{chatId1}}","chat-messages",4,4]],[32,["{{chatId1}}","chat-processing-updated","running"]]]`
  - Native 1, 2, 3: `[[29,["{{chatId1}}","chat-processing-updated",null]],[30,["{{chatId1}}","chat-activity-updated",null]],[31,["{{chatId1}}","chat-messages",4,4]],[32,["{{chatId1}}","chat-processing-updated","running"]]]`

### queue-lifecycle: queue lifecycle > keeps a fork transcript snapshot out of every processing projection

- Socket 1: Original 1 `[17,17)` vs. Original 2, 3 `[17,18)`
  - Original 1: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-messages",3,3]],[18,["{{chatId1}}","chat-messages",4,4]]]`
  - Original 2, 3: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]],[19,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original 1 `[23,24)` vs. Original 2, 3 `[24,24)`
  - Original 1: `[[21,["{{chatId1}}","chat-activity-updated","complete"]],[22,["{{chatId1}}","agent-run-finished","finished"]],[23,[null,"settings-changed"]],[24,["{{chatId2}}","chat-list-refresh-requested","chat-added"]],[25,["{{chatId2}}","chat-title-updated"]]]`
  - Original 2, 3: `[[22,["{{chatId1}}","chat-activity-updated","complete"]],[23,["{{chatId1}}","agent-run-finished","finished"]],[24,["{{chatId2}}","chat-list-refresh-requested","chat-added"]],[25,["{{chatId2}}","chat-title-updated"]]]`

### queue-lifecycle: queue lifecycle > rebases a move to the remaining head when its target dispatches first

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > removes a failed committed head and preserves the rebased tail order

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > reorders queued entries idempotently and rejects stale move observations

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > repairs a stale client processing level before resolving an idle Stop

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > stops active work and leaves queued input paused until resume

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queue lifecycle > stops an actively draining entry without dispatching its queued successor

- Socket 1: Original 1 `[17,17)` vs. Original 2, 3 `[17,18)`
  - Original 1: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-messages",3,3]],[18,["{{chatId1}}","chat-messages",4,4]]]`
  - Original 2, 3: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]],[19,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original 1 `[23,24)` vs. Original 2, 3 `[24,24)`
  - Original 1: `[[21,["{{chatId1}}","chat-activity-updated","complete"]],[22,["{{chatId1}}","agent-run-finished","finished"]],[23,[null,"settings-changed"]],[24,["{{chatId1}}","chat-processing-updated","running"]],[25,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Original 2, 3: `[[22,["{{chatId1}}","chat-activity-updated","complete"]],[23,["{{chatId1}}","agent-run-finished","finished"]],[24,["{{chatId1}}","chat-processing-updated","running"]],[25,["{{chatId1}}","chat-activity-updated","working"]]]`

### queue-lifecycle: queue lifecycle > treats a second unique Stop after interruption as already idle

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### queue-lifecycle: queue lifecycle > treats repeated Stop commands after terminal settlement as already idle

- Socket 1: Original 1 `[17,18)` vs. Original 2 `[17,17)`
  - Original 1: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]],[19,["{{chatId1}}","chat-messages",4,4]]]`
  - Original 2: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-messages",3,3]],[18,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original 1 `[24,24)` vs. Original 2 `[23,24)`
  - Original 1: `[[22,["{{chatId1}}","chat-activity-updated","complete"]],[23,["{{chatId1}}","agent-run-finished","finished"]],[24,[null,"ws-pong"]],[25,["{{chatId1}}","chat-processing-updated",null]]]`
  - Original 2: `[[21,["{{chatId1}}","chat-activity-updated","complete"]],[22,["{{chatId1}}","agent-run-finished","finished"]],[23,[null,"settings-changed"]],[24,[null,"ws-pong"]],[25,["{{chatId1}}","chat-processing-updated",null]]]`

### queue-lifecycle: queue lifecycle > uses pause identities and resumes without aborting the active turn

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queued attachments > dispatches queued attachments with their own turn and keeps payloads out of queue state

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queued attachments > pauses on a queued attachment when the model changes to one without image support

- Socket 1: Original `[16,17)` vs. Native 1, 2, 3 `[16,16)`
  - Original: `[[14,["{{chatId1}}","chat-activity-updated","working"]],[15,["{{chatId1}}","chat-messages",2,2]],[16,["{{chatId1}}","chat-session-created"]],[17,["{{chatId1}}","chat-processing-updated","running"]],[18,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-activity-updated","working"]],[15,["{{chatId1}}","chat-messages",2,2]],[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[19,19)` vs. Native 1, 2, 3 `[18,19)`
  - Original: `[[17,["{{chatId1}}","chat-processing-updated","running"]],[18,["{{chatId1}}","chat-activity-updated","working"]],[19,[null,"settings-changed"]],[20,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]],[18,["{{chatId1}}","chat-session-created"]],[19,[null,"settings-changed"]],[20,["{{chatId1}}","chat-execution-control-updated",1]]]`

### queue-lifecycle: queued attachments > rejects queued attachments the chat selection cannot accept

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### per-chat-preambles: per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-01] saves a changed selection, notices it, and applies it in chat order on the next ordinary input

- Socket 1: Original `[16,17)` vs. Native 1, 2, 3 `[16,16)`
  - Original: `[[14,["{{chatId1}}","chat-activity-updated","working"]],[15,["{{chatId1}}","chat-messages",2,2]],[16,["{{chatId1}}","chat-session-created"]],[17,["{{chatId1}}","chat-processing-updated","running"]],[18,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-activity-updated","working"]],[15,["{{chatId1}}","chat-messages",2,2]],[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[19,19)` vs. Native 1, 2, 3 `[18,19)`
  - Original: `[[17,["{{chatId1}}","chat-processing-updated","running"]],[18,["{{chatId1}}","chat-activity-updated","working"]],[19,[null,"settings-changed"]],[20,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]],[18,["{{chatId1}}","chat-session-created"]],[19,[null,"settings-changed"]],[20,["{{chatId1}}","chat-messages",3,3]]]`

### per-chat-preambles: per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-02] saving an empty selection notices None applicable and consumes the boundary without an application

- Socket 1: Original `[15,16)` vs. Native 1, 2, 3 `[15,15)`
  - Original: `[[13,["{{chatId1}}","chat-activity-updated","working"]],[14,["{{chatId1}}","chat-messages",3,3]],[15,["{{chatId1}}","chat-session-created"]],[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[13,["{{chatId1}}","chat-activity-updated","working"]],[14,["{{chatId1}}","chat-messages",3,3]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[18,18)` vs. Native 1, 2, 3 `[17,18)`
  - Original: `[[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]],[18,[null,"settings-changed"]],[19,["{{chatId1}}","chat-messages",4,4]]]`
  - Native 1, 2, 3: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-session-created"]],[18,[null,"settings-changed"]],[19,["{{chatId1}}","chat-messages",4,4]]]`

### per-chat-preambles: per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-03] conflicts by revision, replays duplicates, and rejects unsafe compositions

- Socket 1: Original `[15,16)` vs. Native 1, 2, 3 `[15,15)`
  - Original: `[[13,["{{chatId1}}","chat-activity-updated","working"]],[14,["{{chatId1}}","chat-messages",2,2]],[15,["{{chatId1}}","chat-session-created"]],[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[13,["{{chatId1}}","chat-activity-updated","working"]],[14,["{{chatId1}}","chat-messages",2,2]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[18,18)` vs. Native 1, 2, 3 `[17,18)`
  - Original: `[[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]],[18,[null,"settings-changed"]],[19,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-session-created"]],[18,[null,"settings-changed"]],[19,["{{chatId1}}","chat-messages",3,3]]]`

### per-chat-preambles: per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-04] forks copy the source selection and deleted IDs stay saved as missing

- Socket 1: Original `[16,17)` vs. Native 1, 2, 3 `[16,16)`
  - Original: `[[14,["{{chatId1}}","chat-activity-updated","working"]],[15,["{{chatId1}}","chat-messages",3,3]],[16,["{{chatId1}}","chat-session-created"]],[17,["{{chatId1}}","chat-processing-updated","running"]],[18,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-activity-updated","working"]],[15,["{{chatId1}}","chat-messages",3,3]],[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[19,19)` vs. Native 1, 2, 3 `[18,19)`
  - Original: `[[17,["{{chatId1}}","chat-processing-updated","running"]],[18,["{{chatId1}}","chat-activity-updated","working"]],[19,[null,"settings-changed"]],[20,["{{chatId1}}","chat-messages",4,4]]]`
  - Native 1, 2, 3: `[[16,["{{chatId1}}","chat-processing-updated","running"]],[17,["{{chatId1}}","chat-activity-updated","working"]],[18,["{{chatId1}}","chat-session-created"]],[19,[null,"settings-changed"]],[20,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original `[35,36)` vs. Native 1, 2, 3 `[35,35)`
  - Original: `[[33,["{{chatId2}}","chat-messages",6,6]],[34,["{{chatId2}}","chat-messages",7,7]],[35,["{{chatId2}}","chat-session-created"]],[36,["{{chatId2}}","chat-processing-updated","running"]],[37,["{{chatId2}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[33,["{{chatId2}}","chat-messages",6,6]],[34,["{{chatId2}}","chat-messages",7,7]],[35,["{{chatId2}}","chat-processing-updated","running"]],[36,["{{chatId2}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[38,38)` vs. Native 1, 2, 3 `[37,38)`
  - Original: `[[36,["{{chatId2}}","chat-processing-updated","running"]],[37,["{{chatId2}}","chat-activity-updated","working"]],[38,["{{chatId2}}","chat-messages",8,8]],[39,["{{chatId2}}","chat-messages",9,9]]]`
  - Native 1, 2, 3: `[[35,["{{chatId2}}","chat-processing-updated","running"]],[36,["{{chatId2}}","chat-activity-updated","working"]],[37,["{{chatId2}}","chat-session-created"]],[38,["{{chatId2}}","chat-messages",8,8]],[39,["{{chatId2}}","chat-messages",9,9]]]`

### per-chat-preambles: per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-05] previews and creation share automatic filters while explicit drafts bypass them

- Socket 1: Original `[20,21)` vs. Native 1, 2, 3 `[20,20)`
  - Original: `[[18,["{{chatId1}}","chat-activity-updated","working"]],[19,["{{chatId1}}","chat-messages",3,3]],[20,["{{chatId1}}","chat-session-created"]],[21,["{{chatId1}}","chat-processing-updated","running"]],[22,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[18,["{{chatId1}}","chat-activity-updated","working"]],[19,["{{chatId1}}","chat-messages",3,3]],[20,["{{chatId1}}","chat-processing-updated","running"]],[21,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[23,23)` vs. Native 1, 2, 3 `[22,23)`
  - Original: `[[21,["{{chatId1}}","chat-processing-updated","running"]],[22,["{{chatId1}}","chat-activity-updated","working"]],[23,[null,"settings-changed"]],[24,["{{chatId1}}","chat-messages",4,4]]]`
  - Native 1, 2, 3: `[[20,["{{chatId1}}","chat-processing-updated","running"]],[21,["{{chatId1}}","chat-activity-updated","working"]],[22,["{{chatId1}}","chat-session-created"]],[23,[null,"settings-changed"]],[24,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original `[36,37)` vs. Native 1, 2, 3 `[36,36)`
  - Original: `[[34,["{{chatId2}}","chat-activity-updated","working"]],[35,["{{chatId2}}","chat-messages",3,3]],[36,["{{chatId2}}","chat-session-created"]],[37,["{{chatId2}}","chat-processing-updated","running"]],[38,["{{chatId2}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[34,["{{chatId2}}","chat-activity-updated","working"]],[35,["{{chatId2}}","chat-messages",3,3]],[36,["{{chatId2}}","chat-processing-updated","running"]],[37,["{{chatId2}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[39,39)` vs. Native 1, 2, 3 `[38,39)`
  - Original: `[[37,["{{chatId2}}","chat-processing-updated","running"]],[38,["{{chatId2}}","chat-activity-updated","working"]],[39,[null,"settings-changed"]],[40,["{{chatId2}}","chat-messages",4,4]]]`
  - Native 1, 2, 3: `[[36,["{{chatId2}}","chat-processing-updated","running"]],[37,["{{chatId2}}","chat-activity-updated","working"]],[38,["{{chatId2}}","chat-session-created"]],[39,[null,"settings-changed"]],[40,["{{chatId2}}","chat-messages",4,4]]]`

### claude-scripted-steer: scripted Claude strict steering > delivers two FIFO steers with distinct message identities

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-steer: scripted Claude strict steering > keeps next-priority guidance in one turn ahead of a paused future queue

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-execution-control-updated",1]]]`

### claude-scripted-permissions: scripted Claude permissions > [TLV5-PERM.07-CLAUDE-SCRIPTED-01] keeps permission history inert after a server restart

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-permissions: scripted Claude permissions > answers AskUserQuestion through the permission channel

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-permissions: scripted Claude permissions > executes Bash with alwaysAllow=false

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-permissions: scripted Claude permissions > executes Bash with alwaysAllow=true

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-permissions: scripted Claude permissions > keeps bypass after a restart and explains the removal check Claude Code still raises

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-permissions: scripted Claude permissions > records a denied Bash result without executing the command

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### claude-scripted-permissions: scripted Claude permissions > renders and decides one exact permission occurrence safely through the CLI

- Socket 1: Original `[14,15)` vs. Native 1, 2, 3 `[14,14)`
  - Original: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-session-created"]],[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Native 1, 2, 3: `[[12,["{{chatId1}}","chat-activity-updated","working"]],[13,["{{chatId1}}","chat-messages",2,2]],[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 1: Original `[17,17)` vs. Native 1, 2, 3 `[16,17)`
  - Original: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`
  - Native 1, 2, 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-session-created"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]]]`

### shell-deferred-surrogates: refuses an ill-formed Shell queue edit before execution

- Socket 1: Original `[49,50)` vs. Native 2 `[49,49)`
  - Original: `[[47,["{{chatId2}}","chat-messages",2,2]],[48,["{{chatId2}}","chat-session-created"]],[49,[null,"settings-changed"]],[50,["{{chatId2}}","chat-messages",3,3]],[51,["{{chatId2}}","chat-messages",4,4]]]`
  - Native 2: `[[47,["{{chatId2}}","chat-messages",2,2]],[48,["{{chatId2}}","chat-session-created"]],[49,["{{chatId2}}","chat-messages",3,3]],[50,["{{chatId2}}","chat-messages",4,4]]]`
- Socket 1: Original `[54,54)` vs. Native 2 `[53,54)`
  - Original: `[[52,["{{chatId2}}","chat-messages",5,5]],[53,["{{chatId2}}","chat-activity-updated","complete"]],[54,["{{chatId2}}","chat-processing-updated",null]],[55,["{{chatId2}}","chat-activity-updated","complete"]]]`
  - Native 2: `[[51,["{{chatId2}}","chat-messages",5,5]],[52,["{{chatId2}}","chat-activity-updated","complete"]],[53,[null,"settings-changed"]],[54,["{{chatId2}}","chat-processing-updated",null]],[55,["{{chatId2}}","chat-activity-updated","complete"]]]`

### shell-deferred-surrogates: refuses persisted ill-formed Shell schedules after controller restart

- Socket 2: Original 1 `[17,21)` vs. Original 2 `[17,17)`
  - Original 1: `[[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId3}}","chat-list-refresh-requested","chat-added"]],[17,["{{chatId3}}","chat-messages",1,1]],[18,["{{chatId3}}","chat-activity-updated","working"]],[19,["{{chatId3}}","chat-messages",2,2]],[20,["{{chatId3}}","chat-session-deleted"]],[21,["{{chatId1}}","chat-messages",6,6]],[22,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Original 2: `[[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId3}}","chat-list-refresh-requested","chat-added"]],[17,["{{chatId1}}","chat-messages",6,6]],[18,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 2: Original 1 `[33,33)` vs. Original 2 `[29,33)`
  - Original 1: `[[31,["{{chatId1}}","chat-processing-updated",null]],[32,["{{chatId1}}","chat-activity-updated","error"]],[33,["{{chatId3}}","chat-processing-updated",null]],[34,["{{chatId3}}","agent-run-failed"]]]`
  - Original 2: `[[27,["{{chatId1}}","chat-processing-updated",null]],[28,["{{chatId1}}","chat-activity-updated","error"]],[29,["{{chatId3}}","chat-messages",1,1]],[30,["{{chatId3}}","chat-activity-updated","working"]],[31,["{{chatId3}}","chat-messages",2,2]],[32,["{{chatId3}}","chat-session-deleted"]],[33,["{{chatId3}}","chat-processing-updated",null]],[34,["{{chatId3}}","agent-run-failed"]]]`
- Socket 2: Original 1 `[16,21)` vs. Original 3 `[16,16)`
  - Original 1: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId3}}","chat-list-refresh-requested","chat-added"]],[17,["{{chatId3}}","chat-messages",1,1]],[18,["{{chatId3}}","chat-activity-updated","working"]],[19,["{{chatId3}}","chat-messages",2,2]],[20,["{{chatId3}}","chat-session-deleted"]],[21,["{{chatId1}}","chat-messages",6,6]],[22,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Original 3: `[[14,["{{chatId1}}","chat-processing-updated","running"]],[15,["{{chatId1}}","chat-activity-updated","working"]],[16,["{{chatId1}}","chat-messages",6,6]],[17,["{{chatId1}}","chat-activity-updated","working"]]]`
- Socket 2: Original 1 `[33,33)` vs. Original 3 `[28,33)`
  - Original 1: `[[31,["{{chatId1}}","chat-processing-updated",null]],[32,["{{chatId1}}","chat-activity-updated","error"]],[33,["{{chatId3}}","chat-processing-updated",null]],[34,["{{chatId3}}","agent-run-failed"]]]`
  - Original 3: `[[26,["{{chatId1}}","chat-processing-updated",null]],[27,["{{chatId1}}","chat-activity-updated","error"]],[28,["{{chatId3}}","chat-list-refresh-requested","chat-added"]],[29,["{{chatId3}}","chat-messages",1,1]],[30,["{{chatId3}}","chat-activity-updated","working"]],[31,["{{chatId3}}","chat-messages",2,2]],[32,["{{chatId3}}","chat-session-deleted"]],[33,["{{chatId3}}","chat-processing-updated",null]],[34,["{{chatId3}}","agent-run-failed"]]]`
