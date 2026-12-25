# Workflow authoring and inputs

This document records the agreed workflow API, record types and execution policies. See the [workflow engine reference](workflow-engine.md) for usage and examples. This is a clean cutover to workflow semantics version 4. Prior workflow definitions and runs are not migrated.

## Write each step once

Write the operation where it happens. Keep one `workflow(...)` registration for the name, entry point and optional launch form. Replace the public `agent()`, `shell()` and `user_decision()` declarations and the generic `wf.run()` call with direct calls. Use a Python function when several steps share logic.

```python
async def run(wf, inputs):
    project = inputs["project"]
    tests = await wf.run_shell_blocking("bun run test", project=project)
    return await wf.start_chat_blocking(
        "Review the changes and the test results.",
        model=inputs["reviewer"],
        project=project,
        data={"tests": tests["output"]},
    )

workflow(
    name="Review changes",
    inputs={"project": "project", "reviewer": "model"},
    run=run,
)
```

The user picks a checkout and a reviewer. If the tests pass, the reviewer gets their output. A failed command stops the branch. The editor can show both possible operations from the source even if a simulation stops at the tests.

## What `wf` adds to Garcon Script

Keep the same verbs, prompt argument and keyword names wherever the behavior matches. For instance, Script uses `list_chats(limit=10)` and a workflow uses `await wf.list_chats(limit=10)`. Script already supports `start_chat(..., executor_id=...)` within its allowed scope. Workflows can pass executor-qualified model and project values directly.

`wf` identifies the current run and branch. It lets Garcon record an operation, suspend only that branch and return the recorded result on replay. Each parallel callback receives its own context. Interactive Script stays synchronous.

| Workflow call | What the caller waits for |
|---|---|
| `await wf.start_chat(prompt, model=..., project=...)` | A typed receipt with the accepted chat, turn, submission, kind and delivery details |
| `await wf.start_chat_blocking(prompt, model=..., project=...)` | The result of the accepted turn, using the same fields as `wf.get_turn` |
| `await wf.resume_chat(chat_id, prompt)` | Acceptance of a new turn in an idle conversation |
| `await wf.resume_chat(chat_id, prompt, allow_steer=True)` | A receipt for a new turn or guidance submitted to the current turn |
| `await wf.resume_chat_blocking(chat_id, prompt)` | The completed answer to the follow-up turn in that conversation |
| `await wf.resume_chat_blocking(chat_id, prompt, allow_steer=True)` | The final answer of the new or steered turn, with its delivery mode |
| `await wf.get_turn(receipt, wait=True)` | The outcome of the requested turn |
| `await wf.get_turn(receipt, wait=False)` | An immediate snapshot with the same keys |
| `await wf.fork(checkpoint, prompt, model=...)` | A completed answer in a new chat forked from that exact checkpoint. Fork stays blocking-only |
| `await wf.run_shell("bun run test", project=...)` | A receipt for a new Shell turn |
| `await wf.run_shell_blocking("bun run test", project=...)` | The completed Shell result, including command output and exit code |
| `await wf.ask(prompt, fields=...)` | The submitted fields. Use `choices=` for a decision with named alternatives |
| `await wf.parallel(members)` | Results keyed by branch name |

### Resuming and steering a chat

Interactive Garcon Script returns chat and turn IDs on acceptance. Script’s `resume_chat(..., allow_steer=True)` also reports delivery as `"started"` or `"steered"`. Workflow receipts add the information needed for a later read of that exact turn.

Give both workflow resume variants the same optional `allow_steer` argument. Keep the default `False`. The flag chooses how to submit the prompt. The blocking variant also waits for the result. Retire `wf.send_message` from workflow Python and keep the existing interactive Script functions and permission rules.

| Workflow call | Idle chat | Busy chat |
|---|---|---|
| `await wf.resume_chat(chat_id, prompt)` | Start a new turn and return its receipt | Refuse |
| `await wf.resume_chat(chat_id, prompt, allow_steer=True)` | Start a new turn and report `started` | Guide the eligible active turn and report `steered`, or refuse |
| `await wf.resume_chat_blocking(chat_id, prompt)` | Start a new turn and wait for its answer | Refuse |
| `await wf.resume_chat_blocking(chat_id, prompt, allow_steer=True)` | Start a new turn and wait for its answer | Guide the eligible active turn and wait for that same turn’s final answer, or refuse |

`start_chat` always creates a new chat. Both resume variants report `delivery` as `"started"` or `"steered"`. Blocking resume returns the turn result, including `text` and `checkpoint`. A steer keeps the existing turn ID. Several steers to the same turn can receive the same final text. The model may have finished deciding its response before the guidance arrived. Use the default when an independent answer is required.

For either form of steering, capture the active turn and register passive observation of its exact result before sending guidance. Recheck the target at delivery. Return the answer only after both delivery and completion are established, in either order. A wait grants no ownership over an independently started turn. Cancelling that wait must leave the turn alone. If the turn cannot be tracked, refuse before sending. If the result is lost after delivery, preserve the uncertainty. A late observer cannot reconstruct a missing checkpoint from the latest chat messages.

Neither resume variant waits for an idle slot, queues a follow-up or retries automatically. Refuse a paused chat, a submission that would overtake pending input or an attempt to steer a provider without steering support. A definite busy refusal puts the step in **Needs attention** for explicit retry. Keep counting launch attempts when a step claims one, including a later refusal. Make that visible when displaying a budget.

Capture the target under the existing chat admission checks. Preserve workflow scope, current permissions, ownership, executor, transcript view and command-mode restrictions. Once a steer targets an active turn, never redirect it to another turn. If delivery is uncertain, record **outcome unknown** and do not resend. Simulation and replay must distinguish a new turn, a steer, a refusal and an uncertain delivery. Test the race where the turn ends or is replaced during submission.

#### Workflow messaging

Use `wf.resume_chat` to send an ordinary prompt to one chat. Keep the originating run identifiable in the UI without inserting a sender prefix into the prompt.

For several chats an author can loop over IDs. Each call is a separate attempt. A refusal can stop the loop before later recipients are reached. Workflow Python drops `wf.send_message`, queued notifications and batch receipts.

Interactive Garcon Script has a separate reason to keep both functions. `resume_chat` targets direct children. `send_message` can reach other authorized chats under the messaging rule. Combining those permissions would change who can contact whom.

### Submit a turn and read its result

Use `wf.get_turn(receipt, *, wait=True, check=True)` as the only workflow result lookup. Pass the receipt returned by `wf.start_chat`, `wf.resume_chat` or `wf.run_shell`. It keeps the chat and turn IDs together and records how the prompt was delivered. All supported lookups already have that receipt. A separate two-ID form would let callers accidentally mix IDs from different submissions.

#### Named receipts and turn results

Use formal records for submitted work and its result. Represent them with Rust structs and enums, matching TypeScript types at shared boundaries and named `TypedDict` definitions in a workflow-specific Python stub. Authors keep the familiar `receipt["chat_id"]` and `result["text"]` syntax. These definitions belong in tooling. A workflow needs no imports or class declarations.

| Submission | Receipt type | Result of `get_turn` or the blocking call |
|---|---|---|
| Conversational start or resume | `ChatReceipt` | `ChatTurnResult` |
| Shell start, including the explicit Shell agent spelling | `ShellReceipt` | `ShellTurnResult` |

`TurnReceipt` and `TurnResult` are the corresponding unions. Add a required `kind` tag to both receipts and results so callers can distinguish `"chat"` and `"shell"` in mixed collections. Overload `get_turn` on the receipt type. Both `wait` modes and both `check` settings preserve the result type. A successful `wf.fork` returns a `ChatTurnResult`. Fork and signal producers keep their existing failure handling. Neither accepts `check=` in this design.

Each receipt has exactly five fields. The opaque `receipt_id` identifies the submission attempt. `chat_id` and `turn_id` identify the accepted turn. All three are strings. `kind` selects the record type and `delivery` is `"started"` or `"steered"`. A Shell receipt always reports `"started"`. Multiple steers can have different receipts for the same turn.

Validate every field against a confirmed submission in this run. Reject missing, extra, foreign, altered or unconfirmed values. Derive the result kind and delivery from the journal. Copying a valid receipt within the run is fine. Mutating a Python copy cannot change the recorded submission. A receipt confirms acceptance. The command or agent can still fail later.

#### Blocking calls

Keep the blocking calls as convenience wrappers over the same operations. Both forms submit the same prompt and read the same result. Only the expanded form exposes the intermediate receipt to Python.

| Form | Python |
|---|---|
| Submit and wait | `receipt = await wf.start_chat(prompt)` followed by `answer = await wf.get_turn(receipt, wait=True)` |
| Shorthand | `answer = await wf.start_chat_blocking(prompt)` |

The same rule applies to `wf.resume_chat_blocking(chat_id, prompt, allow_steer=True)`. Forward the arguments to `wf.resume_chat`, then wait on the returned receipt. Preserve the receipt’s delivery mode. A pair of IDs identifies the turn. It cannot distinguish separate steers of that turn.

#### Three reviewers in parallel

Start all three chats before reading any answers. Each submission waits only for acceptance. The agents can work concurrently even though Python collects their replies in order.

```python
async def run(wf, inputs):
    receipts = {}
    for role in ["correctness", "performance", "coverage"]:
        receipts[role] = await wf.start_chat(
            "Review the changes for " + role + ".",
            model=inputs[role],
            project=inputs["project"],
        )

    answers = {}
    for role, receipt in receipts.items():
        result = await wf.get_turn(receipt)
        answers[role] = result["text"]
    return answers

workflow(
    name="Three reviews",
    inputs={
        "project": "project",
        "correctness": "model",
        "performance": "model",
        "coverage": "model",
    },
    run=run,
)
```

Use `wf.parallel` when each branch has its own sequence of operations, such as asking for a decision and following up with its reviewer.

#### One result shape for both wait modes

`wait` controls timing alone. `await wf.get_turn(receipt)` waits in the calling branch until the turn ends or its outcome can no longer be established. `await wf.get_turn(receipt, wait=False)` returns an immediate snapshot, which may still be `running`. For the same observed state the two calls give the same result. Each successful read returns a fresh typed record. A previously returned snapshot never updates in place.

| Keys present on every read of that kind | Value |
|---|---|
| `kind` | `"chat"` or `"shell"` |
| `chat_id`, `turn_id` | The original accepted IDs as strings |
| `delivery` | `"started"` or `"steered"`, taken from the confirmed submission |
| `status` | `"running"`, `"completed"`, `"failed"`, `"interrupted"` or `"unknown"` |
| `error` | A short diagnostic string for a failed, interrupted or unknown outcome. Otherwise `None` |
| Chat only · `text` | Final reply on success. Otherwise `None` |
| Chat only · `checkpoint` | Verified fork point when available on success. Otherwise `None` |
| Shell only · `exit_code`, `output`, `complete` | Integer exit code, string output and a boolean indicating complete capture. Each is `None` while running or when that value is unavailable |

Use `text`, as in Garcon Script. The key is always present for a conversational turn. Check `status` to decide whether the turn has completed. An empty string is a valid answer or command output. A running read exposes no partial reply.

`check=True` is the default in both modes. A failed, interrupted or unknown turn pauses the branch in **Needs attention** and shows the recorded outcome. This keeps a failed test command from silently sending a workflow on to deployment. With `check=False`, Python receives that same outcome as data, including any verified Shell failure details. A `running` snapshot always returns normally. An unknown result provides no evidence that the operation is safe to repeat.

For example, `await wf.get_turn(receipt, wait=False, check=False)` inspects the status immediately, including errors. `await wf.get_turn(receipt, check=False)` waits for the outcome so Python can handle a failed reviewer alongside successful siblings. Use a waiting read whenever the next step needs the answer. Avoid polling loops.

The three `*_blocking` calls pass `check` to their waiting read. It has no effect on submission. Invalid receipts, refused submissions and uncertain delivery never produce a turn result through this option. Interactive Garcon Script keeps its immediate, paged `get_turn(turn)` behavior. Workflows need no additional `wait_turn` operation.

#### Passing records through Python

All keys for the selected record type are required. Use explicit `None` for unavailable values. Preserve those keys as JSON `null` across the workflow host, simulation, run journal, replay and final output. Distinguish a missing key from a present null value at each typed boundary. A completed chat has a string reply. A successful Shell result requires exit code zero, a boolean `complete` and a string `output`. `complete` is `False` when Garcon shortens output to retain the last 64 KiB or to fit standard output into a 192 KiB JSON string. Require evidence of a final reply. Preserve an explicitly returned empty string. Missing evidence stays unknown.

Preserve nulls in declared nullable fields in the Monty bridge and workflow record validator, including model inputs, whole results, lists, parallel outputs and data passed to another step. Keep the depth and size limits and continue to reject nulls in required non-null fields. Keep interactive Script’s existing validation. A checkpoint stays an opaque, run-scoped handle. Project it to its display reference in output or ordinary data. Only a valid live handle for this run can authorize a real point fork. Rebuild the handle from the saved checkpoint on replay. Never treat a display reference or simulated checkpoint as live authority.

Type-check the examples against the workflow stub. Test all four records through the Rust, TypeScript and Python boundaries, including omitted keys, extra keys, mismatched tags, nulls, empty strings and zero exit codes. Exercise a complete result returned directly and nested in a parallel result. Verify that editing one snapshot cannot affect a later read.

#### Which answer belongs to the workflow?

Suppose the workflow submits turn A. A finishes, then a person, another agent or a schedule starts turn B in the same chat. B might even finish before Python continues. The workflow must receive A’s answer and checkpoint, or A’s failure or interruption. A successful B cannot turn a failed A into a success.

1. For a new turn, reserve or obtain the accepted `chat_id` and `turn_id` before dispatch. Bind them to the workflow run, submission and attempt. Start observation before the agent can reply. Check that the accepted identity matches the reservation.
2. Accept completion only for that turn. Follow a Garcon Script continuation only when Garcon explicitly links it to the original request. Ignore unrelated turns, even if they finish between the request and its linked reply. Steering within A may influence A’s answer because it is still the same turn.
3. Capture the provider’s final reply and its matching checkpoint when available, or the verified Shell outcome. Keep the result separate from the current chat selection and later turns. Release the live observer promptly when the outcome is captured. Commit the bounded outcome to the run journal before returning the completed result to Python.
4. Replay the recorded outcome. If a restart or lost evidence prevents trustworthy confirmation, report **outcome unknown**. Never consult the latest message, wait for chat idleness, switch to another turn or resend the prompt to fill a gap.

Reading A’s answer leaves the conversation where it is. A subsequent `resume_chat_blocking` continues the current chat and may include B’s work. To branch from A specifically, use `wf.fork` with A’s checkpoint when it remains valid. An existing chat keeps its owner and current target rules.

**Regression case.** Have A finish immediately, delay the workflow journal write, then start and finish B before the workflow reads A. Assert that A’s text and checkpoint survive. Repeat with A interrupted and B successful, a linked Script reply, and a restart on either side of the journal commit. For steering, also test completion before acknowledgment, two steers sharing one answer, replacement before delivery, and cancellation of the wait without stopping the chat.

#### Replay, simulation and retry

A delayed read needs evidence even when the agent finishes before Python receives its receipt. The in-memory command ledger can expire and omits the fork checkpoint. Capture one bounded outcome per logical turn in the run journal and let confirmed submissions reference it. Keep separate delivery records for each steer. Bound live observations and result storage per run. Reserve capacity before dispatch and share observation across readers. Stop observing when the evidence is saved or the run ends. Passive observation must leave independent chats, handoffs, Script execution and Stop behavior intact. An independent chat can outlive the workflow.

Record what each read observed. If `check=False` returned `unknown` and trusted evidence for that exact turn arrives later, subsequent reads may see the reconciled outcome. Preserve the original snapshot and any decisions already made. An unresolved effect remains visible even after Python returns. If one `wait=False` call saw `running` and a later read saw `completed`, replay must preserve both snapshots across a restart. Reuse the saved outcome on subsequent reads. Simulate out-of-order replies, repeated reads, shared steered answers and a failed turn alongside successful siblings. Use one graph step and one scenario entry for a blocking call, with the submission and result linked in its detail.

A read never consumes a launch or resends a prompt. A receipt always identifies the original attempt. Offer **Retry** only where a new submission is possible.

| What happened | Recovery |
|---|---|
| Definite refusal before acceptance | Allow an explicit retry of the submission after rechecking the target and rules. |
| Python received a receipt | Keep it fixed. A read of a confirmed failure remains a failure. The author can plan for this using `check=False` and submit fresh work explicitly. A paused read of a confirmed failure has no retry. Abandon that run to start over. |
| A blocking step definitively failed before Python received a result | **Retry** can start a fresh submission attempt on that step. Keep the previous attempt visible. Show that rerunning can repeat side effects. Exclude accepted steers and producers with even one durably accepted signal, including a signal whose callback has yet to start. A refusal before acceptance preserves the original steering option on retry. If an earlier resume started a new turn, require an idle target again. Never change that retry into a steer. |
| Delivery or outcome is unknown | Keep the evidence and offer reconciliation or abandonment. Never offer a resend while uncertain. |

The blocking shorthand has the same submission and read behavior as the expanded form. Its retry boundary is the whole step because Python never sees the intermediate receipt. Once Python receives any result, including a failure through `check=False`, that observation is fixed.

**Acceptance cases.** Submit A, share its chat link, submit B and let A fail. Neither a read nor a retry can substitute another turn for A. Retry a failed blocking command explicitly and verify a separate attempt, with no replay of successful siblings. Test both wait modes at every reachable status with both `check` settings. For completed results assert identical keys and values, including empty text and missing checkpoints. Reject modified, simulated and cross-run receipts in live runs. Give two confirmed steers distinct receipts for the same answer and a third uncertain steer no receipt. Confirm repeated reads reuse the stored outcome and consume no launches. Exhaust observation capacity and verify refusal before dispatch. Refuse steering on an unsupported busy provider. Test that `run_shell_blocking(..., check=False)` returns the recorded nonzero exit and output without offering a retry once Python has observed the failure.

### Shell uses the same receipt and result rules

Both Shell calls select `agent_id="shell"` and forward the other arguments unchanged. The unsuffixed call returns at acceptance. The `_blocking` call waits for the completed result.

| Shell call | Equivalent chat call |
|---|---|
| `await wf.run_shell("bun run test", project=project)` | `await wf.start_chat("bun run test", agent_id="shell", project=project)` |
| `await wf.run_shell_blocking("bun run test", project=project)` | `await wf.start_chat_blocking("bun run test", agent_id="shell", project=project)` |

Start independent commands before collecting their output. Both commands can run concurrently on the chosen executor.

```python
async def run(wf, inputs):
    project = inputs["project"]
    tests = await wf.run_shell("bun run test", project=project)
    lint = await wf.run_shell("bun run lint", project=project)
    test_result = await wf.get_turn(tests)
    lint_result = await wf.get_turn(lint)
    return {"tests": test_result["output"], "lint": lint_result["output"]}

workflow(name="Check project", inputs={"project": "project"}, run=run)
```

Normalize each shorthand to its matching chat call before inspection and execution, retaining the source location. Both spellings share validation, executor and command mode selection, permissions, preview, simulation, dispatch, cancellation, retry and replay. A wrapper adds no extra graph node, journal entry, launch or approval. Return the underlying receipt, result or error unchanged.

The Shell agent determines command behavior.

- Accept a command only through the shorthand or an explicit literal `agent_id="shell"` on a start call. Both require a literal command string. Resolve a command mode on the project’s executor. A model picker, a conversational default or Notes mode must never turn a prompt into an executable command.
- Pass `data=` through `GARCON_WORKFLOW_INPUT_JSON`. Appending JSON to the command as conversational agents do with prompts would change the command source.
- The result includes the shared fields and `exit_code`, `output` and `complete`. A confirmed nonzero exit or signal termination fails the command, and so does a command that Shell fails for another reason, such as a report of its working directory that Garcon cannot use. A user cancellation reports `interrupted`. Missing termination evidence or incomplete capture after a successful exit leaves the outcome unknown. Garcon keeps the last 64 KiB of what a command prints, counting standard and error output together. A successful command whose output was cut off at that limit completes with `complete` set to `False`. Its `output` holds the retained standard output, and the retained error output stays in the Shell chat. If JSON escaping makes standard output exceed 192 KiB as a JSON string, Garcon keeps the longest suffix that fits and sets `complete` to `False`. Check `complete` when the workflow relies on the whole output. Both wait modes apply the same `check` policy. Shell has no conversational checkpoint. Both resume variants refuse Shell chats.

## Launch inputs and later questions

Use the same field types and controls in the launch form and in `wf.ask()`. An author can ask for any available model or project at either point, including a choice that was unknown when the run started. A later question may be conditional or repeated. Record each answer when it is submitted. Keep earlier answers intact.

Pass exactly one of `fields=` or `choices=` to `wf.ask`. Reject an empty field mapping or an empty list of choices. A fields form returns the submitted mapping. Each choice has a unique nonempty `id` and an optional `fields` mapping, for example `choices=[{"id": "accept"}, {"id": "revise", "fields": {"feedback": "text"}}]`. Return `{"choice": "revise", "feedback": "..."}` for that choice. Reserve `choice` for the selected ID. Require all fields on the selected form and reject unexpected keys, including fields belonging to another choice.

The launch form is optional. Cancelling it creates no run. With no launch inputs, the workflow receives an empty mapping and can begin with a question. The run then exists and waits for an answer. Do not require a placeholder agent or project just to start such a run.

| Field | Value | Picker |
|---|---|---|
| `text`, `number`, `boolean`, `json` | The submitted string, number, boolean or JSON value | Multiline text, numeric input, checkbox or multiline JSON editor |
| `model` | Executor ID, agent, model, optional API provider, endpoint and reasoning effort | Settings → Automation model selector with the chosen executor’s catalog |
| `project` | Executor ID and project path | New Chat’s executor and Project Path controls, including pins, browsing and manual entry |
| `{"type": "project", "allow_new": True}` | The same project value, allowing a path that does not exist yet | The same controls, with support for a proposed destination |

Keep the executor in each model and project value. A separate form-wide executor field cannot describe two projects on different machines. With one executor the UI may hide the selector. With several, choosing an executor can prefill untouched fields. Preserve deliberate selections when another field changes. Choosing a pin from a different executor switches the path and executor together for that field. Refresh that executor’s pins and model catalog as appropriate. Browsing requires Files on the selected executor. Keep manual entry available even when browsing is unavailable.

A normal project field selects an existing directory. A destination field can name a future checkout or output folder. Selecting that path has no filesystem side effects. The directory browser can offer an explicit **Create folder** action. Before launching a chat or command, the executor must resolve its working directory to an existing folder. A proposed output path can still be passed as data before it exists.

## Passing selections to steps

Use structured values in the browser, Python and journal. A script can pass a value unchanged or compare executor IDs with `executor_of(value)`. Use stable IDs for execution. Display names and manager-local aliases are unsuitable as stored identities. A compact string can be an import convenience later.

Constructors use keyword-only arguments. Apply the same record types to picker results, saved defaults and later answers.

| Constructor | Exact Python record |
|---|---|
| `create_model_spec(*, executor_id, agent_id, model, provider_id=None, endpoint_id=None, reasoning_effort=None)` | `ModelSpec` with `kind="model"` and all six argument names as keys |
| `create_project_spec(*, executor_id, project_path)` | `ProjectSpec` with `kind="project"`, `executor_id` and `project_path` |

Required arguments are nonblank strings. The last three model arguments accept a nonblank string or `None`. Keep their keys even when unset. An endpoint requires a provider. Use the selected executor’s catalog to validate the route and reasoning effort. A project path belongs to its executor. `allow_new` affects the picker alone. `executor_of(spec)` returns the record’s `executor_id`. Neither record carries permissions.

Use one explicit conversion at the workflow boundary. Python uses `executor_id`, `agent_id`, `model`, `provider_id`, `endpoint_id`, `reasoning_effort` and `project_path`. Their shared API names are `executorId`, `agentId`, `model`, `apiProviderId`, `modelEndpointId`, `thinkingMode` and `projectPath`. `kind` has the same spelling in both. Test both directions with a remote model and path, missing optional values represented by nulls, a mismatched executor and a stale provider.

Include literal fixed selections found in the source in the launch preview. A computed selection must match a previewed, approved value or a selection actually submitted for this run. Compare the complete resolved identity, including the executor, provider route and project where applicable. An approved model and a separately approved project can be paired on their common executor within the permitted scope. The model’s route and the project’s location each stay intact. A path supplied as ordinary text never authorizes a working folder. A typed prospective project can become a working folder once the selected path exists and its resolved target passes the same checks as an existing project. Recheck provider revisions and canonical paths before dispatch. A changed target requires a fresh choice.

A question during a run can use the same field types as the launch form. This example asks again only when a single chat would combine selections from different executors.

```python
async def run(wf, inputs):
    prompt = "Choose a reviewer and project"
    while True:
        answer = await wf.ask(
            prompt,
            fields={"reviewer": "model", "project": "project"},
        )
        reviewer = answer["reviewer"]
        project = answer["project"]
        if executor_of(reviewer) == executor_of(project):
            return await wf.start_chat_blocking(
                "Review the changes.", model=reviewer, project=project,
            )
        prompt = "Choose a reviewer and project on the same executor."

workflow(name="Choose a reviewer", run=run)
```

A form may collect values for unrelated operations on different machines. Check compatibility per call. Garcon must reject a chat that combines a model on one executor with a working directory on another, even if Python omits the check. Never silently move work or reinterpret a path. Shell needs only the project.

Choose among previously submitted models with ordinary Python. This replaces the fixed `model_input` binding and the requirement to find a model common to several executor catalogs. Here the caller supplies a recorded quota result and a project compatible with the selected reviewer.

```python
async def review_with_quota(wf, inputs, project, has_quota):
    reviewer = inputs["reviewer_1"] if has_quota else inputs["reviewer_2"]
    return await wf.start_chat_blocking(
        "Review the changes.", model=reviewer, project=project,
    )
```

Quota policy belongs to the workflow. Garcon does not probe quota or switch reviewers after dispatch.

## What preview and simulation can show

- **Preview** lists possible operations in the saved source. For example, a Shell command inside `if inputs["run_tests"]` is visible even when the box is unchecked. Show the literal command, permission settings and known destinations. Label unresolved selections **Chosen later**. A conditional step can wait until it runs to resolve its executor.
- **Simulation** shows the path taken with the supplied answers and mock results, including repeated steps, parallel branches and the next unanswered question. With the box unchecked, the test command does not appear as an executed step. Use the same input controls as a real run and offer offline mock values. Simulation never contacts a provider or creates a directory.
- **Run history** shows actual invocations, their resolved targets, attempts and results. Replay uses the recorded answers and outcomes.

Extend the existing Python syntax visitor to record each workflow call’s kind, location and inspectable settings during validation. Include calls in local functions and untaken branches. This gives the editor and controller the step information previously supplied by public declarations. It requires no prediction of Python control flow or number of iterations.

Keep Shell source, explicit permission settings, decision schemas and signal schemas literal at the call. Reject a computed Shell command or a permission mode supplied through a variable during validation. A helper can accept a prompt, data, model or project and pass those values through. If a call supplies `model=` or `project=`, its argument must evaluate to the corresponding typed selection. To inherit a default, omit that keyword. Passing `None` is invalid. This restriction lets Garcon show potential commands and infer the permissions needed across branches without another workflow setting.

## Defaults and permissions

- Keep **Run defaults** optional and collapsed. **Default model for this run** changes only the current launch. Resolve explicit call arguments first, followed by temporary run defaults, saved defaults and executor defaults. Resolve model and project as whole executor-qualified values. Show defaults for the choices a step can inherit. A model field prefill only initializes that input. A Shell step ignores conversational model defaults. Reject contradictory arguments, unavailable explicit targets and cross-executor combinations before dispatch. Require a selection when no approved default can fill a required value. Never silently switch to Local or to a different model. Launching leaves the saved workflow unchanged.
- A saved input prefills its field. **Run again** prefills the original launch values and revalidates them. A new run asks its own later questions.
- Show that submitted selections can be combined and reused by the workflow during this run. Avoid repeat prompts for ordinary reuse. A model response or an arbitrary dictionary cannot approve a new destination.
- Keep provider tool permissions and Garcon Script restrictions separate from both values. Combine inspectable call settings with defaults for the launch preview. Use **Run with bypass** when required. At dispatch check the resolved destination and live rules. A later choice cannot silently introduce bypass or widen Script authority.
- Pin a schedule’s supplied launch values and revalidate them at each start. Preserve the existing schedule restrictions, including no bypass. A scheduled run that reaches a question waits for a person.

## Recording calls and recovering a run

Keep the source revision fixed for the run. Give each call site an internal identity within that revision. Offer optional `name=` for readable graph labels and matching saved simulation results across edits. If a match becomes ambiguous or incompatible, ask for a new mock result. Source coordinates help navigate to the call. Each invocation has its own run, branch and sequence identity, even when a loop or helper executes the same line twice. Keep simulation results distinct by call site, branch and occurrence.

Record each answer with its origin and occurrence. Bind model choices to the provider revision and existing project choices to the canonical directory when the user submits them. A proposed directory can be selected before it exists. Resolve it on its own executor before first use as a working directory and keep that binding for later uses. Before dispatch, save the resolved executor, canonical working directory, model route, provider revision and effective permissions for that operation as applicable. Retain references to newly selected executors and providers. Concurrent branches and repeated calls must preserve their individual choices.

A manual addition to an active run must identify an inspected operation, the occurrence that prompted it and an authorized target with concrete arguments. It cannot extend the workflow’s permissions.

Replay never asks an answered question again or repeats a completed operation. An explicit retry rechecks its recorded destination and current rules. A changed destination requires a new choice.

### Signal producers

Keep the existing three ways to consume signals. Put the producer prompt, signal name, literal schema and subscriber callbacks on the call. Each call starts one producer and registers subscribers before dispatch. These calls accept the same conversational model, project, data and permission settings as a chat start. A subscriber is a named async function receiving its branch and an item with `key` and `data`.

| Call | Result after confirmed producer success, closure and all accepted work settling |
|---|---|
| `wf.each_signal(prompt, signal=..., schema=..., callback=..., ...)` | An ordered list of `{key, value}` entries from one callback |
| `wf.each(prompt, signal=..., schema=..., subscribers=..., ...)` | A mapping from subscriber name to its own ordered list of `{key, value}` entries |
| `wf.collect_signals(prompt, signal=..., schema=..., ...)` | An ordered list of `{key, data}` entries without a callback |

The order is durable acceptance order. Keep the producer’s turn outcome in its step details. The first durably accepted signal makes producer retry ineligible, even if a subscriber is still queued. Test that a producer failure at this point retains the queued item and cannot start a second producer attempt. Deduplicate the same key and payload for that producer. Reject conflicting reuse of the key. A successful producer with no items returns empty collections. A failed or unknown producer cannot be mistaken for an empty success.

## Parallel execution

Pass named async functions to `wf.parallel`. Each call waits only in its own branch.

```python
async def run(wf, inputs):
    project = inputs["project"]

    async def correctness(branch):
        return await branch.start_chat_blocking(
            "Check correctness.", model=inputs["reviewer"], project=project,
        )

    async def performance(branch):
        return await branch.start_chat_blocking(
            "Check performance.", model=inputs["reviewer"], project=project,
        )

    return await wf.parallel({
        "correctness": correctness,
        "performance": performance,
    })

workflow(
    name="Parallel review",
    inputs={"project": "project", "reviewer": "model"},
    run=run,
)
```

The two reviewers can run concurrently. Each branch can ask a question, loop, fork from a checkpoint or start another parallel group. The result is keyed by branch name regardless of completion order.

Passing callbacks lets Garcon assign the child context before any calls are made. Passing an already created coroutine would bind the parent context too early. Defer arbitrary coroutine and generator support.

## Failure and recovery

Let active siblings finish and retain their results. An unhandled failure prevents a successful join until resolved. An author using `check=False` can decide how to combine outcomes. A new submission always needs a distinct attempt. Never resend a prompt during recovery or replay.

## Execution policies

1. **Stopping a run.** While the run is live, Stop fences new dispatches and requests cancellation of each still-active turn the run started, including a resume in an existing chat and a submission whose receipt Python has already received. Target only the captured turn. Test a late admission acknowledgment after Stop. Cancel the newly confirmed turn if it is still active, leave a replacement alone and keep uncertain dispatch unresolved. A steer or a waiting read grants no cancellation rights. Normal completion leaves outstanding independent turns running. Creating a turn in someone else’s chat never transfers ownership of that chat for archive or deletion.
2. **Bypass for a manual run.** **Run with bypass** covers the previewed work for this run. Allow subsequent starts, resumes and steers of the run’s own chats within that approved scope without another prompt. Verify the executor, canonical project, agent, provider route and permission ceiling at dispatch. Approval for that work never grants access to unrelated bypass chats. When a user selection would newly authorize bypass, show the affected settings and destination and use **Submit with bypass** once on that question. If the combination becomes known only at dispatch, obtain that decision once there. Reuse it within its scope for the rest of this run. A scheduled run cannot use bypass. A changed destination or wider authority requires a fresh choice. Test repeated resumes, external chats, provider edits, project moves and scheduled runs.
3. **Independent branches.** If one branch needs attention, allow the other branches already in that group to continue through their own questions and subsequent steps. Block their parent at the join. A run-wide Stop, invalid replay or exhausted shared budget still takes precedence. Test a failed reviewer alongside a sibling that asks for input before launching its next chat.
