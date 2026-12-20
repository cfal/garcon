# Workflow engine

Write workflows in **Python**, simulate a scenario without side effects, and inspect the graph of a real run. Rust owns permissions, scheduling, durable evidence and executor dispatch. The graph shows what happened; edit the Python source to change the workflow. A new review pass forks a chat at a chosen checkpoint rather than continuing an earlier chat in place.

A workflow connects ordinary Garcon chats, literal Shell commands and user decisions. It does not require Git, a PR, a particular AI provider or a shared checkout. A script says what may happen. A scenario says which inputs and outcomes to assume. A run records what did happen.

Open **Workflows** from **More actions → Workflows**, the workbench add-tab menu or the mobile navigation bar when enabled under **Settings > Appearance > Mobile navigation bar**. The Workflows dialog can be maximized and follows the application theme. It lists saved workflows, and **Search workflows** narrows the list.

The header offers **Import** and **New**. **New** opens a Python starter draft in the editor. **Import** reads a workflow bundle file, asks for a name and saves a copy in Workflows. The original file stays unchanged. A workflow runs from its saved copy. Import checks the file size before reading it and validates the source. Read failures and invalid sources leave saved workflows unchanged.

A **Drafts** section lists the drafts kept in this browser and marks edited ones. Open a draft to continue editing, or duplicate or delete it.

Each saved workflow shows its name, a **Revision N · History** link, **View runs**, and **Edit** and **Run** buttons. Its menu holds **Duplicate**, **Run defaults** and **Delete workflow**. **Edit** opens the latest save in the editor, and the editor's back arrow returns to the list. **View runs** filters the sidebar to every run of that saved workflow. **Duplicate** copies the source and run defaults under a new name. Schedules and run history stay with the original. **Run defaults** opens the Save dialog with the defaults, because defaults are part of a saved revision. **Delete workflow** removes the saved workflow and keeps existing runs. Pause every schedule that uses any of its revisions in **Scheduled Prompts** first.

Each **Save** stores an immutable revision. **History** lists the latest save first and labels it **Latest save**. Older saves show their relative order such as **1 save earlier** and a short digest. Each revision keeps its own identity even when its digest matches an earlier one. Select an earlier revision to label it **Selected earlier save**. The panel then offers **Compare saves**, **Run this earlier save**, **Edit as copy** and **Restore this save…**. **Restore this save…** opens a restore review that shows the prior source and the current latest source with their diff, and **Restore into draft** opens a draft from the earlier source. Saving that draft creates a new revision on top of the latest one, and older revisions stay in place.

Run a second simulation to compare it with the previous trace in the same editor. **Inspect first change** selects the operation in the current trace. Expand **Compare inputs and result** to see both records. Editing source or scenario inputs marks existing evidence stale. If the scenario changed while an answer was pending, simulate again before answering it.

The editor outline lists files and validated actions. When validation supplies a declaration location, select the action to jump there. **Insert Python snippet** adds ordinary source at the caret and can be undone in one step. **Compare saves** displays source changes between two saves without changing the selection. The Save dialog can compare the draft with its linked latest revision.

Drafts and scenarios are local to this browser. The **Drafts** section keeps them across editor sessions, and they are cleared on logout or a confirmed account change. Saved revisions and run evidence remain on the controller. A temporary connection loss keeps local drafts. A confirmed account change closes open workflow dialogs and clears in-memory workflow state.

## Launch

The controller runs the [built-in evaluator](cli.md#python-evaluator) for workflow code. Signal producers and chat scripts use the evaluator on their own executor. Validation and simulation need no live execution and work on an unsaved draft.

Choosing **Run** on a saved workflow opens its preview. Review the inputs and steps, then start the run immediately. Scheduled starts are a separate optional path with their own rules.

A live run starts from a saved revision with its inputs. In the editor, **Run** on an unedited saved workflow opens the launch preview. With unsaved edits, **Save and run** stores a new revision first, so a run always names the revision it uses.

The launch dialog header shows the revision and the executor. Until a project folder is set, a **Folder** field sits at the top of the dialog. Once a folder is set, the header shows its path and the field moves under **Advanced options**. The workflow inputs come next. A disclosure above **Steps** summarizes the controller operations a run can use across the workspace. **Steps** lists every possible step with its agent and permission mode. Open a step to see its resolved executor, folder, agent, model, provider, thinking mode, Script restriction and the most times it can run. When a step uses provider bypass, a notice explains that those agents can use provider tools without asking while Script rules still apply. **Run details** shows the launch limit, source digest and notes. **Advanced options** hold the executor, the agent and an optional launch limit, and the folder once one is set. Changing the executor restores the folder you last entered for that executor in this dialog, or clears it. An empty limit means no limit. One action starts the run. Choose **Run**, or **Run with bypass** when a step uses provider bypass. There is no separate acknowledgment and no fixed launch limit.

A manual launch by a signed-in browser administrator authorizes the controller operations shown in its preview. A valid plan always shows the full set, which can read, message and stop chats, manage tickets and schedule prompts across the workspace. The workflow can choose chats on any executor and workspace tickets as it runs. Garcon keeps the provider, project and executor identity checks and evaluates live rules on each new operation. A manual workflow agent runs as an interactive turn and may pause on an Ask rule through the usual approval card in its chat. Workflow decisions are `user_decision` steps answered in the run. A scheduled run never runs in provider bypass and never approves an Ask rule on its own. Ordinary Script policy does not gate workflow signals.

## Run Defaults

**Run defaults** are saved with each revision and apply to every step that leaves a choice open. Open them from the editor toolbar or from a saved workflow's menu.

| Setting | Effect |
| --- | --- |
| Agent and model | Provider, endpoint, model and thinking mode for steps without an explicit selection |
| Permission mode | The provider permission mode for steps without an explicit mode |
| Garcon Script restriction | **Use executor rules**, **Read-only** or **Off** for the agents the workflow starts |
| Reset defaults | Clears every default so steps use their executor and agent defaults |

A step resolves each choice in order. An explicit setting in the step takes precedence over the saved run default, and a step with neither uses the normal executor and agent defaults. Resolution uses the selected executor and never falls back to Local. For Script, an explicit step restriction wins over the run default and the executor rules stay the ceiling, so a restriction can only narrow access. Run defaults are part of the saved bundle, so editing, duplicating and restoring a revision carry them. The launch preview shows the resolved values and dispatch uses the same values.

## Write workflow.py

Use the Monty subset of Python. Each bundle requires `semanticsVersion` set to `garcon-workflows/3 monty-1.7.0`. Capture supplies it. The digest covers the tag, entry and sorted paths with their content hashes. Missing or different tags cannot run. Capture at most 64 files and 1 MiB including canonical relative paths of up to 512 bytes each. Use absolute imports of captured Python helpers only. In the entry module at load time, `bundled_text("prompts/review.txt")` reads a captured UTF-8 file.

Declare unique action names, which key fixtures and limits. Register exactly one entry coroutine. Inputs and decision fields support `text`, `number`, `boolean` and `json`. Reserve `choice` for the selected ID. Use [script data types](garcon-script.md) for ordinary values.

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

Agents accept `executor_id`, `project_path`, `agent_id`, `model`, `permission_mode`, `thinking_mode`, `api_provider_id`, `model_endpoint_id`, `script_permissions` and `signals`. A step that omits a setting takes the [run defaults](#run-defaults), then its executor and agent defaults. `script_permissions={"mode": "off"}` disables Script for that agent, and a `custom` restriction narrows the executor rules. A signal producer's turn is emit-only and offers only `emit_signal`. For a literal command, declare `check = shell(name="check", script="pwd")` with optional `executor_id` and `project_path`. Run it with `await wf.run(check, {})`. Shell receives data in `GARCON_WORKFLOW_INPUT_JSON` and returns `exit_code`, `output` and `complete`.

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
`timerFired` fixture is supplied. Timers do not use launch budget. Use a timer between polls of a Shell step that checks an external condition.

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

## The Web Experience

The editor has two tabs. **Editor** holds the Python source with highlighting, indentation, undo, find, keyboard shortcuts, line and column diagnostics, and a list of problems that jumps to the relevant file and range. **Simulate** holds the graph on the left and the scenario controls on the right, separated by a divider you can drag or move with the arrow keys. On a phone the graph and controls stack. Both tabs offer **Run defaults** and **Run**. Keep the draft, selection, scroll and dirty state across tab switches. A diagnostic or background refresh must not move focus.

Syntax highlighting is not validation. Rust validates the exact bundle. The editor keeps a local draft in this browser automatically and distinguishes **Draft saved on this device** from **Saved to workspace**. Toolbar buttons and keyboard shortcuts use the same validity rules. No shortcut turns local draft persistence into a workspace save or starts a run. Conflicting saves keep the local draft and offer **Reload latest save** for comparison or **Save as copy**. Failed edits remain in the draft. When the same draft advances while a save is in flight, Garcon records only the acknowledged base. Newer edits stay unsaved, and the draft must be reviewed and validated before it can run. A stale success never starts a run automatically. When a save reply is lost, **Retry save** resends the identical request. **Discard unknown save** discards the unconfirmed attempt after reconciliation. Source export contains authored files, never run inputs, grants or transcripts. Literal secrets in source are still exported.

To try the starter without starting any chats, choose **New**, open **Simulate**, choose **Request changes twice** as the response preset and run the scenario. Inspect the two Fix operations. Each has a different fork source. Switch to the list to see the same operations in order.

| Action | What the user gets | Can it do real work? |
| --- | --- | --- |
| Check | Diagnostics and declared actions for this draft revision. No prediction of which path will run. | No |
| Simulate | Inputs plus synthetic responses for one scenario. A graph, chronological list, source locations and result, all marked **Simulation**. Works on unsaved edits. | No |
| Save | Stores the named, validated bundle as a new immutable revision. Disabled for a stale manifest, invalid source or write in progress. A missing name prompts for one. | No |
| Run | Opens the launch preview for the saved revision. With unsaved edits it becomes **Save and run**. | Yes, after **Run** or **Run with bypass** |
| Save and run | Saves a new revision, then opens its launch preview. | Yes, after **Run** or **Run with bypass** |

The interface uses Save and saved revisions. The API keeps the canonical `published` identity and `POST /api/v1/workflows/definitions/publish` route.

To run an older revision, open **History** and select it. The launch is labelled as an earlier save, and preview uses that exact revision even if a newer one exists.

If a start loses its reply, reopen the same saved revision, enter the same inputs and preview again. **Retry start** sends the original request, so a run that already started is returned rather than started again. Check the sidebar before discarding an unknown start. Forgetting the request does not cancel the run. When the browser cannot save a retry record, it does not send a new start. You can still stop an existing run. A new start is not allowed while a prior start remains uncertain.

**From text to simulation.** Start with a preset such as "approve immediately" or "request changes twice." Supply the initial input; the fake writer and fixer return scenario text and synthetic checkpoints. At a missing agent response, command exit, signal or decision, show the partial trace and request that specific value. Never invent success or ask a real provider. Allow changing a response and rerunning from the pinned draft; do not splice new answers into a previous trace. Show validation, running, awaiting fixture, complete, budget-limited, error and cancelled states separately. A new edit marks the previous trace stale; a slow response cannot overwrite a newer one or move a user's current selection. Simulation does not require a ready executor once the complete source bundle is available.

**Desktop and touch.** The result has Graph and List views with a shared selection and a detail inspector. The inspector shows inputs, decision or signal, result, cause, fork source and source line. Selecting a node can reveal its source, and only an explicit navigation action moves the caret. The graph supports pan, zoom and fit. Connections stay fixed, because editing happens in Python. Use the list for keyboard and screen-reader access and when a large graph exceeds the rendering budget. Distinguish simulation and live status by text and shape as well as color. Opening a live node may open its confirmed chat. A simulated node has no such link and no Stop, Retry or live-decision controls.

**A live run opens in the main pane.** Selecting a run in the sidebar opens its run viewer. The header shows the run name, status, revision, origin and launch usage. It offers **Stop** while work is active, **Extend budget** while a launch limit is set, **Archive** for a settled run and **Run again** for a finished run. **Trace** shows the execution graph with Graph and List views. **Pinned source** shows the exact source of the saved revision. Selecting a step shows its inputs, result, cause, attempts and source, with **Open chat** for its confirmed chat. A failed or unknown attempt offers **Retry** or **Abandon run** there. Selecting a pending decision shows its prompt and choices, and **Record decision** records it once. When a step waits on a provider permission, the viewer links to that agent's chat. A finished run shows its result. Inspect past passes even while another branch is waiting. Background runs continue when hidden. Moving, hiding or closing the view never stops a real run. Simulation results must never appear in the live sidebar, transcript, run store or action endpoints.

**Tab visibility is per pane.** On leaving a simulation or live graph, no nodes, controls, overlays, keyboard handlers or pointer targets may remain on the replacement tab. Another pane actually displaying a graph stays visible. Returning restores the draft or graph selection and camera without a focus jump.

### Watching For Pull Requests

Garcon starts no workflow from a pull request event, and no step, trigger or setting is specific to pull requests. The read-only [pull request view](pull-requests.md) covers browsing. For automation, compose the generic primitives.

- **An agent step can do the watching.** Give an ordinary `agent` tools that reach GitHub, such as a shell with `gh` on an executor that is signed in, and prompt it to wait, check again and finish once it finds a new pull request. `await wf.run(watcher, data)` returns that agent's final response as the step result.
- **A signal reports each find.** Declare `signals` on the agent and prompt it to send one `emit_signal` block per pull request it finds. `await wf.each_signal(watcher, "pull_request", data, callback)` starts one callback per item while the agent is still running. A callback can run a review agent, and a `user_decision` can gate what happens next.
- **Python can pace the checks.** `await wf.sleep_until(instant)` suspends the run until a deadline, and the next step runs after it. A `shell` step such as `gh pr list` is one optional way to check. Each poll is one operation and one timer, so keep the number of polls bounded.

```python
watcher = agent(
    name="watch",
    prompt="Wait, check for new pull requests, and emit one signal for each.",
    signals={"pull_request": {"number": "number", "title": "text"}},
)
reviewer = agent(name="review", prompt="Review the pull request.")

async def review(branch, item):
    return await branch.run(reviewer, item["data"])

async def run(wf, inputs):
    return await wf.each_signal(watcher, "pull_request", {}, review)

workflow(name="Watch pull requests", run=run)
```

### Saved Workflow Schedules

Timed prompts live in **Scheduled Prompts**. Authoring a schedule for a saved workflow from the Workflows dialog is deferred. A workflow can also create a one-off prompt schedule for an existing chat with `wf.schedule`.

A published workflow schedule stays pinned to the revision it approved. Workflows lists each saved workflow's schedules, and Scheduled prompts lists them too. A schedule behind the latest save shows **Uses earlier save** with **Review & update**. The review shows source changes, inputs, target and launch limit and requires a fresh preview. The schedule ID, name, enabled state, cadence, end and remaining firings stay fixed. The scheduler claims a slot only in its own UTC minute. Missed slots never launch and do not spend allowance. A claimed slot spends one firing before admission, and the same slot cannot create a second run. Pause, deletion and controller shutdown cancel admission that has not yet committed. For a committed run, use Stop in the run viewer. Such runs carry their schedule origin.

An admission refusal pauses the schedule. Browser Enable rechecks the unchanged grant, and cannot enable an exhausted schedule. On restart the scheduler closes an interrupted admission against the original receipt without replaying it. A committed receipt links the existing run, and a durable refusal pauses the schedule. Check the sidebar before deleting or enrolling a replacement. Only the authenticated browser can preview, enroll, update or re-enable a workflow schedule. CLI create and update cannot write a published workflow target.

Scheduling a chat prompt from inside a workflow spends one launch credit at claim to save one future prompt for an existing chat, for manual and automatic runs alike. It must be a one-off with `busy=skip`. The destination must use a non-bypass permission mode and have Script Off. Conversation and notes models are eligible, and models that execute literal commands are refused at creation and again at dispatch. The scheduler rechecks the original chat view, ownership, executor and permission settings through execution admission, including after a controller restart. It skips a busy destination rather than queueing the prompt. A paused workflow-created prompt cannot be edited or re-enabled. This does not change ordinary prompt schedules or agent self-scheduling.

Executors own provider sessions, files and Shell. Local is a managed worker and both remote dial directions use the [same link](executor/transport.md). A database transaction cannot atomically perform a remote effect. Simulation has no access to that dispatch path.

## Execution contract

**Load, then run.** The load phase may construct action declarations and use bundled helpers; it cannot start work or inspect live resources. During the run, use the workflow methods directly with `await`. Task creation is reserved for the runtime. Inputs, prompts and keyed items can vary; action settings cannot smuggle in a different executor, folder, model route, permissions or literal Shell script. Pass command inputs as environment data, not script interpolation. Python has no ambient filesystem, network, process, dynamic code loading, real clock or randomness. Use ordered iteration and bounded memory, time, results and branch expansion. A tight loop with no host call must still be interruptible outside the controller event loop. Failure/unknown/Stop cannot be caught in Python and turned into success.

**Freeze the source.** Capture the entry script, explicitly bundled helpers and prompt files of the saved revision into one immutable content-addressed bundle. Pin its digest, versioned Python/host semantics, inputs, resolved declarations and launch limit. Edits or deletion of a saved workflow do not alter a run. An unsupported runtime version blocks rather than reinterpreting old code. This freezes neither the checkout, chat history, current grants nor external effects. Never read a remote path on Local, fetch an unapproved dependency at re-evaluation, or expose credentials through the bundle.

**Consent.** Preview shows every step with its resolved executor, folder, agent, model, provider, permission mode and Script restriction, literal commands and the launch limit. It is the set of possible actions, and the simulated path may differ. One action starts the run. **Run** covers the plan without provider bypass. **Run with bypass** also covers the displayed bypass actions and their limits. A wider limit or changed privileged settings requires a fresh preview. Revocation is respected at each admission. Private CLI and delegated executor principals cannot act as the human. A provider permission request from a workflow agent is answered in that agent's chat. A `user_decision` step is a workflow decision answered in the run.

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

Signal names begin with a lowercase ASCII letter and may contain lowercase letters, digits and underscores, up to 64 bytes. An item key has 1 to 256 UTF-8 bytes, without surrounding whitespace or control characters. These rules also apply in simulation. The payload must match the declaration. Consumers receive the item key and data. The collection for each consumer is an array of `{key, value}` records. In a simulation, submit a `signal` observation for the producer, not a real chat message. To finish intake, supply its successful final response and then a `close` observation. A temporarily empty list is not a close. Ordinary Script policy does not gate signals.

**Point forks.** A successful managed agent turn captures a checkpoint with the exact transcript view and inclusive ordinal. A workflow fork uses both fields when creating the child and admitting its first turn. Unlike an [ordinary fork](transcript-ledger-v5-design.md#123-fork), it requires a materialized native point on the source executor. Moving the source chat to a different project folder after preview invalidates the fork and does not authorize a child in the new folder. A stale view, missing source, unsupported mode or unproved checkpoint cannot fall back to the current tip, a sessionless child or a different provider. Source authorization and the child's approved settings both apply. A fork intersects the source's Script restriction with its own, so a forked chat never widens the source. Forked writers sharing a checkout still see each other's file changes.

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

Preview reports native point capability per agent. Dispatch checks the exact source, executor, route, point and destination. Changed bytes need a fresh preview. Each admitted attempt, including explicit retries, counts against the launch limit when one is set.

### Storage And Identity

Workflows use several stores with one owner each.

| Store | Owner of data |
| --- | --- |
| `chats.json` | Typed chat and workflow execution entries, identity, project, parent and enumeration fields |
| `chat-metadata.json` | Rebuildable previews and recent activity |
| `project-settings.json` | Shared manual order, pins and archived ordering |
| `workflows.sqlite` | Definitions, revisions, scheduling, launch receipts and cross-run coordination |
| `workflow-runs/<id>/journal.sqlite` | Frozen source and configuration, steps, attempts, events, decisions, signals, checkpoints, recovery and final results |
| `workflow-runs/<id>/artifacts/` | Execution-owned files |
| Existing chat directories | Each chat's own transcript ledger |

A step's result and its progress commit together in that run's journal. The sidebar enumerates history from compact rows in `workflows.sqlite` without opening every journal. Creation and deletion recover by ID after an interruption. If workflow storage cannot open, live routes return `503 WORKFLOW_STORAGE_UNAVAILABLE`. An incompatible store reports `WORKFLOW_SCHEMA_INCOMPATIBLE` and keeps deletion fenced. Deletion of resources a journal may reference is refused, while ordinary chat and source simulation remain usable. Preserve workflow storage for recovery rather than deleting it to clear an unknown outcome.

Chats and workflow executions share one allocator and the existing 16-digit epoch microsecond format. The allocator starts at the later of the current time and the last allocation plus one. It checks chats and executions, including archived and reserved IDs, adds one microsecond on each collision, and reserves the free ID in the same operation as the check. Each new execution has its own ID and references its saved definition. A retried launch returns the original run through a durable receipt, so a lost reply or a controller restart never starts the same work twice.

This layout replaces the former shared execution journal and `run-…` run IDs in one clean cutover. Earlier saved workflows and runs are not migrated. Existing chat IDs and transcript ledgers stay in place. To retire an old development workspace, pause its schedules, settle active work and archive the entire workspace intact. Start the new controller with `GARCON_CONFIG_DIR` pointing to a fresh development directory. Never remove workflow storage from an existing workspace or reset chats, transcripts, tickets or schedules. Recreate drafts in Python, simulate, save new revisions and start new runs.

A workflow timer records its absolute UTC deadline before waiting. It consumes an operation but no launch credit. An overdue timer can settle after a restart; duplicate wakes do not advance the journal. Stop fences pending timers. A workflow timer is part of an existing run, not a scheduled start.

A successful managed agent result records `chat_id` from the confirmed attempt, alongside its exact checkpoint. Workspace calls such as listing chats record their bounded results, not a native turn reservation or a launch charge. A workspace checkpoint capture commits the original chat, view, turn, ordinal, native anchor, and ownership epoch with its result. Replay never resolves a new point from the current chat. While the run is unarchived, its checkpoint protects the captured chat and executor from deletion.

The controller validates an entire producer signal batch against the pinned signal schema and live attempt before exposing it to workflow replay. A repeated key and matching data are a no-op; a conflicting key, invalid payload, or exhausted limit rejects that batch without affecting previously accepted items.

Run reads report a manual or schedule origin. `GET /api/v1/workflows/runs` accepts `origin=manual` or `origin=schedule`. The filter applies before pagination. A trusted scheduled start identifies a saved revision and UTC slot of a specific schedule. A lost reply to a start can be reconciled with its original receipt. Retrying the receipt does not grant new authority or start another run.

### Stop, Archive And Delete

**Stop** cancels only the active turns that the run owns. It fences new work first and then requests cancellation of the captured attempts. It does not prove that remote work has ended.

Ownership is fixed when a chat is created and is separate from its place in the sidebar. A chat created by a run, or by one of the chats the run owns, belongs to that run's owned branch for its whole life, even after it is moved under another chat. Chats the run only contacted are never part of it.

**Archive** hides a settled run together with the chats it owns. Their source, results and history are kept, and archived runs remain searchable. The journal records the branch membership first, and the sidebar order then changes in one batch. Startup finishes only an archive that did not complete, using the recorded membership. Archive becomes available once every attempt is settled.

**Delete run** removes the run's registry entry, sidebar references, journal and artifacts. The chats it owns stay as independent chats with their own children intact. Chats the run merely contacted keep their transcript and their parent. Deleting a run keeps its saved workflow, other runs and the receipts that prevent duplicate launches.

**Delete run and child chats** also deletes every chat in the owned branch, including descendants that were moved under other chats. The confirmation lists each chat, and the request carries that exact list. The run is archived first when it is not archived yet. The request is refused when the owned set changed, a chat is busy, or another run still references a chat. If the deletion stops partway, the run and the chats that remain are archived and nothing else is deleted. The controller never resumes a branch deletion on its own, including after a restart. Review the remaining chats and confirm again with a new request.

A live run or a run with unresolved effects cannot be archived or deleted.

Deleting a saved workflow keeps its runs.

Archived runs stay until you delete them. Garcon has no automatic cleanup of archived runs, and runs are removed only through **Delete run** and **Delete run and child chats**.

## Unified Sidebar

The sidebar lists chats and workflow runs together. A run uses the same row as a chat, with its name, status, origin and attention indicators. Recent order follows activity, and older history loads in bounded batches as you scroll. Grouping by executor, project, activity or status, manual ordering by drag, pins and archive apply to runs the same way. A run groups under its primary executor and project.

Chats created by a workflow sit under its run with the delegated indentation, expand and collapse, unread indicators and navigation. They can have delegated children of their own. Expand a run to open its chats. A delegated descendant that is later moved under another chat is shown there and still belongs to the run's owned branch. A chat that a run only contacted keeps its existing parent and appears once. Each chat keeps its own ID and transcript, and opening it shows the normal chat controls. Grouping alone grants no chat permissions.

Use the sidebar search to find runs. `workflow:` matches every run, `workflow:"Release notes"` matches runs of the saved workflow with that name, and `workflow:id:<definitionId>` matches by stable identity across renames and revisions. Add `is:archived` for archived runs. **View runs** in Workflows applies this filter, and opening a run keeps it. Clear the search to restore the combined list.

A run's menu offers **Stop** while work is active, pin, archive for a settled run, **Delete run**, and **Delete run and child chats** whenever the run owns chats. That confirmation lists every owned chat under **Chats to delete (N)** and names descendants moved under other chats. If the owned set changes while the dialog is open, **Confirm** is disabled until you cancel and reopen the action. The request ID is fixed when the dialog opens, so a retry inside it reuses the same ID. Stop, decisions, retry, launch limit extension and abandon stay in the run viewer with the existing receipt and refreshed detail checks. Run rows provide navigation and disclosure only. Archive authority follows the settled run checks, and server reference guards on chat deletion remain.

The sidebar refreshes from committed workflow revisions through the browser `workflows-invalidated` event, on first authorized mount, on reconnect and when a hidden window returns to the foreground. It reads one page at a time and ignores duplicate or older revisions. An invalidation during a read schedules one trailing read when the response does not cover it. There is no sidebar polling interval. On a transient outage or connection loss the last snapshot for the same account stays visible marked **Outdated**, with **Retry** and bounded backoff. Run actions use fresh detail checks. A hidden sidebar remembers pending changes and catches up when shown. A confirmed logout clears run data immediately. An account or controller change clears the snapshot, requested revision, expansion state, child maps, stale errors and selection. A new connection resets revision comparisons, and late replies from an earlier generation are ignored.

### Sidebar Snapshot API

`GET /api/v1/workflows/runs/sidebar` is a browser-only, owner-scoped snapshot. It accepts one optional `offset` query parameter for the next page and is unfiltered by the current chat panel or local filters. The response contains `revision`, `runs`, `hasMoreTerminal`, and on the first page only `runIds` and `orders`. `runIds` is the complete list of registered run IDs from the registry, so the browser can drop runs that were deleted without waiting for a quiet pass. `orders` holds the `pinned`, `normal` and `archived` ID lists shared by chats and runs. Each run carries `runId`, `name`, `status`, `origin`, optional `definitionId`, `updatedAt`, `journalVersion`, `executorId`, `projectPath`, `isArchived`, `isPinned`, `childChatIds`, `ownedChatIds`, `attention` counts, required boolean `hasUnresolvedAttempts`, `links` and `linksTruncated`. A link carries `operationId`, `attempt`, `chatId` and `attemptCount`. `childChatIds` lists the chats created directly by the run. `ownedChatIds` lists the complete owned branch, those chats and their owned descendants, and drives the branch actions. `links` come from confirmed attempts including contacted chats. The response contains no bundle, inputs, journal events, transcripts, approval details or generated chat records. Revisions and counts are JavaScript-safe nonnegative integers, attempts and attempt counts are positive, timestamps are canonical UTC and chat IDs are validated. The browser client sends no owner or executor override and rejects malformed or duplicate records as errors. The full `GET /api/v1/workflows/runs` endpoint keeps its archive filter, origin selection and older and newer cursors. The route and `workflows-invalidated` browser event are not added to the executor gateway allowlist.

The snapshot is one coherent read on the private SQLite worker under normal admission. Request cancellation is checked before admission, on worker entry, between runs and between bounded link batches. A cancelled read returns `REQUEST_CANCELLED` with status 499, is not retryable, publishes no partial snapshot and leaves the storage usable. Real storage faults keep their existing fencing and unavailable mapping.

The browser `workflows-invalidated` event carries only `type` and `revision`. It is published on the authenticated workspace chat topic after a committed workflow revision, including confirmation without a reference change, timer, decision, receipt, schedule start, recovery, archive and deletion. Failures, no-ops, rolled-back scheduled starts and reads publish none. The event is sent after the store lock is released and coalesced workspace-wide, and drains on shutdown. It is a refresh hint and carries no run state.

Run lifecycle routes are browser-only. `POST /api/v1/workflows/runs/archive` takes `{requestId, runId}`. `POST /api/v1/workflows/runs/delete` takes `{requestId, runId, deleteChildChats}`, plus `expectedChildChatIds` exactly when `deleteChildChats` is true. That list must equal the run's complete owned branch when the request arrives, and its IDs must be unique. `POST /api/v1/workflows/definitions/delete` takes `{definitionId, expectedHead, requestId}`, refuses a head that no longer matches, and keeps the workflow's runs.

Each route records its result under the request ID and the actor. A repeated archive request returns the recorded run without applying the archive again, so a chat you unarchived later stays unarchived. A completed deletion repeated with the same request ID only detaches the run if it is still registered. A new request for an already deleted run is refused, and a request whose run ID now belongs to a chat is rejected without touching that chat. An interrupted branch deletion keeps its record. The same request ID is refused with a message to review the remaining chats, and a new request supersedes the old record once it confirms the remaining owned set. An interrupted deletion of a run without its chats resumes when the same request is repeated.

Deleting a saved workflow requires pausing every enabled schedule pinned to any of its revisions. Each schedule keeps its own grant, and a paused grant can remain stored but cannot resume against a deleted workflow. Existing runs keep their original revisions.

## Design evidence

- The [pre-Rust operator guide](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/docs/workflows.md) and [research recipe](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/common/workflow-definition/fixtures/research.workflow.yaml) establish fan-out, evidence, execution certainty and intake closure. Port the behavior, not the YAML or the retired server. The [earlier PR delivery engine](https://github.com/cfal/garcon/pull/984) is not the product being ported.
- [Obelisk](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L65-L97) separates deterministic workflow logic from effectful activities; its [history matcher](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/crates/wasm-workers/src/workflow/event_history.rs#L1475-L1509) refuses a different operation at a recorded position. Borrow that separation, structured child work and the distinction between the dependency graph and an [individual trace](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L24-L53). Do not copy automatic activity retries: Obelisk requires idempotent activities. Garcon prompts and Shell effects are not generally idempotent.
- [n8n](https://github.com/n8n-io/n8n-docs/blob/1646ebd08ef07df7f85a02635e4bd96b5d0c3c95/docs/build/flow-logic/loop.md#L39-L57) distinguishes conditional back-edges from processing an item list. [ADK](https://google.github.io/adk-docs/agents/workflow-agents/loop-agents/) has an explicit loop body and exit; [Argo](https://argo-workflows.readthedocs.io/en/latest/walk-through/recursion/) can recursively instantiate a template. Python expresses the same unknown depth with ordinary control flow. [Dagster map/collect](https://docs.dagster.io/api/dagster/dynamic) is the better precedent for keyed *width*, not review depth.
- [Graphviz DOT](https://graphviz.org/doc/info/lang.html) supplies useful visual direction, not authority to implicitly create a step. [Claude sessions](https://platform.claude.com/docs/en/agent-sdk/sessions) distinguish fork from resume; [LangGraph checkpoints](https://docs.langchain.com/oss/python/langgraph/use-time-travel) illustrate why replaying a workflow and copying conversation history are different operations.
