# Workflow engine

Write workflows in **Python**, simulate a scenario without side effects, and inspect the graph of a real run. Rust owns permissions, scheduling, durable evidence and executor dispatch. The graph shows what happened; edit the Python source to change the workflow. A new review pass forks a chat at a chosen checkpoint rather than continuing an earlier chat in place.

A workflow connects ordinary Garcon chats, literal Shell commands and user decisions. It does not require Git, a PR, a particular AI provider or a shared checkout. A script says what may happen. A scenario says which inputs and outcomes to assume. A run records what did happen.

Open **Workflows** from **More actions → Workflows**, the workbench add-tab menu or the mobile navigation bar when enabled under **Settings > Appearance > Mobile navigation bar**. The Workflows Library is the single place to create, open and manage workflows and browse runs. It lists templates, local drafts, saved workflows and existing runs, and the search field narrows the visible lists.

The Library header offers **New**, **From files** and **Import**. **New** opens a Python starter draft in the window where the Library is open. **Use template** copies a template's source and sample scenario into an editable local draft. The Auto-review template can be simulated without GitHub access or an agent. Copying a template does not launch a run, connect a repository or enable a trigger. **From files** opens the file-backed workflow dialog for the owning executor, folder, entry and helper files, then creates a draft that captures those files from that executor. Capture uses the selected executor, and a missing remote executor is never replaced by Local. **Import** checks the file size before reading it, validates the workflow source and opens a fresh local draft that is not linked to a saved workflow. The file input resets after every attempt, and read failures or invalid sources leave drafts unchanged.

Select a saved workflow in the Library to open its details. The details panel selects the latest save automatically and validates that exact saved bundle. The latest save is shown first and labelled **Latest save**. **History** is collapsed by default. Older saves show their name, relative order such as **1 save earlier**, and a short digest, with the full digest available. History has no saved timestamp, so Garcon shows order rather than invented dates. Each save keeps its own revision identity even when its digest matches an earlier save.

Selecting an earlier save labels it **Selected earlier save** and states that runs, schedules and pull request triggers use that save. The panel offers **Compare saves** between the selected save and another save, **Run this earlier save** with an explicit earlier-save context, and **Edit as copy** to open an unlinked draft. **Restore this save…** opens an explicit restore review that shows the prior save and the current latest save with their source diff. **Restore into draft** opens a draft from the earlier source, and saving it creates a new save on top of the latest save. Nothing is overwritten. The panel also offers **Schedule this save** and **Pull request trigger** for the selected save. For the latest save, **Edit latest save** opens a linked draft and **Run latest save** runs the saved launch flow. A pending start recovery uses its exact pinned save even after the head advances.

Run a second simulation to compare it with the previous trace in the same editor. **Inspect first change** selects the operation in the current trace; expand **Compare inputs and result** to see both records. Editing source or scenario inputs marks existing evidence stale. If the scenario changed while an answer was pending, simulate again before answering it.

The editor outline lists files and validated actions. When validation supplies a declaration location, select the action to jump there. **Insert Python snippet** adds ordinary source at the caret and can be undone in one step. In saved workflow details, **Compare saves** displays source changes between the selected save and another save without changing the selection. The Save dialog can compare the draft with its linked saved version.

Closing the editor keeps the local draft in the Workflows Library. Reopen, duplicate or delete it there. Drafts and scenarios are local to this browser and cleared on logout or a confirmed account change. Saved workflow versions and run evidence remain on the controller. A temporary connection loss keeps local drafts. A confirmed account change closes open workflow dialogs and clears in-memory workflow state.

## Setup and launch

The controller runs the [built-in evaluator](cli.md#python-evaluator) for workflow code. Signal producers and chat scripts use the evaluator on their own executor. Validate and simulate with live execution disabled. Both controller switches default off.

- Set `GARCON_WORKFLOW_LIVE=1` for browser-confirmed manual starts. A closed gate reports `workflow-live-disabled`. Review every destination and launch budget. Manual forks use the approved destination settings (`ApprovedDestination`).
- Also set `GARCON_WORKFLOW_AUTOMATIC=1` for schedule and pull request enrollment and automatic launches. Pin a saved revision, confirm it in the browser and use a uniform non-bypass agent permission mode with ordinary scripts Off. Automatic forks cannot exceed source authority (`SourceCeiling`).
- Either path with declared signals also needs both workspace agent commands and scripts enabled for emit-only evaluation (`workflow-live-emit-disabled` if closed). Agent command settings alone never approve a workflow. Closing admission leaves Stop and evidence processing available.

## Write workflow.py

Use the Monty subset of Python. Each bundle requires `semanticsVersion` set to `garcon-workflows/3 monty-1.7.0`. Capture supplies it. The digest covers the tag, entry and sorted paths with their content hashes. Missing or different tags cannot run. Capture at most 64 files and 1 MiB including canonical relative paths of up to 512 bytes each. Use absolute imports of captured Python helpers only. In the entry module at load time, `bundled_text("prompts/review.txt")` reads a captured UTF-8 file.

Declare unique action names, which key fixtures and budgets. Register exactly one entry coroutine. Inputs and decision fields support `text`, `number`, `boolean` and `json`. Reserve `choice` for the selected ID. Use [script data types](garcon-script.md) for ordinary values.

```python
writer = agent(name="write", prompt="Draft a short release note.")
fixer = agent(name="fix", prompt="Apply the requested changes.")
review = user_decision(
    name="review",
    prompt="Approve the draft?",
    choices=[{"id": "approve"}, {"id": "revise", "fields": {"feedback": "text"}}],
)

async def run(wf, inputs):
    draft = await wf.run(writer, {"topic": inputs["topic"]})
    while True:
        answer = await wf.ask(review, {"text": draft["text"]})
        if answer["choice"] == "approve":
            return {"text": draft["text"]}
        draft = await wf.fork(fixer, draft["checkpoint"], {"feedback": answer["feedback"]})

workflow(name="Release note", inputs={"topic": "text"}, run=run)
```

Each revision forks the most recent draft. Use `await wf.fork(fixer, original["checkpoint"], data)` with a saved first result to restart from the same point instead.

Agents accept `executor_id`, `project_path`, `agent_id`, `model`, `permission_mode`, `thinking_mode`, `api_provider_id`, `model_endpoint_id`, `script_permissions` and `signals`. Child scripts default to Off. Custom rules deny omitted permissions. Producers require Off. For a literal command, declare `check = shell(name="check", script="pwd")` with optional `executor_id` and `project_path`. Run it with `await wf.run(check, {})`. Shell receives data in `GARCON_WORKFLOW_INPUT_JSON` and returns `exit_code`, `output` and `complete`.

### Workspace operations

`wf.run_id` identifies the entire run. A successful agent result has
`text`, `chat_id` and, when confirmed, an opaque `checkpoint`. Use that checkpoint, never the
chat ID, to fork an exact result. Simulation produces distinct synthetic
addresses for different operations; these are not live chat links.

On a declared producer, `await wf.each_signal(producer, signal, data, callback)` starts
one callback per accepted item and returns ordered `{key, value}` results.
`await wf.collect_signals(producer, signal, data)` instead returns ordered `{key, data}`
after the producer succeeds and intake closes. Use `await wf.each(producer, signal, data, subscribers)` for multiple
named subscribers of one producer.

`await wf.sleep_until(instant)` accepts an ISO timestamp with a timezone and
up to millisecond precision. The deadline is normalized before it becomes
part of the operation. Simulation advances past the wait only when a matching
`timerFired` fixture is supplied. Timers do not use launch budget.

`await wf.list_chats(options)` returns the current matching chat
summaries and a page cursor. `await wf.checkpoint(chat_id)` captures a settled native
point from a workspace chat and returns an opaque checkpoint for `wf.fork`.
Capture is refused if there is no exact forkable point. Both operations record
their result once; replay does not re-list chats or capture a newer tip.
Simulation needs explicit workspace fixtures for both.

`await wf.search_transcripts(query, options)` uses the workspace search index and
returns a bounded page with index coverage. `await wf.read_chat(chat_id, options)`
returns a bounded tail or a window around `ordinal`, with the exact
`transcript_view_id`. You can pin that view in the request. Replay uses the
recorded page or window even if the transcript or search index changes.

`await wf.send_message(chat_id_or_ids, body)` delivers or queues a message as the
workflow run. The result contains one ordered receipt per recipient.
Definite partial delivery can be inspected by the workflow; uncertain
delivery pauses it with the receipts retained. Replay does not send again.

`send_message`, `resume_chat`, and `schedule` refuse existing chats in
command-executing modes. Normal conversations and non-executing Notes
remain eligible subject to the usual checks. Command execution requires a
declared Shell action in the approved workflow.

`await wf.resume_chat(chat_id, prompt)` admits a turn in an existing conversation,
using its current settings and one launch credit. Its receipt identifies
the chat and accepted turn, not its eventual answer.
`await wf.stop_chat(chat_id, turn_id)` addresses that exact turn, never a replacement.
Omitting `turn_id` captures the current attempt once under the existing chat
control rules. When idle it returns an idle receipt. An uncertain control
is retained for inspection and is not reissued. Workflows cannot
delete chats.

Every workflow ticket call takes one options dictionary, including
`await wf.tickets.list({})`. Use `await wf.tickets.comment_edit(options)`
and `await wf.tickets.comment_delete(options)` to change a comment. The
[ticket reference](garcon-script-reference.md#tickets) lists the fields for
these operations under `edit_comment` and `delete_comment`.
Use `wf.tickets.clear` for supported patch clears. Calls
use the browser principal who approved the run and the ticket store pinned
at Start. Ticket creation needs an explicit `project`. The operation ID
is derived from the workflow attempt; no script-supplied retry key is needed.
Replay uses recorded results and never repeats a mutation.

`await wf.schedule(chat_id, {"after": "4h", "busy": "skip", "body": "..."})` creates a
prompt schedule for an existing chat. Use `at` instead of `after` for an
absolute time on a minute boundary. The call returns `schedule_id`,
`next_run_at`, and `busy`, not a workflow timer or an agent answer. A saved
prompt is independent of the run; manage it in Schedules. An uncertain
save retains the exact schedule ID without creating another schedule.

`await wf.start_chat(declared_agent, data)` starts the declared agent with its
approved settings and charges one launch. Unlike `wf.run`, it returns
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

To try the starter without starting any chats, open the Workflows Library and choose **New**, choose **Request changes twice** in **Simulation**, and run the scenario. Inspect the two Fix operations. Each has a different fork source. Switch to the list to see the same operations in order. For a file-backed workflow, choose **From files**, select the owning executor and folder, list the entry and helpers, then **Create**. The draft captures those files from that executor. **Capture files** refreshes the captured bytes and does not save unsaved Files buffers to disk.

**Workflow editor** means a source editor, not the graph builder formerly called Studio. **New** opens a Python starter, **From files** creates a file-backed draft on its owning executor, and **Edit as copy** creates an unlinked draft from a saved workflow. The editor provides Python highlighting, indentation, undo, find, keyboard shortcuts, line/column diagnostics and a list of errors that jumps to the relevant file and range. Keep the draft, selection, scroll and dirty state across tab switches. A diagnostic or background refresh must not move focus. Syntax highlighting is not validation. Rust validates the exact bundle. The editor keeps a local draft in this browser automatically and distinguishes **Draft saved on this device** from **Saved to workspace**. Toolbar buttons and keyboard shortcuts use the same validity rules. No shortcut turns local draft persistence into a workspace save or starts a run. Conflicting saves keep the local draft and offer **Reload latest save** for comparison or **Save as copy**. Failed edits remain in the draft. When the same draft advances while a save is in flight, Garcon records only the acknowledged base. Newer edits stay unsaved, and the draft must be reviewed and validated before it can run. A stale success never starts a run automatically. When a save reply is lost, **Retry save** resends the identical request. **Discard unknown save** discards the unconfirmed attempt after reconciliation in the Workflows Library. Source export contains authored files, never run inputs, grants or transcripts. Literal secrets in source are still exported.

| Action | What the user gets | Can it do real work? |
| --- | --- | --- |
| Validate | Diagnostics and declared actions for this draft revision. No prediction of which path will run. | No |
| Simulate | Inputs plus synthetic responses for one scenario. A graph, chronological list, source locations and result, all marked **Simulation**. | No |
| Save | Stores the named, validated bundle as the first or next immutable save in the workspace. Existing runs and automation pins keep their saved version. Disabled for a stale manifest, invalid source or write in progress. A missing name prompts for one, and the first save shows its workspace scope. A clean linked save does nothing. | No |
| Save as copy | Stores a separate copy with its own workflow identity. The original workflow and its automation are unchanged. On success the editor links to the copy. | No |
| Run | Prepares the linked saved selection and uses the saved launch flow. With unsaved changes, explicitly choose **Save and run** or **Test draft**. A stale linked head offers **Reload latest save**, **Save as copy** or **Run this save**. | Yes, after authorization |
| Test draft | A launch preview, then a separately identified live test with real effects, recorded as a draft-test run. Simulation remains separate. | Yes, after authorization |

The interface uses Save and saved revisions. The API keeps the canonical `published` identity and `POST /api/v1/workflows/definitions/publish` route.

To run an older save, open the saved workflow in the Library and expand **History**. Select the save, then use **Compare saves** to review source changes, **Run this earlier save** or **Edit as copy**. Preview uses that exact save even if a newer one exists, and the launch is labelled as an earlier save. **Edit as copy** opens an unlinked draft. **Test draft** runs that draft as a live test. To apply older content to the same workflow, use **Restore this save…** and **Restore into draft**. Saving that draft creates a new save and leaves older saves in place.

If a start loses its reply, reopen the same draft or exact saved revision, enter the same inputs and preview again. **Retry start** sends the original request, so a run that already started is returned rather than started again. Check the run list before discarding an unknown start. Forgetting the request does not cancel the run. When the browser cannot save a retry record, it does not send a new start. You can still stop an existing run. A new start is not allowed while a prior start remains uncertain. Draft starts and saved starts keep separate retry records.

**From text to simulation.** Start with a preset such as "approve immediately" or "request changes twice." Supply the initial input; the fake writer and fixer return scenario text and synthetic checkpoints. At a missing agent response, command exit, signal or decision, show the partial trace and request that specific value. Never invent success or ask a real provider. Allow changing a response and rerunning from the pinned draft; do not splice new answers into a previous trace. Show validation, running, awaiting fixture, complete, budget-limited, error and cancelled states separately. A new edit marks the previous trace stale; a slow response cannot overwrite a newer one or move a user's current selection. Simulation does not require a ready executor once the complete source bundle is available.

**Desktop and touch.** On a wide pane keep source and simulation side by side when space permits; on a narrow pane use Source / Simulation views. The result has Graph and List views with a shared selection and a detail inspector. The inspector shows inputs, decision or signal, result, cause, fork source and source line. Selecting a node can reveal its source; only an explicit navigation action moves the caret. The graph supports pan, zoom and fit, not dragging connections to rewrite Python. Use the list for keyboard and screen-reader access and when a large graph exceeds the rendering budget. Distinguish simulation and live status by text and shape as well as color. Opening a live node may open its confirmed chat; a simulated node has no such link and no Stop, Retry or live-decision controls.

**A live run is a separate workspace surface.** Run links in the Library open the viewer, not an editable definition. The Library run section supports origin filtering, recent outcome links, run statuses, draft-test badges, schedule links, and older and newer pages. Inspect past passes even while another branch is waiting. Show the pinned read-only source, not today's draft. Opening a chat and going Back restores the selected operation and viewport. Background runs continue when hidden. Simulation results must never appear in the live sidebar, transcript, run store or action endpoints.

**Tab visibility is per pane, not global focus.** On leaving a simulation or live graph, no nodes, controls, overlays, keyboard handlers or pointer targets may remain on the replacement tab. Another pane actually displaying a graph stays visible. Returning restores the draft or graph selection and camera without a focus jump. Moving, hiding or closing the view never stops a real run.

### Saved revision automation

In the Workflows Library, open a saved workflow and select the save to automate. **Schedule this save** previews the fixed inputs, target, cadence and maximum firings. Confirm that plan before enabling it. A later save does not replace the pinned save. Schedule links in the Library and Scheduled prompts show **Uses latest save**, **Uses earlier save** with **Review & update**, **Checking save…**, or **Couldn't check the latest save** with **Retry**. Review shows the source changes, current and proposed program inputs, target and budget, the locked cadence and remaining firings, and earlier firings and refusals. It reopens the latest saved bundle and requires a fresh preview. Cancel leaves the original pin untouched. If the latest save changes during review, the proposed replacement is invalidated and refreshed. The checking and unavailable states do not block pause or stop. Open the saved row from the Library or Scheduled prompts. Exhausted schedules can be deleted but not re-enabled. If the save reply is lost, check Scheduled prompts instead of creating another schedule.

**Pull request trigger** uses a connected repository and the selected save. Before attaching a trigger to a connection with existing reviews, [confirm the handover](pull-request-reviews.md#independent-browsing-and-workflows). Check the GitHub login shown in the dialog. The same account must stay signed in on the selected executor from confirmation until Garcon commits the handover. If the account changes, refresh the connection and confirm again. Handover preserves review history and leaves automation off. Saving a workflow does not change an existing trigger. In the trigger dialog for the selected connection, a trigger not on the latest save shows **Uses earlier save** or **Uses a different save** with **Review & update**. Replacing an enabled trigger requires an explicit pause, then fresh preview and consent before enabling the replacement. A different pull request workflow definition requires an explicit **Review replacement**. See [workflow triggers](pull-request-reviews.md#independent-browsing-and-workflows) for the pin, pause and posting rules.

In the trigger dialog, **Load open pull requests**, choose a head, and select **Run once** to open the ordinary live preview with that observed head as input. This does not enable automation or post to GitHub. Automatic posting needs separate consent to the exact account shown in the preview. Its outcome is shown separately from the workflow result. Refreshing an unknown outcome does not resend a comment. Existing claims and accepted work remain on their original trigger identity when a trigger is updated.

## Execution contract

**Load, then run.** The load phase may construct action declarations and use bundled helpers; it cannot start work or inspect live resources. During the run, use the workflow methods directly with `await`. Task creation is reserved for the runtime. Inputs, prompts and keyed items can vary; action settings cannot smuggle in a different executor, folder, model route, permissions or literal Shell script. Pass command inputs as environment data, not script interpolation. Python has no ambient filesystem, network, process, dynamic code loading, real clock or randomness. Use ordered iteration and bounded memory, time, results and branch expansion. A tight loop with no host call must still be interruptible outside the controller event loop. Failure/unknown/Stop cannot be caught in Python and turned into success.

**Freeze source, not the world.** Capture the entry script, explicitly bundled helpers and prompt files from the selected executor or draft into one immutable content-addressed bundle. Pin its digest, versioned Python/host semantics, inputs, resolved declarations and budgets. Edits, file moves or deletion of a saved workflow do not alter a run. An unsupported runtime version blocks rather than reinterpreting old code. This freezes neither the checkout, chat history, current grants nor external effects. Never read a remote path on Local, fetch an unapproved dependency at re-evaluation, or expose credentials through the bundle.

**Consent.** Preview shows every possible declared action, target and folder, applicable model/provider and effective permission mode (including inherited defaults), literal commands and allowed counts. It is not the simulated path. One explicit browser confirmation covers all displayed bypass actions and their limits; no per-step workaround or CLI flag. Bind consent to the run intent and exact bundle, inputs, targets, settings and limits. A wider budget or changed privileged settings requires fresh consent; revocation is respected at each admission. Private CLI and delegated executor principals cannot act as the human. A permission request from an agent is not a workflow decision.

Preview resolves effectful project folders on their selected executors and shows the resolved paths. An unchanged symlink or trailing slash can refer to the same folder; if a symlink later points somewhere else, consent for the original folder does not transfer. A workflow can use up to 64 distinct executor/folder selections. Decision-only workflows need no folder lookup.

**Journaled control flow.** Re-evaluate the pinned program from recorded immutable inputs and accepted results. Return matching recorded values to Python without performing their effects. Suspend where evidence ends. For newly eligible operations, compare-and-commit the triggering evidence, branch identities, input digests and intents before dispatch. A mismatch on a previously recorded operation blocks the run; do not repair history by issuing a different call. Stable keyed branch paths, not sibling completion order, distinguish two parallel calls at the same source line. Persist externally observed order when the order is an input. Re-evaluation reconstructs control flow, not processes, chat turns or the process-local command ledger.

**Fan-out and joins.** Named parallel branches may consume the same input independently. The live-signal API also needs a named producer handle, declared signal schema/key, one consumer identity per subscription and an explicit close/collect boundary. Example: Research emits F-7 and F-9. Verify and Audit each receive both, giving four child operations. The same key and payload from that producer instance is a duplicate, including across retries; changed content is a conflict. Consumers can start before Research settles. Summary waits for confirmed close and all accepted keys, including queued or human-added keys. Zero items after confirmed close is a valid empty collection. A failed item, missing required text, lost output or unknown producer is not success. Only admitted live assistant envelopes from the exact managed turn or confirmed structured Shell outcomes count; copied history, quoted examples, tool results and late callbacks never emit work.

Subscribe before the producer starts. Each callback uses its own branch. A captured parent or sibling cannot issue calls on its behalf. For independent work use `await wf.parallel({"check": check_branch, "audit": audit_branch})` with one `async def` per member taking a branch argument. The result maps names to results in canonical name order.

```python
research = agent(name="research", prompt="Find issues.", signals={"finding": {"text": "text"}})
verify = agent(name="verify", prompt="Check the finding.")

async def consume(branch, item):
    result = await branch.run(verify, item["data"])
    return result["text"]

async def run(wf, inputs):
    return await wf.each(research, "finding", {}, {"verify": consume})

workflow(name="Check findings", run=run)
```

The subscribed assistant sends one complete block at a message edge outside Markdown fences. Only `emit_signal` is available. There is no ordinary script state or approval path.

```xml
<garcon-script>
emit_signal("finding", "F-7", {"text": "Missing example."})
</garcon-script>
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

**Operating a run.** Record a user's choice exactly once. Run-only additions reference declared capabilities, current authority and an explicit causal occurrence; they cannot change Python, retroactively subscribe to old events or grant new privileges. Accept new item keys only before intake closes. Retry is explicit and requires definite failure; a lost browser reply is read back under the same operation ID. Stop first fences further admissions, then requests cancellation of the captured attempt(s); it is not proof of remote termination. Archive a settled run without deleting its source or evidence. If dispatch may have occurred, retain the identity and show **outcome unknown**: inspect the original executor/chat, do not automatically send another prompt. A reservation is not a confirmed chat link.

**Recovery has two exits from unknown.** If the existing execution protocol supplies trusted settlement for the exact reserved turn and checkpoint, record it once. A confirmed success resumes the blocked call; a proved failure follows the normal failure path without returning a Python value. Otherwise an authorized user can abandon the run: preserve the unknown attempt and references, fence future work and terminate orchestration without certifying what happened remotely. A fresh run is a separate launch with a duplicate-effects warning. A human assertion, missing transcript row or matching prose is not proof of non-dispatch and cannot turn unknown into retryable failure.

An executor reconnect and a controller restart are different. While the controller and worker survive, a temporary link loss can still return complete evidence for the original turn. After a controller restart the chat transcript does not prove that exact turn's identity or complete signal intake. An attempt that may already have dispatched stays unknown; inspect it and abandon the run rather than resending it. A durable child chat proves a fork was created, not that its first prompt completed. A pending human decision, on the other hand, survives restart and can still be answered.

Preview reports native point capability per agent. Dispatch checks the exact source, executor, route, point and destination. Changed bytes need a fresh preview. Each admitted attempt, including explicit retries, counts against the budget.

The controller stores bundles, workflow operations and accepted evidence in the private workspace file `workflow-journal.sqlite`, separate from [per-chat ledgers](transcript-ledger-v5-design.md) and search. If the journal cannot open, live routes return `503 WORKFLOW_STORAGE_UNAVAILABLE`. Deletion of resources the journal may reference is refused; ordinary chat and source simulation remain usable. Preserve the journal for recovery rather than deleting it to clear an unknown outcome.

### Versioned run evidence

An empty journal initializes at schema 4. A validated schema 3 journal upgrades in place to schema 4. An incompatible journal reports `WORKFLOW_SCHEMA_INCOMPATIBLE`. Garcon cannot establish its references, so chat, provider and executor deletion stays fenced.

To retire an old development workspace, disable its triggers, settle active work and archive the entire workspace intact. Start the new controller with `GARCON_CONFIG_DIR` pointing to a fresh development directory. Never remove the journal from an existing workspace or reset chats, transcripts, tickets or schedules. Recreate drafts in Python, simulate, save new revisions and grant fresh consent. Old drafts and grants do not carry over.

A workflow timer records its absolute UTC deadline before waiting. It consumes an operation but no launch credit. An overdue timer can settle after a restart; duplicate wakes do not advance the journal. Stop fences pending timers. A workflow timer is part of an existing run, not a scheduled start.

A successful managed agent result records `chat_id` from the confirmed attempt, alongside its exact checkpoint. Workspace calls such as listing chats record their bounded results, not a native turn reservation or a launch charge. A workspace checkpoint capture commits the original chat, view, turn, ordinal, native anchor, and ownership epoch with its result. Replay never resolves a new point from the current chat. While the run is unarchived, its checkpoint protects the captured chat and executor from deletion.

The controller validates an entire producer signal batch against the pinned signal schema and live attempt before exposing it to workflow replay. A repeated key and matching data are a no-op; a conflicting key, invalid payload, or exhausted limit rejects that batch without affecting previously accepted items.

Run reads report a manual, schedule, or pull-request origin. `GET /api/v1/workflows/runs` accepts `origin=manual`, `origin=schedule`, or `origin=pullRequest`. The filter applies before pagination. A trusted scheduled start identifies a saved revision and UTC slot of a specific schedule. A trusted pull-request start identifies the trigger, connection, pull request, and observed head. A lost reply to either start can be reconciled with its original receipt. Retrying the receipt does not grant new authority or start another run.

### Saved Workflow Schedules

If the workspace changes while Garcon checks a workflow's latest save, an
older reply can still prove that a schedule or pull request trigger uses an
earlier save. A matching reply needs a fresh check before Garcon can say the
automation is up to date. Checking again leaves the automation and its
approved source untouched.

In the browser, preview the exact saved revision, fixed inputs, executor and launch budget together with the UTC cadence and maximum number of firings. A one-off allows one firing. Automatic starts are limited to trigger-eligible workflow semantics and non-bypass plans. Creation checks the preview again and records the approving browser account and credential revision. Neither a chat prompt nor CLI can approve or edit this consent. Signing out does not revoke an enrolled schedule, but a changed account, credential revision or authentication mode does.

To move a schedule to a newer save of the same workflow, use **Uses earlier save** and **Review & update**. The review reopens the latest saved bundle and requires a fresh preview. The schedule ID, workflow definition, name, enabled state, schedule kind, interval, end and outstanding anchor stay fixed. A one-off keeps its saved run time, and a recurring schedule keeps its first run time and interval. The maximum firings must equal the remaining firings, with at least one left and exactly one for a one-off. Spent schedules, including disabled ones, cannot be updated. A paused schedule with a past anchor or a slot in the current minute remains valid against its stored anchor. Garcon never resets the clock to make an unchanged anchor valid. Inputs, budget and execution target may be corrected or changed and are revalidated against the selected save and current executor and provider authority. No extra firings are granted. A new target or budget always requires fresh preview and approval. Cancel leaves the original pin untouched. If the latest save changes during review, the proposed replacement is invalidated and refreshed.

**Review & update** opens the **Update schedule** dialog for that schedule. The dialog starts from the stored prompt and shows a **Locked schedule** section with current and after-update values for cadence, next slot, end when recurring, and maximum firings, while the name and enabled state stay fixed. **Source changes** compares the currently pinned source with the new save. **Program inputs** shows current values, marks new inputs, accepts corrections and lists inputs the new save no longer declares. **Target and budget** shows executor, folder, agent and launch budget and accepts changes. Every proposal change invalidates the preview. **Preview update** checks the latest save and schedule snapshot, then previews the proposed plan. **Update schedule** requires explicit approval and sends the reviewed preview digest, the expected schedule collection revision and the expected pinned save. A creation preview cannot authorize an update. Garcon refuses the update if a firing is pending or in flight, shutdown began, or any slot, quota, generation, grant or reviewed save changed. If a firing wins the race, preview again. A newer save during review invalidates the preview and approval. Choose **Reload latest save** to review it and keep your edits. The review also lists earlier firings and refusals and warns that earlier accepted work keeps its original schedule and a firing already in progress may refuse the update. An uncertain update reply is checked with **Check schedule** before another attempt.

After durable confirmation only the workflow revision, inputs, budget and target change. The schedule identity, creation time, enabled state, logs, name, prompt text, schedule, remaining count and prior receipts stay unchanged. The updated schedule and its matching grant are stored together in one checked mutation, with refreshed authorized references and no pending slot. The timer refreshes only for an enabled schedule, and paused schedules stay unarmed. Saving never deletes and recreates the schedule or retargets it automatically. Update preview and update are browser-only routes, `POST /api/v1/scheduled-prompts/workflows/update-preview` and `PUT /api/v1/scheduled-prompts/workflows`.

To change the cadence, end, name, firing allowance or workflow definition, pause or delete the old schedule, then preview and enroll a new one.

The scheduler claims a slot only in its own UTC minute. Missed slots never launch and do not spend allowance. A claimed slot spends one firing before admission; the same slot cannot create a second run. Pause, deletion and controller shutdown cancel admission that has not yet committed. For a committed run, use Stop in Workflows. Such runs are linked in schedule history and carry their schedule origin in Workflows. A schedule stays disabled after spending its final firing and retains executor and provider references until it is deleted.

An admission refusal pauses the schedule. Browser Enable rechecks the unchanged grant, and cannot enable an exhausted schedule. On restart the scheduler closes an interrupted admission against the original receipt without replaying it. A committed receipt links the existing run; a durable refusal pauses the schedule. If the journal still cannot establish the outcome, schedule history identifies the slot and no later slots run under that grant. Check Workflow runs before deleting or enrolling a replacement.

Scheduling a chat prompt from inside a workflow is different: it spends one launch credit at claim to save one future prompt for an existing chat, for manual and automatic runs alike. It must be a one-off with `busy=skip`. The destination must use a non-bypass permission mode and have ordinary scripts Off. Conversation and notes models are eligible; models that execute literal commands are refused at creation and again at dispatch. The scheduler rechecks the original chat view, ownership, executor and permission settings through execution admission, including after a controller restart. It skips a busy destination rather than queueing the prompt. A paused workflow-created prompt cannot be edited or re-enabled. This does not change ordinary prompt schedules or agent self-scheduling.

Executors own provider sessions, files and Shell. Local is a managed worker and both remote dial directions use the [same link](executor/transport.md). A database transaction cannot atomically perform a remote effect. Simulation has no access to that dispatch path.

## Unified sidebar

When the **Runs** section is collapsed, its header counts the runs that need
attention. Each run counts once, including a run waiting for a decision while
other steps continue. A stopped run still counts while an attempt has an
unresolved outcome. Historical step failures alone do not keep a resolved
run in the count. Updates leave the section collapsed.

The sidebar combines the chat list and workflow runs under one **All | Chats | Workflows** radio chip group next to the normal list controls. **All** is the default and shows both. **Chats** shows the ordinary chat projection, including workflow-owned chats in their original positions. **Workflows** shows runs with their linked chats as expandable context. The chip group is independent of text search. Local list search matches run names, run IDs and origins when runs are shown. Transcript search, saved transcript searches, tag, agent and chat filters and search navigation remain chat-only, and a matching nested chat keeps its run as context. A chat-only filter hides unrelated runs and keeps chat result order.

In **All** with recent ungrouped ordering, run rows interleave with regular unpinned active chat root branches by descending activity. A run uses its updated time for recency with a stable tie-break that keeps tied chats in their original order and orders tied runs by ID. A branch moves as one unit. Pinned, draft and archived chat bands and chat-to-chat order keep their places. With manual sort or any enabled executor, project, activity or status grouping, runs appear in a compact disclosable **Runs** band before the normal rows. The band links to existing chats and the actual chat rows stay under their original groups. **Workflows** mode always permits nesting runs and linked chats.

A run row opens the live run viewer and closes the mobile list where appropriate. It shows the run status, origin and a **Draft test** marker when `definitionId` is absent. The display status is derived from the stored run status and attention counts. Blocked runs and active runs with failed, unknown or budget-limited operations report **Needs attention**. An active run with pending decisions and no running operation reports **Awaiting decision**, while a pending decision alongside running work keeps the running status and still shows the awaiting-decision count. Attention badges count running work, pending decisions, failures, unknown outcomes and budget limits. Linked chats keep their own unread and working indicators, which also appear on collapsed runs and groups without marking anything read. Child unread and working state comes from chat projections. Runs have no synthetic unread bit, pin or history mutation.

Expanding a run reveals its linked chats. Link authority comes only from confirmed attempt rows in the workflow journal. Step links come from confirmed attempts of agent, start-agent, shell and fork operations with a confirmed chat and executor, including successful and failed attempts. Each link shows the newest confirmed attempt for that chat and the total eligible confirmed attempts for that chat in the run. Workspace operations, decisions, timers and unconfirmed reservations never appear as links. Chat parentage, names, projects, checkpoints, reservations and timing are not evidence of a link.

Each visible chat appears in one place. Confirmed links are intersected with the authorized chat roster and the filtered chat forest. Only an eligible visible chat root is reparented under a run for display, and it keeps its delegated subtree, branch counts, indentation and collapse state. A chat already under another root, ambiguous cross-run ownership, repeated links, a cycle, pinned or archived chats and incompatible scopes stay in their ordinary branch with a jump link where safe. Missing or unconfirmed destinations stay in their ordinary positions. Expanding a run does not persist parentage. Late chat registration or confirmation converges in either arrival order. Selecting a chat or run reveals its branch. When a run disappears, is archived, is filtered out, ages out or lacks link capacity, unclaimed chats remain in their normal positions.

Two or more completed schedule or pull-request successes group together when they share a saved workflow and the same schedule or trigger and have no unresolved attempts, no attention counts, complete links and no child attention. Groups sort by their newest member, show their count and expand on demand. Manual runs, drafts, live or blocked runs, failures, stopped or abandoned runs, pending decisions, unresolved attempts, runs with child attention, runs with ambiguous evidence and runs shown while the list is **Outdated** stay individual. A selected run or linked chat remains discoverable after regrouping.

The sidebar snapshot contains all live runs, bounded by the existing 256 live run limit, and the latest 50 unarchived terminal runs. When more terminal runs exist, the sidebar offers **View all in Library**. A run carries at most 32 distinct linked chats. The snapshot admits at most 1,024 links under a 2 MiB encoded budget within the 8 MiB transport reply limit. Live runs are prioritized and every run receives a first link before extras. Every summary is reserved before any link is admitted. A curtailed run shows **More steps in run**, and its unreturned chats stay in the normal list. Summaries are never truncated or omitted to fit, and a snapshot whose summaries alone exceed the budget fails as an error. The Workflows Library keeps the full run list, archive filter, origin filter, older and newer pages and archived runs.

Stop, decisions, retry, budget extension, abandon and archive stay in the run viewer with the existing receipt and refreshed detail checks. Run and group rows provide navigation and disclosure only, with no chat menu, bulk selection, pin, rename, drag handle, drop target or chat keyboard command. Archiving a settled run removes that run from the sidebar and leaves linked chats untouched in their ordinary positions. The sidebar `hasUnresolvedAttempts` flag controls grouping only. Archive authority follows the existing settled run checks, and server reference guards on chat deletion remain.

The sidebar refreshes from committed journal revisions through the browser `workflows-invalidated` event, on first authorized mount, on reconnect and when a hidden window returns to the foreground. It reads one snapshot at a time. Duplicate or older revisions are ignored, and an invalidation during a read schedules one trailing read when the response does not cover it. There is no sidebar polling interval. On a transient outage or connection loss the last snapshot for the same account stays visible marked **Outdated**, with **Retry** and bounded backoff. Run actions stay in the run viewer and use fresh detail checks. A hidden sidebar remembers pending changes and catches up when shown. A confirmed logout clears run data immediately. An account or controller change clears the snapshot, requested revision, expansion state, child maps, stale errors and selection. A new connection resets revision comparisons, and late replies from an earlier generation are ignored. The Library keeps its own paging cursor, marks its head stale and refreshes its visible page without jumping to the latest page or resetting open draft editors.

### Sidebar snapshot API and journal schema

The journal caches attention and confirmed links per run. Saving or deleting a
definition, closing a receipt, recording signals or closing signal intake
keeps those details cached. The sidebar still reads the new journal revision
and current run metadata. A change to one run's operations or attempts
invalidates that run's entry. A gap in revisions or an uncertain set of
changes clears the cache.
While reading a run's attempts, Garcon checks for unsettled work before
filtering chat links. An attempt can keep a run out of a group even if it has
no visible chat.

`GET /api/v1/workflows/runs/sidebar` is a browser-only, owner-scoped snapshot for the sidebar. It accepts no query parameters and is unfiltered by the current chat panel or local filters. The response contains `revision`, `runs` and `hasMoreTerminal`. Each run carries `runId`, `name`, `status`, `origin`, optional `definitionId`, `updatedAt`, `journalVersion`, `attention` counts, required boolean `hasUnresolvedAttempts`, `links` and `linksTruncated`. A link carries `operationId`, `attempt`, `chatId` and `attemptCount`. The response contains no bundle, inputs, journal events, transcripts, approval details or generated chat records. Revisions and counts are JavaScript-safe nonnegative integers, attempts and attempt counts are positive, timestamps are canonical UTC and chat IDs are validated. Run IDs are unique, and each run has unique chat IDs and unique `(operationId, attempt)` pairs. The collection `revision` is the workflow metadata revision and is independent of each run's `journalVersion`. `hasUnresolvedAttempts` is true for any claimed attempt or any unknown attempt without a late outcome, independent of operation status or returned chats. The browser client sends no owner or executor override and rejects malformed or duplicate records as errors. The full `GET /api/v1/workflows/runs` endpoint keeps its archive filter, origin selection and older and newer cursors. The sidebar snapshot has no merged chat or run cursor. The route and `workflows-invalidated` browser event are not added to the executor gateway allowlist, and the executor protocol is unchanged.

The snapshot is one coherent read on the existing private SQLite worker under normal admission. The terminal query selects the `workflow_runs_sidebar_terminal` partial index and the live query selects `workflow_runs_live`. Request cancellation is checked before admission, on worker entry, between runs and between bounded link batches. A cancelled read returns `REQUEST_CANCELLED` with status 499, is not retryable, publishes no partial snapshot and leaves the journal usable. A dropped reply leaves worker accounting and cleanup intact. Real storage faults keep their existing fencing and unavailable mapping. Other errors keep the checked workflow query mapping.

The browser `workflows-invalidated` event carries only `type` and `revision`. It is published on the authenticated workspace chat topic after a committed journal revision, including confirmation without a reference change, timer, decision, receipt, schedule or pull-request start, recovery and archive. Failures, no-ops, rolled-back triggers and reads publish none. A dropped HTTP reply does not suppress the notification. The event is sent after the journal lock is released and coalesced workspace-wide to the highest pending revision in each fixed 100 ms window, re-arming when changes arrive during a flush and draining on shutdown. It is a refresh hint and carries no run state.

An empty journal initializes at schema 4. A validated schema 3 journal upgrades in place to schema 4 by adding the single partial index `workflow_runs_sidebar_terminal` on `workflow_runs(updated_at DESC, id ASC) WHERE archived = 0 AND status IN ('completed','failed','stopped','abandoned')` and setting the schema version. The upgrade checks configuration, schema, integrity, foreign keys and the supported evaluator before mutation, preserves every row, sequence, store ID, evaluator, reference and metadata revision, and rolls back a pre-commit failure. No other schema object changes. Other schema versions and inconsistent journals report `WORKFLOW_SCHEMA_INCOMPATIBLE` and keep deletion fenced.

## Design evidence

- The [pre-Rust operator guide](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/docs/workflows.md) and [research recipe](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/common/workflow-definition/fixtures/research.workflow.yaml) establish fan-out, evidence, execution certainty and intake closure. Port the behavior, not the YAML or the retired server. The [earlier PR delivery engine](https://github.com/cfal/garcon/pull/984) is not the product being ported.
- [Obelisk](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L65-L97) separates deterministic workflow logic from effectful activities; its [history matcher](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/crates/wasm-workers/src/workflow/event_history.rs#L1475-L1509) refuses a different operation at a recorded position. Borrow that separation, structured child work and the distinction between the dependency graph and an [individual trace](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L24-L53). Do not copy automatic activity retries: Obelisk requires idempotent activities. Garcon prompts and Shell effects are not generally idempotent.
- [n8n](https://github.com/n8n-io/n8n-docs/blob/1646ebd08ef07df7f85a02635e4bd96b5d0c3c95/docs/build/flow-logic/loop.md#L39-L57) distinguishes conditional back-edges from processing an item list. [ADK](https://google.github.io/adk-docs/agents/workflow-agents/loop-agents/) has an explicit loop body and exit; [Argo](https://argo-workflows.readthedocs.io/en/latest/walk-through/recursion/) can recursively instantiate a template. Python expresses the same unknown depth with ordinary control flow. [Dagster map/collect](https://docs.dagster.io/api/dagster/dynamic) is the better precedent for keyed *width*, not review depth.
- [Graphviz DOT](https://graphviz.org/doc/info/lang.html) supplies useful visual direction, not authority to implicitly create a step. [Claude sessions](https://platform.claude.com/docs/en/agent-sdk/sessions) distinguish fork from resume; [LangGraph checkpoints](https://docs.langchain.com/oss/python/langgraph/use-time-travel) illustrate why replaying a workflow and copying conversation history are different operations.
