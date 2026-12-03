# Local receive-order follow-up

Three serial Local native samples against the `2d5b424dd` release build on
Bun 1.4.3. The original samples are the unchanged `458d54ebc` pilot captures;
the original server, fixtures and driver input did not change between those
revisions. The receive-order capture operates on the same wire sequence.
Original: **29 stable, 4 unstable, 0 unverified**. Native against stable originals: **27 match, 2 differ, 0 unverified**. 2 titles had a pure reorder; 2 of those and 2 titles overall matched the old oracle in at least one deviating run.

The session-created fix clears 26 of the previous 28 differences, including
`[PREAMBLE-SELECTION.02-SERVER-05]`. Queue interrupt-and-send still moves
execution-control version 2 earlier (3/3). A Shell queue edit still moves a
settings notification later (2/3). No golden was changed by this follow-up.

The Shell queue-edit title matched the strict Local golden in ten of ten
serial named replays on the `2e12c8c69` native release build, which includes
the settings-broadcast order fix. The queue interrupt-and-send title remains
separate.

A stable original title had three passing JUnit results and identical socket projections. Only those sequences are eligible for goldens.
Positions below are zero-based, end-exclusive, aligned to unchanged frames. The legacy column reports the first difference from the old oracle.

## queue-lifecycle

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| queue lifecycle > dispatches queued entries in FIFO order | Stable | Matched 3/3 | n/a |
| queue lifecycle > edits and deletes queued inputs by stable identity | Stable | Matched 3/3 | n/a |
| queue lifecycle > interrupts and sends without assigning a false failure to the successor | Stable | 3/3 passing samples differ (reordering) | matched |
| queue lifecycle > keeps a fork transcript snapshot out of every processing projection | Unstable (samples 2, 3 differ from 1) | Not classified | n/a |
| queue lifecycle > rebases a move to the remaining head when its target dispatches first | Stable | Matched 3/3 | n/a |
| queue lifecycle > removes a failed committed head and preserves the rebased tail order | Stable | Matched 3/3 | n/a |
| queue lifecycle > reorders queued entries idempotently and rejects stale move observations | Stable | Matched 3/3 | n/a |
| queue lifecycle > repairs a stale client processing level before resolving an idle Stop | Stable | Matched 3/3 | n/a |
| queue lifecycle > stops active work and leaves queued input paused until resume | Stable | Matched 3/3 | n/a |
| queue lifecycle > stops an actively draining entry without dispatching its queued successor | Unstable (samples 2, 3 differ from 1) | Not classified | n/a |
| queue lifecycle > treats a second unique Stop after interruption as already idle | Stable | Matched 3/3 | n/a |
| queue lifecycle > treats repeated Stop commands after terminal settlement as already idle | Unstable (samples 2 differ from 1) | Not classified | n/a |
| queue lifecycle > uses pause identities and resumes without aborting the active turn | Stable | Matched 3/3 | n/a |
| queued attachments > dispatches queued attachments with their own turn and keeps payloads out of queue state | Stable | Matched 3/3 | n/a |
| queued attachments > pauses on a queued attachment when the model changes to one without image support | Stable | Matched 3/3 | n/a |
| queued attachments > rejects queued attachments the chat selection cannot accept | Stable | Matched 3/3 | n/a |

## per-chat-preambles

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-01] saves a changed selection, notices it, and applies it in chat order on the next ordinary input | Stable | Matched 3/3 | n/a |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-02] saving an empty selection notices None applicable and consumes the boundary without an application | Stable | Matched 3/3 | n/a |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-03] conflicts by revision, replays duplicates, and rejects unsafe compositions | Stable | Matched 3/3 | n/a |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-04] forks copy the source selection and deleted IDs stay saved as missing | Stable | Matched 3/3 | n/a |
| per-chat preambles > [PREAMBLE-SELECTION.02-SERVER-05] previews and creation share automatic filters while explicit drafts bypass them | Stable | Matched 3/3 | n/a |

## claude-scripted-steer

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| scripted Claude strict steering > delivers two FIFO steers with distinct message identities | Stable | Matched 3/3 | n/a |
| scripted Claude strict steering > keeps next-priority guidance in one turn ahead of a paused future queue | Stable | Matched 3/3 | n/a |

## claude-scripted-permissions

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| scripted Claude permissions > [TLV5-PERM.07-CLAUDE-SCRIPTED-01] keeps permission history inert after a server restart | Stable | Matched 3/3 | n/a |
| scripted Claude permissions > answers AskUserQuestion through the permission channel | Stable | Matched 3/3 | n/a |
| scripted Claude permissions > executes Bash with alwaysAllow=false | Stable | Matched 3/3 | n/a |
| scripted Claude permissions > executes Bash with alwaysAllow=true | Stable | Matched 3/3 | n/a |
| scripted Claude permissions > keeps bypass after a restart and explains the removal check Claude Code still raises | Stable | Matched 3/3 | n/a |
| scripted Claude permissions > records a denied Bash result without executing the command | Stable | Matched 3/3 | n/a |
| scripted Claude permissions > renders and decides one exact permission occurrence safely through the CLI | Stable | Matched 3/3 | n/a |

## shell-deferred-surrogates

| Title | Original | Native | Old oracle on native deviations |
| --- | --- | --- | --- |
| refuses an ill-formed Shell queue create before execution | Stable | Matched 3/3 | n/a |
| refuses an ill-formed Shell queue edit before execution | Stable | 2/3 passing samples differ (reordering) | matched |
| refuses persisted ill-formed Shell schedules after controller restart | Unstable (samples 2, 3 differ from 1) | Not classified | n/a |

## Changed Positions

### queue-lifecycle: queue lifecycle > interrupts and sends without assigning a false failure to the successor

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

### queue-lifecycle: queue lifecycle > stops an actively draining entry without dispatching its queued successor

- Socket 1: Original 1 `[17,17)` vs. Original 2, 3 `[17,18)`
  - Original 1: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-messages",3,3]],[18,["{{chatId1}}","chat-messages",4,4]]]`
  - Original 2, 3: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]],[19,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original 1 `[23,24)` vs. Original 2, 3 `[24,24)`
  - Original 1: `[[21,["{{chatId1}}","chat-activity-updated","complete"]],[22,["{{chatId1}}","agent-run-finished","finished"]],[23,[null,"settings-changed"]],[24,["{{chatId1}}","chat-processing-updated","running"]],[25,["{{chatId1}}","chat-activity-updated","working"]]]`
  - Original 2, 3: `[[22,["{{chatId1}}","chat-activity-updated","complete"]],[23,["{{chatId1}}","agent-run-finished","finished"]],[24,["{{chatId1}}","chat-processing-updated","running"]],[25,["{{chatId1}}","chat-activity-updated","working"]]]`

### queue-lifecycle: queue lifecycle > treats repeated Stop commands after terminal settlement as already idle

- Socket 1: Original 1 `[17,18)` vs. Original 2 `[17,17)`
  - Original 1: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,[null,"settings-changed"]],[18,["{{chatId1}}","chat-messages",3,3]],[19,["{{chatId1}}","chat-messages",4,4]]]`
  - Original 2: `[[15,["{{chatId1}}","chat-processing-updated","running"]],[16,["{{chatId1}}","chat-activity-updated","working"]],[17,["{{chatId1}}","chat-messages",3,3]],[18,["{{chatId1}}","chat-messages",4,4]]]`
- Socket 1: Original 1 `[24,24)` vs. Original 2 `[23,24)`
  - Original 1: `[[22,["{{chatId1}}","chat-activity-updated","complete"]],[23,["{{chatId1}}","agent-run-finished","finished"]],[24,[null,"ws-pong"]],[25,["{{chatId1}}","chat-processing-updated",null]]]`
  - Original 2: `[[21,["{{chatId1}}","chat-activity-updated","complete"]],[22,["{{chatId1}}","agent-run-finished","finished"]],[23,[null,"settings-changed"]],[24,[null,"ws-pong"]],[25,["{{chatId1}}","chat-processing-updated",null]]]`

### shell-deferred-surrogates: refuses an ill-formed Shell queue edit before execution

- Socket 1: Original `[49,50)` vs. Native 1 `[49,49)`
  - Original: `[[47,["{{chatId2}}","chat-messages",2,2]],[48,["{{chatId2}}","chat-session-created"]],[49,[null,"settings-changed"]],[50,["{{chatId2}}","chat-messages",3,3]],[51,["{{chatId2}}","chat-messages",4,4]]]`
  - Native 1: `[[47,["{{chatId2}}","chat-messages",2,2]],[48,["{{chatId2}}","chat-session-created"]],[49,["{{chatId2}}","chat-messages",3,3]],[50,["{{chatId2}}","chat-messages",4,4]]]`
- Socket 1: Original `[54,54)` vs. Native 1 `[53,54)`
  - Original: `[[52,["{{chatId2}}","chat-messages",5,5]],[53,["{{chatId2}}","chat-activity-updated","complete"]],[54,["{{chatId2}}","chat-processing-updated",null]],[55,["{{chatId2}}","chat-activity-updated","complete"]]]`
  - Native 1: `[[51,["{{chatId2}}","chat-messages",5,5]],[52,["{{chatId2}}","chat-activity-updated","complete"]],[53,[null,"settings-changed"]],[54,["{{chatId2}}","chat-processing-updated",null]],[55,["{{chatId2}}","chat-activity-updated","complete"]]]`
- Socket 1: Original `[49,50)` vs. Native 2 `[49,49)`
  - Original: `[[47,["{{chatId2}}","chat-messages",2,2]],[48,["{{chatId2}}","chat-session-created"]],[49,[null,"settings-changed"]],[50,["{{chatId2}}","chat-messages",3,3]],[51,["{{chatId2}}","chat-messages",4,4]]]`
  - Native 2: `[[47,["{{chatId2}}","chat-messages",2,2]],[48,["{{chatId2}}","chat-session-created"]],[49,["{{chatId2}}","chat-messages",3,3]],[50,["{{chatId2}}","chat-messages",4,4]]]`
- Socket 1: Original `[57,57)` vs. Native 2 `[56,57)`
  - Original: `[[55,["{{chatId2}}","chat-activity-updated","complete"]],[56,["{{chatId2}}","agent-run-finished","finished"]],[57,["{{chatId2}}","chat-execution-control-updated",1]],[58,["{{chatId2}}","chat-activity-updated",null]]]`
  - Native 2: `[[54,["{{chatId2}}","chat-activity-updated","complete"]],[55,["{{chatId2}}","agent-run-finished","finished"]],[56,[null,"settings-changed"]],[57,["{{chatId2}}","chat-execution-control-updated",1]],[58,["{{chatId2}}","chat-activity-updated",null]]]`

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
