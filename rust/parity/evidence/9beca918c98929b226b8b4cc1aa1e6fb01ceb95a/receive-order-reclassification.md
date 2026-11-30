# Receive-Order Reclassification

Reprojected 67 passing retained native samples across 23 lane/title pairs.
Registry and original goldens: `9beca918c`. Most rechecks used the `2e12c8c69` release; the
Local queue captures used `2d5b424dd`, and Local Codex Reload used its barrier-on release capture.
The normalized inputs retain full broadcasts and receive order, not correlated reply bodies or raw IDs.
This classifies the listed observations; it is not a new full trace parity run.

| Lane | Accepted | Remain Open |
| --- | ---: | ---: |
| local | 6 | 2 |
| controller-dials | 6 | 1 |
| worker-dials | 8 | 0 |

## Remain Open

- #5 local: `delegated-start-progress.test.ts` > delegated startup progress > retains the accepted child and returns its failed turn when compaction exhausts retries (3/3 samples): `$.broadcasts["[\"{{chatId2}}\",\"chat-messages\"]"]["1"][4].messages[0].message.content`.
- #8 local: `codex-scripted-ledger.test.ts` > [TLV5-L10.02-CODEX-SCRIPTED-01] reloads only the bound Codex thread without duplicating the frozen prefix (1/1 samples): `$.chatOrder["chat-activity-updated"]["1"]["{{chatId1}}"]`.
- #15 controller-dials: `codex-scripted-ledger.test.ts` > [TLV5-L10.02-CODEX-SCRIPTED-01] reloads only the bound Codex thread without duplicating the frozen prefix (2/3 samples): `$.chatOrder["chat-activity-updated"]["1"]["{{chatId1}}"]`.

The delegated failure notice adds compaction error text. One native capture also includes six later
parent-chat frames beyond the original capture; the exact shared observation window still shows the
child payload difference. The Codex Reload captures omit one running processing frame and one
complete activity frame; the controller-dials omission is intermittent.

## Accepted Interleaving

These observations are instances of ADR-033, not additional trace exclusions or approved payload changes.

- #1 local: `queue-lifecycle.test.ts` > queue lifecycle > interrupts and sends without assigning a false failure to the successor: version-guarded queue control.
- #2 local: `inter-agent-messaging.test.ts` > inter-agent messaging > drops queued control input on restart without redispatching durable request evidence: cross-chat.
- #3 local: `inter-agent-messaging.test.ts` > inter-agent messaging > keeps Stop usable while a message waits for a target turn that cannot be steered: cross-chat.
- #4 local: `inter-agent-messaging.test.ts` > inter-agent messaging > routes an assistant command through a hidden target turn with durable audit notices: cross-chat.
- #6 local: `delegated-start-progress.test.ts` > delegated startup progress > stops compaction promptly and reports interruption for the accepted child: cross-chat.
- #7 local: `garcon-child-results.test.ts` > delegated snapshot turns and results > reports user-stop for the exact delegated child turn: cross-chat.
- #9 controller-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > broadcasts the triggering assistant row before the immediate self-send outcome: independent notice placement.
- #10 controller-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > drops queued control input on restart without redispatching durable request evidence: independent notice placement.
- #11 controller-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > keeps Stop usable while a message waits for a target turn that cannot be steered: cross-chat.
- #12 controller-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > routes an assistant command through a hidden target turn with durable audit notices: independent notice placement.
- #13 controller-dials: `garcon-child-results.test.ts` > delegated snapshot turns and results > reports chat-deleted for the exact delegated child turn: session-created commutes with rows.
- #14 controller-dials: `garcon-child-results.test.ts` > delegated snapshot turns and results > restart preserves the child but loses its pending callback without replaying either turn: session-created commutes with rows.
- #16 worker-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > broadcasts the triggering assistant row before the immediate self-send outcome: independent notice placement.
- #17 worker-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > drops queued control input on restart without redispatching durable request evidence: independent notice placement.
- #18 worker-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > keeps Stop usable while a message waits for a target turn that cannot be steered: cross-chat.
- #19 worker-dials: `inter-agent-messaging.test.ts` > inter-agent messaging > routes an assistant command through a hidden target turn with durable audit notices: independent notice placement.
- #20 worker-dials: `delegated-start-progress.test.ts` > delegated startup progress > preserves committed preparation rows across a crash without replaying startup: late settings broadcast.
- #21 worker-dials: `garcon-child-results.test.ts` > delegated snapshot turns and results > restart preserves the child but loses its pending callback without replaying either turn: session-created commutes with rows.
- #22 worker-dials: `transcript-write-fence-isolation.test.ts` > transcript write-fence isolation > releases execution after a provider-row write fails during a turn: settings capture suffix.
- #23 worker-dials: `transcript-write-fence-isolation.test.ts` > transcript write-fence isolation > releases execution after a run-ended write fails during a turn: settings capture suffix.
