# Workflow engine

Write workflows in **Lua**, simulate a scenario without side effects, and inspect the graph of a real run. Rust owns permissions, scheduling, durable evidence and executor dispatch. The graph shows what happened; edit the Lua source to change the workflow. A new review pass forks a chat at a chosen checkpoint rather than continuing an earlier chat in place.

A workflow connects ordinary Garcon chats, literal Shell commands and user decisions. It does not require Git, a PR, a particular AI provider or a shared checkout. A script says what may happen. A scenario says which inputs and outcomes to assume. A run records what did happen.

Open **Workflows** from the workbench's add-tab menu or the mobile navigation. The library lists templates, drafts, published definitions and existing runs. Use the search field to narrow the visible lists, or open a published definition to pick an exact revision. **Use template** copies the source and sample scenario into an editable local draft. The Auto-review template can be simulated without GitHub access or an agent. Copying a template does not launch a run, connect a repository or enable a trigger.

Run a second simulation to compare it with the previous trace in the same editor. **Inspect first change** selects the operation in the current trace; expand **Compare inputs and result** to see both records. Editing source or scenario inputs marks existing evidence stale. If the scenario changed while an answer was pending, simulate again before answering it.

The editor outline lists files and validated actions. When validation supplies a declaration location, select the action to jump there. **Insert Lua snippet** adds ordinary source at the caret and can be undone in one step. In the revision picker, **Compare with revision** displays the source changes without changing which revision Start would use. A linked draft can also compare its source with the pinned revision when publishing.

Closing the editor keeps the saved draft in the Workflows library. Reopen or duplicate it there, or delete it after closing the editor. Drafts and scenarios are local to this browser and cleared on logout; published revisions and run evidence remain on the controller.

## Workflow versions

A bundle without `semanticsVersion` uses `garcon-workflows/1 lua-5.4`.
The version is part of a v2 bundle's identity. Publishing a new revision
does not change a run's pinned version or journal.

`garcon-workflows/2 lua-5.4` uses `name` rather than `id` for declared steps.
The name still keys fixtures, budgets and trace nodes. `workflow.name` remains
the display title. V1 keeps the original syntax and fork source lists.

V2 simulation is available without live rollout. During rollout, a controller
started with `GARCON_WORKFLOW_V2_LIVE=1` accepts manual v2 launches from the
browser. The agent command settings govern producer scripts separately;
they are not a grant for user-authored workflows. V2 definitions declaring
producer signals cannot start while emit-only evaluation is disabled.
Schedules and PR triggers need the independent `GARCON_WORKFLOW_V2_AUTOMATIC=1`
rollout, a trusted browser grant, and approved non-bypass settings.

In v2, `wf.run_id` identifies the entire run. A successful agent result has
`text`, `chat_id` and an opaque `checkpoint`. Use that checkpoint, never the
chat ID, to fork an exact result. Simulation produces distinct synthetic
addresses for different operations; these are not live chat links.

On a declared producer, `agent:each_signal(signal, data, callback)` starts
one callback per accepted item and returns ordered `{key, value}` results.
`agent:collect_signals(signal, data)` instead returns ordered `{key, data}`
after the producer succeeds and intake closes. Use `wf:each` for multiple
named subscribers of one producer.

`wf:sleep_until(instant)` accepts an ISO timestamp with a timezone and
up to millisecond precision. The deadline is normalized before it becomes
part of the operation. Simulation advances past the wait only when a matching
`timerFired` fixture is supplied. Timers do not use launch budget.

`list_chats { filter, limit, offset }` returns the current matching chat
summaries and a page cursor. `wf:checkpoint(chat_id)` captures a settled native
point from a workspace chat and returns an opaque checkpoint for `:fork`.
Capture is refused if there is no exact forkable point. Both operations record
their result once; replay does not re-list chats or capture a newer tip.
Simulation needs explicit workspace fixtures for both.

`search_transcripts(query, options)` uses the workspace search index and
returns a bounded page with index coverage. `read_chat(chat_id, options)`
returns a bounded tail or a window around `ordinal`, with the exact
`transcript_view_id`. You can pin that view in the request. Replay uses the
recorded page or window even if the transcript or search index changes.

`send_message(chat_id_or_ids, body)` delivers or queues a message as the
workflow run. The result contains one ordered receipt per recipient.
Definite partial delivery can be inspected by the workflow; uncertain
delivery pauses it with the receipts retained. Replay does not send again.

`send_message`, `resume_agent`, and `schedule` refuse existing chats in
command-executing modes. Normal conversations and non-executing Notes
remain eligible subject to the usual checks. Command execution requires a
declared Shell action in the approved workflow.

`resume_agent(chat_id, prompt)` admits a turn in an existing conversation,
using its current settings and one launch credit. Its receipt identifies
the chat and accepted turn, not its eventual answer.
`stop_agent(chat_id, turn_id)` addresses that exact turn, never a replacement.
Omitting `turn_id` captures the current attempt once under the existing chat
control rules. When idle it returns an idle receipt. An uncertain control
is retained for inspection and is not reissued.

`tickets.list`, `tickets.read`, `tickets.history`, and ticket mutations
use the browser principal who approved the run and the ticket store pinned
at Start. Ticket creation needs an explicit `project`. The operation ID
is derived from the workflow attempt; no script-supplied retry key is needed.
Replay uses recorded results and never repeats a mutation.

`schedule(chat_id, {after = "4h", busy = "skip", body = "..."})` creates a
prompt schedule for an existing chat. Use `at` instead of `after` for an
absolute time on a minute boundary. The call returns `schedule_id`,
`next_run_at`, and `busy`, not a workflow timer or an agent answer. A saved
prompt is independent of the run; manage it in Schedules. An uncertain
save retains the exact schedule ID without creating another schedule.

`start_agent(declared_agent, data)` starts the declared agent with its
approved settings and charges one launch. Unlike `:run`, it returns
`{chat_id, turn_id}` as soon as the exact admission is recorded, not when
the turn finishes. It returns no checkpoint. The admitted chat continues
independently; use the chat's Stop control after the workflow has recorded
admission. In simulation an `agentStarted` fixture produces synthetic IDs.

When a simulation pauses on a workspace read, enter a synthetic result for that operation. Search evidence includes the index coverage and page bounds; a chat window includes the transcript view, ordered messages and truncation flag. The fixture form validates the result shape without reading any real chat. Use synthetic content in saved scenarios.

Workspace fixtures can refer to a simulated chat returned earlier by the
workflow. Copy its exact `sim:sim/...` address into the result's `chatId`
field (or the corresponding window or recipient field). For an exact Stop,
use the simulated turn ID returned for that same chat. Simulation rejects
unissued addresses, and these addresses cannot name live chats.

## A V1 example

The following complete entry uses ordinary Lua control flow and Garcon's action constructors. Loading a declaration performs no work. Defaults, including executor and permission mode, are resolved and shown before launch.

```lua
local writer = agent {
  id = "write", prompt = "Draft a release note about the supplied topic."
}
local fixer = agent {
  id = "fix", fork_sources = { "write", "fix" },
  prompt = "Revise the draft using the supplied feedback."
}
local review = user_decision {
  id = "review", prompt = "Approve the note or request edits.",
  choices = {
    { id = "approved" },
    { id = "changes_requested", fields = { feedback = "text" } }
  }
}

return workflow {
  name = "Review a release note",
  inputs = { topic = "text" },
  run = function(wf, inputs)
    local draft = writer:run { topic = inputs.topic }
    while true do
      local verdict = review:ask { text = draft.text }
      if verdict.choice == "approved" then return draft end
      draft = fixer:fork(draft.checkpoint, { feedback = verdict.feedback })
    end
  end
}
```

**Read the trace:** first approval creates one chat and no fix. Reject twice, then approve: Write creates A; the first Fix forks A into B; the second Fix forks B into C. The result is C. The feedback is the human decision's text, not part of A's checkpoint. A later human message in A never enters B. To fork a particular earlier draft instead, keep its completion in a separate Lua variable and pass *that* checkpoint. Two parallel draft chains do not share a mutable "latest draft."

The choice array is also the display order. An accepted answer contains `choice` plus only the validated fields of that choice. A successful agent result contains `text` and a host-minted `checkpoint`; a command result instead exposes its exit and bounded output. For an agent, Garcon sends the declared prompt followed by a `Workflow input (JSON):` section when the argument record is nonempty. For a Shell command, the record is an environment value, never substituted into the script. Use non-secret input: the data is visible in the trace and to the selected agent or command.

A review can have any number of passes without the author guessing a number in advance. That is not permission to run forever: a finite launch budget limits new work. At exhaustion retain the pending operation, feedback and checkpoint, report **needs attention**, and issue no further effect. Approving a final draft is different from exhausting a budget. An unknown, failed or stopped turn is not a verdict the script can accidentally treat as approval.

### Choosing exactly what to fork

`fork_sources` is an allowlist of *declarations*, not an instruction to pick their latest chat. The first argument of `:fork` selects one *completion*. These two fixes are siblings. Neither includes the other fix or a human message sent after the saved checkpoint:

```lua
local first = writer:run { topic = inputs.topic }
local revised = fixer:fork(first.checkpoint, { feedback = "Add an example." })
local simpler = fixer:fork(revised.checkpoint, { feedback = "Shorten it." })
local fuller = fixer:fork(revised.checkpoint, { feedback = "Explain the example." })
return { short = simpler.text, long = fuller.text }
```

For another pass on the shorter draft, pass `simpler.checkpoint`. For a return to the original, pass `first.checkpoint`. No lookup depends on names like "latest", on the selected browser tab, or on what happened to finish last.

### Source reference

| Form | Meaning |
| --- | --- |
| `agent { id, prompt, ... }` | Declare a prompt and allowed settings. `:run(data)` starts a fresh chat; `:fork(checkpoint, data)` starts a new native chat at that exact point. A successful result has `text` and `checkpoint`. |
| `shell { id, script, ... }` | Declare literal Shell source. `:run(data)` supplies one JSON record in `GARCON_WORKFLOW_INPUT_JSON`, not one variable per key. A confirmed result has `exit_code`, `output` (standard output) and `complete`. |
| `user_decision { id, prompt, choices }` | `:ask(data)` waits for one human choice. Each ordered choice declares its own required fields. A field cannot shadow `choice`. |
| `wf:parallel { name = function() ... end, ... }` | Start named sibling branches. Return a table indexed by branch name after all finish. The name identifies a branch within *this invocation*, not all calls to that function. |
| `wf:each { producer, data, signal, consumers }` | Register named consumers before starting a producer. Each occurrence has its own item key; collection preserves intake order within each subscriber. |
| `require("lib.review")`, `bundled_text("prompts/review.txt")` | During load only, read `lib/review.lua` or exact prompt text from the captured file manifest. No search path, host filesystem or dependency downloads. |

Declare workflow inputs, choice fields and signal payload fields using `text`, `number`, `boolean` or `json`. Agent declarations may name `executor_id`, `project_path`, `agent_id`, `model`, `permission_mode`, `thinking_mode`, `api_provider_id` and `model_endpoint_id`. These settings are not arguments to an invocation. In particular, putting a field called `permission_mode` in the data record cannot change permissions.

Use `shell { script=... }` for a literal command. An agent declaration cannot select a command-executing Shell mode, even through inherited launch settings. Preview refuses the selection rather than interpreting an agent prompt or its data as a script.

A source bundle names one entry and contains at most 64 UTF-8 files, with 1 MiB total across paths and file contents. Paths are slash-separated, relative to the selected root, and at most 512 UTF-8 bytes. Include helpers and prompt files explicitly. The digest covers the entry path and each path's exact contents: even a line-ending edit changes the snapshot. Opening the same relative path on a different executor does not authorize a switch to that executor.

When a JSON input passes through Lua, records remain records and arrays remain arrays, including empty ones. A newly authored empty Lua table has no keys to distinguish the two shapes: as a nested JSON value or a return value, `{}` becomes `[]`. At a call site that requires a record, such as `writer:run {}`, it means an empty argument record.

Each evaluation has independent safety limits: 10 seconds, 100 million Lua instructions, 64 MiB of Lua heap, 512 call frames, 1,000 operations, 1,000 branches and 1,000 signal items per producer. The host also limits retained declarations to 1 MiB, individual data values to 256 KiB and trace data to 2 MiB. Literal Shell input has a separate 16 KiB UTF-8 JSON limit so it fits in one environment variable. Increasing a run's launch budget does not raise any of these limits.

Simulation accepts inputs and individual fixtures of at most 256 KiB, with at most 1,024 fixtures and 1 MiB of scenario data in total. These limits apply to decoded data, independently of the HTTP body limit. A workflow HTTP reply is limited to 8 MiB of encoded JSON. An oversized request is rejected, not truncated. If evaluation is busy, retry validation or simulation later; neither request can start a live run.

## What the graph means

| Term | Definition |
| --- | --- |
| Declaration | A stable ID and the allowed settings for an agent, command or user decision. Display names, source line numbers and canvas positions are not identities. |
| Operation | One invocation in one run: a branch path plus its sequence number. The same Fix declaration may have many operations. A retry is a distinct attempt at the same operation after definite failure, not a new review pass. |
| Trigger | The accepted event or prerequisite results that made an operation eligible. Eligibility is not proof of dispatch. A join waits for its specified group, not all work in the workspace. |
| Signal occurrence | Typed evidence from one exact managed attempt. One occurrence can independently feed multiple consumers. It is not an edge name or an instruction parsed out of old history. |
| Checkpoint | An opaque, run-scoped reference to the successful source attempt, chat, transcript view and inclusive ordinal. A simulated checkpoint cannot be used in a real run. |
| Point fork | A new chat inheriting one checkpoint. The source gets no turn. It copies neither files, authority nor future messages. A user decision and a Shell command cannot supply an agent checkpoint. |

```mermaid
flowchart LR
    A[Write A] --> R1{Review 1}
    R1 -->|changes requested| B[Fix B]
    A -. fork source .-> B
    B --> R2{Review 2}
    R2 -->|changes requested| C[Fix C]
    B -. fork source .-> C
    C --> R3{Review 3}
    R3 -->|approved| End([Return C])
```

A solid link is a cause; a dashed link is chat lineage. A prompt consumes only explicit inputs plus the chosen conversation. A run is an acyclic history of activations even when the program contains loops. Results can arrive in any order; the journal records which occurrence was accepted. A join combines results, not transcripts. Source location is navigation metadata: ten passes may all point to the same line.

## The web experience

To try the starter without starting any chats, open **Workflows → New workflow**, choose **Request changes twice** in **Simulation**, and run the scenario. Inspect the two Fix operations: each has a different fork source. Switch to the list to see the same operations in order. For a file-backed workflow, choose **New workflow from files**, select the owning executor and folder, list the entry and helpers, then **Capture files**. This freezes the captured bytes; it does not save unsaved Files buffers to disk.

**Workflow editor** means a source editor, not the graph builder formerly called Studio. New Workflow opens a Lua starter; Open selects a definition or file on its owning executor. The editor provides Lua highlighting, indentation, undo, find, keyboard save, line/column diagnostics and a list of errors that jumps to the relevant file and range. Keep the draft, selection, scroll and dirty state across tab switches. A diagnostic or background refresh must not move focus. Syntax highlighting is not validation; Rust validates the exact bundle. Conflicting saves preserve the local draft and expose comparison/reload/save-as choices. Source export contains authored files, never run inputs, grants or transcripts; literal secrets in source are still exported.

| Action | What the user gets | Can it do real work? |
| --- | --- | --- |
| Validate | Diagnostics and declared actions for this draft revision. No prediction of which path will run. | No |
| Simulate | Inputs plus synthetic responses for one scenario; a graph, chronological list, source locations and result, all marked **Simulation**. | No |
| Publish | An immutable definition revision available for future launches. Never changes an existing run. | No |
| Start / Test draft | A launch preview, then a separately identified **live run** of the published revision or exact draft. Test draft is not a simulation. | Yes, after authorization |

To launch an older release, open **Published workflows**, select the definition and revision, then choose **Start revision**. Preview uses that revision even if a newer one exists. Choose **Open as draft** instead to edit a copy; **Test draft** runs the copy, not the published revision.

If Start loses its reply, reopen the same draft or published revision, enter the same inputs and preview again. **Retry start** sends the original request, so a run that already started is returned rather than started again. Check the run list before discarding an unknown start: forgetting the request does not cancel the run. When the browser cannot save a retry record, it does not send a new Start. You can still stop an existing run.

**From text to simulation.** Start with a preset such as "approve immediately" or "request changes twice." Supply the initial input; the fake writer and fixer return scenario text and synthetic checkpoints. At a missing agent response, command exit, signal or decision, show the partial trace and request that specific value. Never invent success or ask a real provider. Allow changing a response and rerunning from the pinned draft; do not splice new answers into a previous trace. Show validation, running, awaiting fixture, complete, budget-limited, error and cancelled states separately. A new edit marks the previous trace stale; a slow response cannot overwrite a newer one or move a user's current selection. Simulation does not require a ready executor once the complete source bundle is available.

**Desktop and touch.** On a wide pane keep source and simulation side by side when space permits; on a narrow pane use Source / Simulation views. The result has Graph and List views with a shared selection and a detail inspector. The inspector shows inputs, decision or signal, result, cause, fork source and source line. Selecting a node can reveal its source; only an explicit navigation action moves the caret. The graph supports pan, zoom and fit, not dragging connections to rewrite Lua. Use the list for keyboard and screen-reader access and when a large graph exceeds the rendering budget. Distinguish simulation and live status by text and shape as well as color. Opening a live node may open its confirmed chat; a simulated node has no such link and no Stop, Retry or live-decision controls.

**A live run is a separate workspace surface.** Sidebar run links open the viewer, not an editable definition. Inspect past passes even while another branch is waiting. Show the pinned read-only source, not today's draft. Opening a chat and going Back restores the selected operation and viewport. Background runs continue when hidden. Simulation results must never appear in the live sidebar, transcript, run store or action endpoints.

**Tab visibility is per pane, not global focus.** On leaving a simulation or live graph, no nodes, controls, overlays, keyboard handlers or pointer targets may remain on the replacement tab. Another pane actually displaying a graph stays visible. Returning restores the draft or graph selection and camera without a focus jump. Moving, hiding or closing the view never stops a real run.

### Published revision automation

In the Workflows library, open a published workflow and select a revision. **Schedule revision** previews the fixed inputs, target, cadence, and maximum firings. Confirm that plan before enabling it. A later publication does not replace the pinned revision. Open the saved row from the library or Scheduled prompts; exhausted schedules can be deleted but not re-enabled. If the save reply is lost, check Scheduled prompts instead of creating another schedule.

**Pull request trigger** uses a connected repository and the selected revision. A legacy connection must be handed over explicitly before attaching a trigger. Handover preserves the history and does not enable a workflow. In the trigger dialog, **Load open pull requests**, choose a head, and select **Run once** to open the ordinary live preview with that observed head as input. This does not enable automation or post to GitHub. Automatic posting needs separate consent to the exact account shown in the preview. Its outcome is shown separately from the workflow result; refreshing an unknown outcome does not resend a comment.

## Execution contract

**Load, then run.** The load phase may construct action declarations and use bundled helpers; it cannot start work or inspect live resources. The run phase may call only those declarations. Inputs, prompts and keyed items can vary; action settings cannot smuggle in a different executor, folder, model route, permissions or literal Shell script. Pass command inputs as environment data, not script interpolation. Lua has no ambient filesystem, network, process, dynamic code loading, real clock or randomness. Use ordered iteration and bounded memory, instructions, results and branch expansion. A tight loop with no host call must still be interruptible outside the controller event loop. Failure/unknown/Stop cannot be caught in Lua and turned into success.

**Freeze source, not the world.** Capture the entry script, explicitly bundled helpers and prompt files from the selected executor or draft into one immutable content-addressed bundle. Pin its digest, versioned Lua/host semantics, inputs, resolved declarations and budgets. Edits, file moves or deletion of a published definition do not alter a run. An unsupported runtime version blocks rather than reinterpreting old code. This freezes neither the checkout, chat history, current grants nor external effects. Never read a remote path on Local, fetch an unapproved dependency at re-evaluation, or expose credentials through the bundle.

**Consent.** Preview shows every possible declared action, target and folder, applicable model/provider and effective permission mode (including inherited defaults), literal commands and allowed counts. It is not the simulated path. One explicit browser confirmation covers all displayed bypass actions and their limits; no per-step workaround or CLI flag. Bind consent to the run intent and exact bundle, inputs, targets, settings and limits. A wider budget or changed privileged settings requires fresh consent; revocation is respected at each admission. Private CLI and delegated executor principals cannot act as the human. A permission request from an agent is not a workflow decision.

Preview resolves effectful project folders on their selected executors and shows the resolved paths. An unchanged symlink or trailing slash can refer to the same folder; if a symlink later points somewhere else, consent for the original folder does not transfer. A workflow can use up to 64 distinct executor/folder selections. Decision-only workflows need no folder lookup.

**Journaled control flow.** Re-evaluate the pinned program from recorded immutable inputs and accepted results. Return matching recorded values to Lua without performing their effects. Suspend where evidence ends. For newly eligible operations, compare-and-commit the triggering evidence, branch identities, input digests and intents before dispatch. A mismatch on a previously recorded operation blocks the run; do not repair history by issuing a different call. Stable keyed branch paths, not sibling completion order, distinguish two parallel calls at the same source line. Persist externally observed order when the order is an input. Re-evaluation reconstructs control flow, not processes, chat turns or the process-local command ledger.

**Fan-out and joins.** Named parallel branches may consume the same input independently. The live-signal API also needs a named producer handle, declared signal schema/key, one consumer identity per subscription and an explicit close/collect boundary. Example: Research emits F-7 and F-9. Verify and Audit each receive both, giving four child operations. The same key and payload from that producer instance is a duplicate, including across retries; changed content is a conflict. Consumers can start before Research settles. Summary waits for confirmed close and all accepted keys, including queued or human-added keys. Zero items after confirmed close is a valid empty collection. A failed item, missing required text, lost output or unknown producer is not success. Only admitted live assistant envelopes from the exact managed turn or confirmed structured Shell outcomes count; copied history, quoted examples, tool results and late callbacks never emit work.

For example, declare `research = agent { id = "research", prompt = "Find issues.", signals = { finding = { text = "text" } } }` during load. Declare the verifier, auditor and summarizer as agents too. Inside `run`, `each` registers both callbacks before the host may launch Research; it returns only after intake closes and both groups settle. Results are grouped by subscriber and retain item keys in intake order.

```lua
local checked = wf:each {
  producer = research, data = { topic = inputs.topic }, signal = "finding",
  consumers = {
    verify = function(item) return verifier:run({ finding = item.data }).text end,
    audit = function(item) return auditor:run({ finding = item.data }).text end
  }
}
return summary:run { verified = checked.verify, audited = checked.audit }
```

A producer emits a signal at the end of a live assistant message, on its own line outside code fences. For the declaration above:

```xml
<garcon-workflow-signal signal="finding" key="F-7">{"text":"Missing example."}</garcon-workflow-signal>
```

Signal names begin with a lowercase ASCII letter and may contain lowercase letters, digits and underscores, up to 64 bytes. An item key has 1 to 256 UTF-8 bytes, without surrounding whitespace or control characters. These rules also apply in simulation. The payload must match the declaration. Consumers receive the item key and data; the collection for each consumer is an array of `{key, value}` records. In a simulation, submit a `signal` observation for the producer, not a real chat message. To finish intake, supply its successful final response and then a `close` observation. A temporarily empty list is not a close.

**Point forks.** A successful managed agent turn captures a checkpoint with the exact transcript view and inclusive ordinal. A workflow fork uses both fields when creating the child and admitting its first turn. Unlike an [ordinary fork](transcript-ledger-v5-design.md#123-fork), it requires a materialized native point on the source executor. Moving the source chat to a different project folder after preview invalidates the fork; it does not authorize a child in the new folder. A stale view, missing source, unsupported mode or unproved checkpoint cannot fall back to the current tip, a sessionless child or a different provider. Source authorization and the child's approved settings both apply. Forked writers sharing a checkout still see each other's file changes.

The [native point-fork suite](../integration-tests/tests/sacs/native-forking.test.ts) checks the actual first model request, not just the copied transcript:

| Provider in the scripted suite | Native point behavior |
| --- | --- |
| Claude; OpenCode on Linux | Verified on Local and both remote dial directions: the forked model received the selected source reply and not a later user turn. |
| Codex | Whole-session forking does not imply point support. It is not a workflow point-fork target in this version. |
| Direct OpenAI Responses, Direct Chat Completions, Direct Anthropic, Pi | The ordinary handoff path is not a native point fork and cannot substitute for one. |

Other providers are not covered by that native-fidelity test. Preview and admission use the selected executor's current capabilities. Simulation uses synthetic checkpoints, so even a completed simulation is not proof of native fork support.

**Operating a run.** Record a user's choice exactly once. Run-only additions reference declared capabilities, current authority and an explicit causal occurrence; they cannot change Lua, retroactively subscribe to old events or grant new privileges. Accept new item keys only before intake closes. Retry is explicit and requires definite failure; a lost browser reply is read back under the same operation ID. Stop first fences further admissions, then requests cancellation of the captured attempt(s); it is not proof of remote termination. Archive a settled run without deleting its source or evidence. If dispatch may have occurred, retain the identity and show **outcome unknown**: inspect the original executor/chat, do not automatically send another prompt. A reservation is not a confirmed chat link.

**Recovery has two exits from unknown.** If the existing execution protocol supplies trusted settlement for the exact reserved turn and checkpoint, record it once. A confirmed success resumes the blocked call; a proved failure follows the normal failure path without returning a Lua value. Otherwise an authorized user can abandon the run: preserve the unknown attempt and references, fence future work and terminate orchestration without certifying what happened remotely. A fresh run is a separate launch with a duplicate-effects warning. A human assertion, missing transcript row or matching prose is not proof of non-dispatch and cannot turn unknown into retryable failure.

An executor reconnect and a controller restart are different. While the controller and worker survive, a temporary link loss can still return complete evidence for the original turn. After a controller restart the chat transcript does not prove that exact turn's identity or complete signal intake. An attempt that may already have dispatched stays unknown; inspect it and abandon the run rather than resending it. A durable child chat proves a fork was created, not that its first prompt completed. A pending human decision, on the other hand, survives restart and can still be answered.

Live Preview checks each declared `fork_sources` pair against the resolved agent, source executor, route and known capability before starting the writer. A fork may not change the inherited agent or widen permissions. Some native anchors can be verified only at settlement; simulation always labels native fidelity unverified. Show whether Preview used the same bundle digest as the last simulation; changed bytes require a new preview, not a silent substitution. Each admitted effect attempt, including explicit retries, counts against the confirmed budget.

One live preview accepts up to 1,024 declared fork-source entries across the workflow and 256 KiB of estimated pair detail. If either limit is exceeded, narrow the declarations to the source actions the workflow actually forks. An incomplete list is never offered for approval.

The controller stores bundles, workflow operations and accepted evidence in the private workspace file `workflow-journal.sqlite`, separate from [per-chat ledgers](transcript-ledger-v5-design.md) and search. If the journal cannot open, live routes return `503 WORKFLOW_STORAGE_UNAVAILABLE`. Deletion of resources the journal may reference is refused; ordinary chat and source simulation remain usable. Preserve the journal for recovery rather than deleting it to clear an unknown outcome.

### Versioned run evidence

The controller migrates the private workflow journal from SQLite schema v1 to v2 in one transaction. It checks the original schema before writing, preserves existing runs, operation identities, receipts, checkpoints, and evidence, then checks the new schema and foreign keys before committing. Existing runs have manual origin and keep their original evaluator version. An unknown schema is not rewritten. An older controller cannot reopen the migrated journal.

In v2, a workflow timer records its absolute UTC deadline before waiting. It consumes an operation but no launch credit. An overdue timer can settle after a restart; duplicate wakes do not advance the journal. Stop fences pending timers. A workflow timer is part of an existing run, not a scheduled start.

A successful managed agent result records `chat_id` from the confirmed attempt, alongside its exact checkpoint. Workspace calls such as listing chats record their bounded results, not a native turn reservation or a launch charge. A workspace checkpoint capture commits the original chat, view, turn, ordinal, native anchor, and ownership epoch with its result. Replay never resolves a new point from the current chat. While the run is unarchived, its checkpoint protects the captured chat and executor from deletion.

The controller validates an entire producer signal batch against the pinned signal schema and live attempt before exposing it to workflow replay. A repeated key and matching data are a no-op; a conflicting key, invalid payload, or exhausted limit rejects that batch without affecting previously accepted items.

Run reads report a manual, schedule, or pull-request origin. `GET /api/v1/workflows/runs` accepts `origin=manual`, `origin=schedule`, or `origin=pullRequest`; the filter applies before pagination. A trusted scheduled start identifies a published revision and UTC slot of a specific schedule. A trusted pull-request start identifies the trigger, connection, pull request, and observed head. A lost reply to either start can be reconciled with its original receipt; retrying the receipt does not grant new authority or start another run.

### Published Workflow Schedules

In the browser, preview the exact published revision, fixed inputs, executor and launch budget together with the UTC cadence and maximum number of firings. A one-off allows one firing. Automatic starts are limited to trigger-eligible workflow semantics and non-bypass plans. Creation checks the preview again and records the approving browser account and credential revision; neither a chat prompt nor CLI can approve or edit this consent. Signing out does not revoke an enrolled schedule, but a changed account, credential revision, or authentication mode does. To change the revision, inputs, target, cadence, budget or allowance, pause or delete the old schedule, then preview and enroll a new one.

The scheduler claims a slot only in its own UTC minute. Missed slots never launch and do not spend allowance. A claimed slot spends one firing before admission; the same slot cannot create a second run. Pause, deletion and controller shutdown cancel admission that has not yet committed. For a committed run, use Stop in Workflows. Such runs are linked in schedule history and carry their schedule origin in Workflows. A schedule stays disabled after spending its final firing and retains executor and provider references until it is deleted.

An admission refusal pauses the schedule. Browser Enable rechecks the unchanged grant, and cannot enable an exhausted schedule. On restart the scheduler closes an interrupted admission against the original receipt without replaying it. A committed receipt links the existing run; a durable refusal pauses the schedule. If the journal still cannot establish the outcome, schedule history identifies the slot and no later slots run under that grant. Check Workflow runs before deleting or enrolling a replacement.

Scheduling a chat prompt from inside a workflow is different: it spends one launch credit at claim to save one future prompt for an existing chat, for manual and automatic runs alike. It must be a one-off with `busy=skip`. The destination must use a non-bypass permission mode and have ordinary scripts Off. Conversation and notes models are eligible; models that execute literal commands are refused at creation and again at dispatch. The scheduler rechecks the original chat view, ownership, executor and permission settings through execution admission, including after a controller restart. It skips a busy destination rather than queueing the prompt. A paused workflow-created prompt cannot be edited or re-enabled. This does not change ordinary prompt schedules or agent self-scheduling.

Executors own provider sessions, files and Shell. Local is a managed worker and both remote dial directions use the [same link](executor/transport.md). A database transaction cannot atomically perform a remote effect. Simulation has no access to that dispatch path.

## Design evidence

- The [pre-Rust operator guide](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/docs/workflows.md) and [research recipe](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/common/workflow-definition/fixtures/research.workflow.yaml) establish fan-out, evidence, execution certainty and intake closure. Port the behavior, not the YAML or the retired server. The [earlier PR delivery engine](https://github.com/cfal/garcon/pull/984) is not the product being ported.
- [Obelisk](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L65-L97) separates deterministic workflow logic from effectful activities; its [history matcher](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/crates/wasm-workers/src/workflow/event_history.rs#L1475-L1509) refuses a different operation at a recorded position. Borrow that separation, structured child work and the distinction between the dependency graph and an [individual trace](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L24-L53). Do not copy automatic activity retries: Obelisk requires idempotent activities. Garcon prompts and Shell effects are not generally idempotent.
- [n8n](https://github.com/n8n-io/n8n-docs/blob/1646ebd08ef07df7f85a02635e4bd96b5d0c3c95/docs/build/flow-logic/loop.md#L39-L57) distinguishes conditional back-edges from processing an item list. [ADK](https://google.github.io/adk-docs/agents/workflow-agents/loop-agents/) has an explicit loop body and exit; [Argo](https://argo-workflows.readthedocs.io/en/latest/walk-through/recursion/) can recursively instantiate a template. Lua expresses the same unknown depth with ordinary control flow. [Dagster map/collect](https://docs.dagster.io/api/dagster/dynamic) is the better precedent for keyed *width*, not review depth.
- [Graphviz DOT](https://graphviz.org/doc/info/lang.html) supplies useful visual direction, not authority to implicitly create a step. [Claude sessions](https://platform.claude.com/docs/en/agent-sdk/sessions) distinguish fork from resume; [LangGraph checkpoints](https://docs.langchain.com/oss/python/langgraph/use-time-travel) illustrate why replaying a workflow and copying conversation history are different operations.
