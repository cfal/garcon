# Workflow engine

Write workflows in **Python**, simulate a scenario without side effects, and inspect the graph of a real run. Rust owns permissions, scheduling, durable evidence and executor dispatch. The graph shows what happened; edit the Python source to change the workflow. A new review pass forks a chat at a chosen checkpoint rather than continuing an earlier chat in place.

A workflow connects ordinary Garcon chats, literal Shell commands and user decisions. It does not require Git, a PR, a particular AI provider or a shared checkout. A script says what may happen. A scenario says which inputs and outcomes to assume. A run records what did happen.

Open **Workflows** from **More actions → Workflows**, the workbench add-tab menu or the mobile navigation bar when enabled under **Settings > Appearance > Mobile navigation bar**. The Workflows dialog can be maximized and follows the application theme. It lists saved workflows, and **Search workflows** narrows the list.

The header offers **Import** and **New**. **New** opens a Python starter draft in the editor. **Import** reads a workflow bundle file, asks for a name and saves a copy in Workflows. The original file stays unchanged. A workflow runs from its saved copy. Import checks the file size before reading it and validates the source. Read failures and invalid sources leave saved workflows unchanged.

A **Drafts** section lists the drafts kept in this browser and marks edited ones. Open a draft to continue editing, or duplicate or delete it.

Each saved workflow shows its name, a **Revision N · History** link, **View runs**, and **Edit** and **Run** buttons. Its menu holds **Duplicate**, **Run defaults** and **Delete workflow**. **Edit** opens the latest save in the editor, and the editor's back arrow returns to the list. **View runs** filters the sidebar to every run of that saved workflow. **Duplicate** copies the source and run defaults under a new name. Schedules and run history stay with the original. **Run defaults** opens the Save dialog with the defaults, because defaults are part of a saved revision. **Delete workflow** removes the saved workflow and keeps existing runs. Pause every schedule that uses any of its revisions in **Scheduled Prompts** first.

Each **Save** stores an immutable revision. **History** lists the latest save first and labels it **Latest save**. Older saves show their relative order such as **1 save earlier** and a short digest. Each revision keeps its own identity even when its digest matches an earlier one. Select an earlier revision to label it **Selected earlier save**. The panel then offers **Compare saves**, **Run this earlier save**, **Edit as copy** and **Restore this save…**. **Restore this save…** opens a restore review that shows the prior source and the current latest source with their diff, and **Restore into draft** opens a draft from the earlier source. Saving that draft creates a new revision on top of the latest one, and older revisions stay in place.

Run a second simulation to compare it with the previous trace in the same editor. **Inspect first change** selects the operation in the current trace. Expand **Compare inputs and result** to see both records. Editing source or scenario inputs marks existing evidence stale. If the scenario changed while an answer was pending, simulate again before answering it.

The editor outline lists files and validated steps. Select a step to jump to its call. **Insert Python snippet** adds ordinary source at the caret and can be undone in one step. **Compare saves** displays source changes between two saves without changing the selection. The Save dialog can compare the draft with its linked latest revision.

Drafts and scenarios are local to this browser. The **Drafts** section keeps them across editor sessions, and they are cleared on logout or a confirmed account change. Saved revisions and run evidence remain on the controller. A temporary connection loss keeps local drafts. A confirmed account change closes open workflow dialogs and clears in-memory workflow state.

## Launch

The controller runs the [built-in evaluator](cli.md#python-evaluator) for workflow code. Signal producers and chat scripts use the evaluator on their own executor. Validation and simulation need no live execution and work on an unsaved draft.

Choosing **Run** on a saved workflow opens its preview. Review the inputs and steps, then start the run immediately. Scheduled starts are a separate optional path with their own rules.

A live run starts from a saved revision with its inputs. In the editor, **Run** on an unedited saved workflow opens the launch preview. With unsaved edits, **Save and run** stores a new revision first, so a run always names the revision it uses.

The launch dialog shows the revision and holds one control for each declared input. Text and JSON inputs accept several lines. A `model` input is the Settings model selector with the chosen executor's catalog. A `project` input has the executor and the **Project Path** picker that New Chat uses, with that executor's pinned paths underneath and actions to browse or pin. When several executors are configured, choosing another executor shows that executor's pins and catalog. A destination field also accepts a path that does not exist yet. A note explains that later steps can reuse these selections in this run.

Launch inputs are optional for the workflow author. A workflow with no declared inputs receives an empty `inputs` mapping and can ask its first question with `wf.ask`. Cancelling the launch dialog creates no run. **Run again** prefills the original launch values and revalidates them. **Run** stays unavailable until every input is valid and every selection is available on its executor. A new run asks its own later questions.

**Run defaults** is optional and collapsed. When some steps inherit their model, it holds **Default model for this run**, which is the Settings model selector. It starts on the saved run defaults and applies to conversational steps without a model of their own. Picking an agent or model there overrides the defaults for this run only, and **Use defaults** returns to the saved run defaults. The override never edits the saved workflow and changes no permission mode or Script rule. [Run defaults](#run-defaults) lists what a saved revision can supply.

A disclosure above **Steps** summarizes the controller operations a run can use across the workspace. **Steps** lists every call in the saved source, including a call inside a branch that one run may skip. Each step shows its literal prompt or command, agent and permission mode. Open a step to see its resolved executor, folder, model, provider, thinking mode, Script restriction and the most times it can run. A model or project that the workflow chooses while it runs is labelled **Chosen later**. When a step uses provider bypass, a notice explains that those agents can use provider tools without asking while Script rules still apply. **Run details** shows the launch limit and source digest. **Advanced options** hold an optional launch limit and an agent selector when a step needs one. An empty limit means no limit. One action starts the run. Choose **Run**, or **Run with bypass** when a step uses provider bypass. There is no separate acknowledgment and no fixed launch limit.

Starting checks that the launch still matches the preview digest you approved. If a previewed setting, folder, provider route or model revision changed after the preview was generated, the start is refused with `409 WORKFLOW_PREVIEW_CHANGED` and creates no run. The Run dialog discards the refused preview, fetches a fresh preview and keeps the refusal message visible. Starting then requires an explicit second click on **Run**, or on **Run with bypass** if the new preview requires bypass. The refreshed preview never starts the run by itself.

Chats with scripts enabled can read saved workflows. With the [workflows permission](script-permissions.md) a chat can create, change and delete them through [Garcon Script](garcon-script-reference.md#saved-workflows). History links each version saved by a chat to that chat. Before running a saved version, review its source and the workspace operations identified in the Run dialog.

A manual launch by a signed-in browser administrator authorizes the controller operations shown in its preview. A valid plan always shows the full set, which can read, resume and stop chats, manage tickets and schedule prompts across the workspace. The workflow can choose chats on any executor and workspace tickets as it runs. Garcon keeps the provider, project and executor identity checks and evaluates live rules on each new operation. A manual workflow agent runs as an interactive turn and may pause on an Ask rule through the usual approval card in its chat. Workflow questions are `wf.ask` steps answered in the run. A scheduled run never runs in provider bypass and never approves an Ask rule on its own. Ordinary Script policy does not gate workflow signals.

### Session capacity

The controller shares `GARCON_MAX_SESSIONS` across ordinary chats and workflow runs on Local and remote executors. It defaults to 50. Set it to `0` to disable the limit.

At capacity, a step that needs a new agent session stays **Pending**. Resuming a chat with an existing agent session can proceed immediately, even if the chat is idle. A waiting step stays in the workflow, outside the chat’s message queue. It creates no child chat or attempt and spends no launch credit. Runs take turns as places open. If a provider changes while a start or fork waits, Garcon checks the launch again before spending a credit. A waiting resume checks the current chat settings and whether the chat has acquired a session. Stop or abandon a run to cancel its waits. After a controller restart, the driver checks capacity again for pending steps.

Ordinary chats can start while a workflow prepares a launch. If another chat takes the last place after the step is claimed, that attempt counts toward the launch budget. A fresh start that Garcon fully rolled back shows **Failed** with `SESSION_LIMIT`. Once capacity is available, choose **Retry** if the run has budget left, or extend its budget first. A resume or fork may already have recorded input or copied history. If the step shows **Unknown** with “Session limit reached”, inspect the target chat and executor before abandoning the run or starting another. Garcon does not automatically repeat an uncertain action.

## Run Defaults

**Run defaults** are saved with each revision and apply to every step that leaves a choice open. Open them from the editor toolbar or from a saved workflow's menu. Changing them is a workflow edit that stores a new revision. A launch never edits them.

| Setting | Effect |
| --- | --- |
| Agent and model | The default agent, provider, endpoint, model and thinking mode for conversational steps without their own model |
| Project Path | The default executor and folder for steps without their own project |
| Inputs | Saved values that prefill the launch inputs, with a picker for each `model` input |
| Provider permissions | The provider permission mode for steps without an explicit mode |
| Garcon Script restriction | **Use executor rules**, **Read-only** or **Off** for the agents the workflow starts |
| Reset defaults | Clears every default so steps use their executor and agent defaults |

The saved run defaults travel with the revision. A saved input only prefills its field, so you can change it for one run. A selection in the launch dialog is a launch input. Garcon validates it, freezes it with the run's other inputs and uses it again in replay and schedules.

A step resolves each choice in order. An explicit argument in the call wins, then a choice made under **Run defaults** in the launch dialog, then the saved run default. A step with none of these uses the normal executor and agent defaults. Garcon resolves a model and a project together as whole executor-qualified values on the selected executor, and it never falls back to Local or to a different model. A Shell step ignores the conversational model defaults. A call that combines contradicting arguments, an unavailable explicit target or a model and folder on different executors is refused before dispatch. When no approved default can fill a required value, the step asks for a selection. For Script, an explicit call restriction wins over the run default and the executor rules stay the ceiling, so a restriction can only narrow access. Run defaults are part of the saved bundle, so editing, duplicating and restoring a revision carry them. The launch preview shows the resolved values and dispatch uses the same values.

## Write workflow.py

Use the Monty subset of Python. Each bundle requires `semanticsVersion` set to `garcon-workflows/5 monty-1.7.0`. Capture supplies it. The digest covers the tag, entry and sorted paths with their content hashes. Missing or different tags cannot run. Capture at most 64 files and 1 MiB including canonical relative paths of up to 512 bytes each. Use absolute imports of captured Python helpers only. In the entry module at load time, `bundled_text("prompts/review.txt")` reads a captured UTF-8 file.

Register the workflow once with `workflow(...)`. `name` labels its library entry and its runs, `run` is the entry coroutine and `inputs` is its optional launch form. Write each operation where it happens as an awaited call on `wf`. The entry function receives `wf` and the submitted `inputs`.

```python
async def run(wf, inputs):
    draft = await wf.start_chat_blocking(
        "Draft a short release note.", name="write", data={"topic": inputs["topic"]},
    )
    while True:
        answer = await wf.ask(
            "Approve the draft?",
            name="review",
            choices=[{"id": "approve"}, {"id": "revise", "fields": {"feedback": "text"}}],
        )
        if answer["choice"] == "approve":
            return draft
        draft = await wf.fork(
            draft["checkpoint"], "Apply the requested changes.", name="fix",
            data={"feedback": answer["feedback"]},
        )

workflow(name="Release note", inputs={"topic": "text"}, run=run)
```

Each pass forks the most recent draft. Each call is one step. The optional `name=` gives a step a readable label, lets saved simulation results match the same call across edits and must be unique in a revision. Without one Garcon identifies the step by its source line and column. A call in a helper or a loop runs once per invocation, and each invocation is its own operation.

Inputs support `text`, `number`, `boolean`, `json`, `model` and `project`. A `project` input selects an existing folder. `{"type": "project", "allow_new": True}` also accepts a proposed destination. A question can use every one of these types. Reserve `choice` for the selected ID of a decision. Use [script data types](garcon-script.md) for ordinary values. A step that omits a setting takes the [run defaults](#run-defaults), then its executor and agent defaults. `script_permissions="off"` disables Script for that agent, and a preset name or a dictionary of rules narrows the executor limits. Missing dictionary keys mean Deny. A signal producer's turn is emit-only and offers only `emit_signal`.

Host calls that read or change the workspace use Garcon Script names and keyword arguments, as in `await wf.list_chats(limit=10)`. Script itself stays synchronous, so a Script caller writes `list_chats(limit=10)`.

### Turn calls

| Call | What the caller waits for |
| --- | --- |
| `await wf.start_chat(prompt, model=..., project=...)` | A receipt for the accepted chat turn |
| `await wf.start_chat_blocking(prompt, model=..., project=...)` | The result of the accepted turn |
| `await wf.resume_chat(chat_id, prompt)` | Acceptance of a new turn in an idle conversation |
| `await wf.resume_chat(chat_id, prompt, allow_steer=True)` | A receipt for a new turn or for guidance submitted to the active turn |
| `await wf.resume_chat_blocking(chat_id, prompt)` | The completed answer to the new turn in that conversation |
| `await wf.resume_chat_blocking(chat_id, prompt, allow_steer=True)` | The final answer of the new or steered turn |
| `await wf.get_turn(receipt)` | The outcome of the submitted turn |
| `await wf.get_turn(receipt, wait=False)` | An immediate snapshot with the same keys |
| `await wf.fork(checkpoint, prompt, model=..., project=...)` | A completed answer in a new chat forked from that exact checkpoint |
| `await wf.run_shell(command, project=...)` | A receipt for a new Shell turn |
| `await wf.run_shell_blocking(command, project=...)` | The completed Shell result |
| `await wf.ask(prompt, fields=...)` or `await wf.ask(prompt, choices=...)` | The submitted fields, with `choice` for a decision |
| `await wf.parallel(members)` | Results keyed by branch name |

Each call suspends only its branch until it returns. Each parallel callback receives its own context with the same calls. A chat, fork or signal producer call also accepts `data=`, `agent_id=`, `permission_mode=` and `script_permissions=`. A setting that must be inspectable, such as a permission mode or a Script restriction, is a literal at the call. A prompt, `data`, a model and a project may be computed. Interactive Garcon Script stays synchronous.

A submission returns a receipt, and a read or a blocking call returns a turn result. Both are dictionaries with a `kind` tag, so `receipt["chat_id"]` and `result["text"]` read as ordinary Python.

| Submission | Receipt | Result of `get_turn` or the blocking call |
| --- | --- | --- |
| Conversational start or resume | `ChatReceipt` | `ChatTurnResult` |
| Shell start | `ShellReceipt` | `ShellTurnResult` |

| Receipt key | Value |
| --- | --- |
| `kind` | `"chat"` or `"shell"` |
| `receipt_id` | An opaque ID for this submission attempt |
| `chat_id`, `turn_id` | The accepted chat and turn as strings |
| `delivery` | `"started"` or `"steered"`. A Shell receipt always reports `"started"` |

A receipt confirms acceptance, and the agent or command can still fail later. Garcon validates every field of a receipt against a confirmed submission in this run and rejects a missing, extra, foreign or altered value. Several steers of one turn have different receipts with the same `turn_id`.

| Keys present on every read of that kind | Value |
| --- | --- |
| `kind` | `"chat"` or `"shell"` |
| `chat_id`, `turn_id` | The original accepted IDs as strings |
| `delivery` | `"started"` or `"steered"`, taken from the confirmed submission |
| `status` | `"running"`, `"completed"`, `"failed"`, `"interrupted"` or `"unknown"` |
| `error` | A short diagnostic string for a failed, interrupted or unknown outcome. Otherwise `None` |
| Chat only, `text` | Final reply on success. Otherwise `None` |
| Chat only, `checkpoint` | Verified fork point when available on success. Otherwise `None` |
| Shell only, `exit_code`, `output`, `complete` | Integer exit code, string output and a boolean for complete capture. Each is `None` while running or when that value is unavailable |

Every key is always present, with `None` for an unavailable value. An empty string is a valid answer or command output. A running read exposes no partial reply. Each read returns a fresh record, and an earlier snapshot never changes in place. A checkpoint is an opaque handle for this run, and only a live handle can authorize a real point fork.

`wf.get_turn` is the only workflow result lookup. Pass the receipt from `wf.start_chat`, `wf.resume_chat` or `wf.run_shell`. It keeps the chat and turn IDs together and records how the prompt was delivered.

- `wait` controls timing. `await wf.get_turn(receipt)` waits in the calling branch until the turn ends or its outcome can no longer be established. `await wf.get_turn(receipt, wait=False)` returns an immediate snapshot, which may be `running`. Use a waiting read whenever the next step needs the answer, and avoid polling loops.
- `check=True` is the default in both modes. A failed, interrupted or unknown turn pauses the branch in **Needs attention** and shows the recorded outcome, so a failed test command cannot send a workflow on to deployment. With `check=False` Python receives that same outcome as data, including the Shell exit code and output. A `running` snapshot always returns normally. An unknown result is no evidence that the operation is safe to repeat.
- A read never spends a launch or resends a prompt. A receipt always identifies its original attempt.

For example, `await wf.get_turn(receipt, wait=False, check=False)` inspects the status at once, including errors. `await wf.get_turn(receipt, check=False)` waits for the outcome so Python can handle a failed reviewer beside successful siblings.

The three `*_blocking` calls are shorthand for a submission and a waiting read. `answer = await wf.start_chat_blocking(prompt)` does the same as `receipt = await wf.start_chat(prompt)` followed by `answer = await wf.get_turn(receipt)`. They accept `check=` and pass it to the waiting read, where it has no effect on the submission. An invalid receipt, a refused submission and an uncertain delivery never produce a turn result through `check=False`. A successful `wf.fork` returns a `ChatTurnResult`. Interactive Garcon Script keeps its immediate, paged `get_turn(turn)`.

Start several chats before collecting their replies for simple parallel work. Each submission waits only for acceptance, so the agents can work at the same time even while Python collects their replies in order.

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

Garcon binds each submission to its accepted chat and turn before dispatch and saves one bounded outcome for that turn in the run journal. A later turn in the same chat cannot replace that answer or turn a failure into a success. Reading an answer leaves the conversation where it is, so a later `resume_chat_blocking` continues the current chat and may include other work. To branch from one exact answer, fork from its checkpoint.

### Resume and steer a chat

`wf.resume_chat` admits a turn in an existing conversation with its current settings and spends one launch. Both resume calls accept `data=` for the prompt input, attached as in a chat start. `allow_steer=True` lets the prompt guide a turn that is already running.

| Call | Idle chat | Busy chat |
| --- | --- | --- |
| `await wf.resume_chat(chat_id, prompt)` | Start a new turn and return its receipt | Refuse |
| `await wf.resume_chat(chat_id, prompt, allow_steer=True)` | Start a new turn and report `started` | Guide the eligible active turn and report `steered`, or refuse |
| `await wf.resume_chat_blocking(chat_id, prompt)` | Start a new turn and wait for its answer | Refuse |
| `await wf.resume_chat_blocking(chat_id, prompt, allow_steer=True)` | Start a new turn and wait for its answer | Guide the eligible active turn and wait for that same turn's final answer, or refuse |

A steer keeps the existing turn ID, and several steers of one turn can receive the same final text. The model may have finished deciding its response before the guidance arrived, so use the default when an independent answer is required. Delivery cannot guarantee that the model acted on the guidance. Once a steer targets a turn, Garcon never redirects it to another turn.

Both resume calls can wait for a free session before Garcon checks whether the chat is busy. With `allow_steer=True`, the step can join an eligible turn even if it starts while the step waits and all sessions are full. Once admitted, `wf.resume_chat` returns a receipt and `wf.resume_chat_blocking` waits for the answer. If the chat is busy and the step cannot steer, Garcon refuses the request without queuing a follow-up or retrying automatically. It refuses a paused chat, a submission that would overtake pending input, a Shell chat and a provider without steering support. A definite refusal puts the step in **Needs attention** for an explicit retry. When delivery is uncertain, the run records **outcome unknown** and never resends.

Workflow Python has no messaging call. To add work in a chat that a run did not start, resume it by ID, and loop over IDs to reach several chats with one attempt each. Interactive Garcon Script keeps `send_message` under its own messaging rule.

### Shell commands

`wf.run_shell` and `wf.run_shell_blocking` run a literal command on the project's executor. The first returns a `ShellReceipt` at acceptance. The second waits for the `ShellTurnResult`, including `exit_code`, `output` and `complete`. Each is shorthand for the matching chat call with `agent_id="shell"` and shares its validation, permissions, preview, simulation, dispatch, Stop, retry and replay.

| Shell call | Equivalent chat call |
| --- | --- |
| `await wf.run_shell("bun run test", project=project)` | `await wf.start_chat("bun run test", agent_id="shell", project=project)` |
| `await wf.run_shell_blocking("bun run test", project=project)` | `await wf.start_chat_blocking("bun run test", agent_id="shell", project=project)` |

Start independent commands before collecting their output, so both can run at once.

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

A command is a literal string, and Garcon resolves a command mode on the project's executor. A model picker, a conversational default or Notes mode never turns a prompt into an executable command. Shell takes no model, permission mode or Script restriction. Pass `data=` to send a record to the command in `GARCON_WORKFLOW_INPUT_JSON`, because appending JSON to the command would change the command source.

A confirmed nonzero exit or signal termination fails the command, and so does a command that Shell fails for another reason, such as a report of its working directory that Garcon cannot use. A user cancellation reports `interrupted`. Missing termination evidence or incomplete capture after a successful exit leaves the outcome unknown. Garcon keeps the last 64 KiB of what a command prints, counting standard and error output together. A successful command whose output was cut off at that limit completes with `complete` set to `False`. Its `output` holds the retained standard output, and the retained error output stays in the Shell chat. When JSON escaping would make that standard output exceed 192 KiB as a JSON string, Garcon keeps the longest suffix that fits and sets `complete` to `False`. Check `complete` before relying on the whole output. Shell has no conversational checkpoint, and both resume variants refuse a Shell chat.

### Models and projects

Workflow steps take records for `model=` and `project=`. Use a typed input or a constructor such as `model=create_model_spec(executor_id="local", agent_id="claude", model="haiku")` or `project=create_project_spec(executor_id="local", project_path="/work")`. Put `reasoning_effort` on the model and `project_path` on the project. Garcon checks literal settings before the run starts and computed values when the step runs. A literal dictionary is checked for the required fields up front. Its destination still resolves at the step so existing runs keep their recorded program.

Declare a `model` input to let a person choose the agent and model for a kind of step, and a `project` input to choose where a step runs. Pass them to each call with `model=` and `project=`. Several steps can share one input, and ordinary Python can choose between submitted models.

```python
async def run(wf, inputs):
    reviewer = inputs["reviewer_1"] if inputs["has_quota"] else inputs["reviewer_2"]
    return await wf.start_chat_blocking(
        "Review the changes.", model=reviewer, project=inputs["project"],
        data={"task": inputs["task"]},
    )

workflow(
    name="Review changes",
    inputs={
        "task": "text",
        "project": "project",
        "reviewer_1": "model",
        "reviewer_2": "model",
        "has_quota": "boolean",
    },
    run=run,
)
```

A model value holds an executor, agent, model, optional API provider, endpoint and reasoning effort. A project value holds an executor and a path. Both are dictionaries with a `kind` tag and snake_case keys. `executor_of(value)` returns the executor ID, so a workflow can compare executors before combining a model with a project. Each value carries no permissions.

| Constructor | Record |
| --- | --- |
| `create_model_spec(*, executor_id, agent_id, model, provider_id=None, endpoint_id=None, reasoning_effort=None)` | `{"kind": "model", "executor_id": ..., "agent_id": ..., "model": ..., "provider_id": ..., "endpoint_id": ..., "reasoning_effort": ...}` |
| `create_project_spec(*, executor_id, project_path)` | `{"kind": "project", "executor_id": ..., "project_path": ...}` |

Use a constructor to fix a target in the source. Required arguments are nonblank strings, an endpoint requires a provider and a model cannot select the Shell agent. Garcon validates each selection against its executor's catalog and resolves the working folder there. Garcon refuses a call that combines a model on one executor with a working folder on another, even if Python omits the check. It also refuses contradicting arguments and an unavailable explicit target, and it never moves work or reinterprets a path silently.

A computed selection must match a previewed, approved value or a selection actually submitted for this run. Garcon compares the complete resolved identity, including the executor, provider route and project. A path supplied as ordinary text never authorizes a working folder. A destination selection can become a working folder once the path exists on its executor and passes the same checks as an existing project. Before dispatch Garcon rechecks provider revisions and canonical paths, and a changed target requires a new choice. Quota policy belongs to the workflow, and Garcon neither probes quota nor switches models after dispatch.

### Ask a person

`wf.ask` suspends its branch until a person answers in the run. Pass exactly one of `fields=` or `choices=`. A fields form returns the submitted mapping. A choices form is a decision where each choice has a unique `id` and optional `fields`. The answer holds `choice` with the selected ID together with that choice's fields. Both forms also accept `data=` with a mapping for the step. Garcon records it as the step's input and shows it under **Inputs** in the step's details. The question card shows the prompt and its fields, so put anything the person must read in the prompt.

```python
async def run(wf, inputs):
    answer = await wf.ask(
        "Accept the review?",
        name="verdict",
        choices=[{"id": "accept"}, {"id": "revise", "fields": {"feedback": "text"}}],
    )
    if answer["choice"] == "revise":
        return await wf.start_chat_blocking(
            "Apply the feedback.", name="fix", data={"feedback": answer["feedback"]},
        )
    return answer

workflow(name="Revise a review", run=run)
```

Garcon requires every field of the selected form and rejects unexpected keys, including a field that belongs to another choice. An empty field mapping or an empty list of choices is invalid. A question may be conditional or repeated, and it can use every field type, including a `model` or `project` that was unknown when the run started. Each answer is recorded when it is submitted, and earlier answers stay intact. Workflow decisions stay separate from provider permissions and Script rules.

This example asks again only when a single chat would combine selections from different executors.

```python
async def run(wf, inputs):
    prompt = "Choose a reviewer and project"
    while True:
        answer = await wf.ask(prompt, fields={"reviewer": "model", "project": "project"})
        reviewer = answer["reviewer"]
        project = answer["project"]
        if executor_of(reviewer) == executor_of(project):
            return await wf.start_chat_blocking(
                "Review the changes.", model=reviewer, project=project,
            )
        prompt = "Choose a reviewer and project on the same executor."

workflow(name="Choose a reviewer", run=run)
```

For editor completion and type checking, keep [garcon_workflow.pyi](garcon_workflow.pyi) beside [garcon_script.pyi](garcon_script.pyi), because it imports record types from `garcon_script`. Put that directory on your Python language server's search path. Garcon supplies `wf` when the workflow runs, so a checker treats an unannotated `wf` as unknown and checks nothing. In a scratch copy, import `Workflow` from `garcon_workflow` and annotate the entry function. A callback takes the same `Workflow` type for its branch and `SignalItem` for its item. The stubs provide types only, so remove the imports and annotations before you save. Garcon rejects both in a saved workflow.

```python
from garcon_workflow import Inputs, Workflow

async def run(wf: Workflow, inputs: Inputs):
    return await wf.start_chat_blocking("Draft a note.", name="write", data={"topic": inputs["topic"]})
```

### Workspace operations

`wf.run_id` identifies the entire run. A successful agent result has
`text`, `chat_id` and, when confirmed, an opaque `checkpoint`. Use that checkpoint, never the
chat ID, to fork an exact result. Simulation produces distinct synthetic
addresses for different operations; these are not live chat links.

A signal producer call takes the producer prompt with `signal=` and a literal
`schema=`, and it accepts the same model, project, data and permission
settings as a chat start. `await wf.each_signal(prompt, signal=..., schema=..., callback=...)`
starts one callback per accepted item and returns ordered `{key, value}`
results. The callback is an async function that receives its branch and an
item with `key` and `data`. `await wf.collect_signals(prompt, signal=..., schema=...)`
returns ordered `{key, data}` entries after the producer succeeds and intake
closes. Use `await wf.each(prompt, signal=..., schema=..., subscribers=...)` for
several named subscribers of one producer. It returns a mapping from each
subscriber name to its own ordered list.

`await wf.sleep_until(instant)` accepts an ISO timestamp with a timezone and
up to millisecond precision. The deadline is normalized before it becomes
part of the operation. Simulation advances past the wait only when a matching
`timerFired` fixture is supplied. Timers do not use launch budget. Use a timer between polls of a Shell step that checks an external condition.

The ticket calls and `list_chats`, `search_transcripts`, `read_chat` and `schedule` take their options as keyword fields or as one dictionary placed after the required arguments, with the same names in both. `await wf.list_chats(filter="title:review", limit=10)` and `await wf.list_chats({"filter": "title:review", "limit": 10})` are equivalent. A single option is invalid on its own, so `wf.list_chats(10)` fails, and a call cannot mix the dictionary with keyword fields. The [ticket reference](garcon-script-reference.md#tickets) lists the fields of each ticket call.

Workflow calls to `list_chats`, `search_transcripts` and `read_chat` do not support the Script options `include` and `sort`. Search results come in relevance order. A chat listing returns 25 chats per page by default and at most 100. `before` and `after` need `ordinal`.

`await wf.list_chats(limit=10)` returns the current matching chat
summaries as `{items, total, next_offset?}`. It takes `filter`, `limit` and `offset`.
`await wf.checkpoint(chat_id)` captures a settled native
point from a workspace chat and returns an opaque checkpoint for `wf.fork`.
Capture is refused if there is no exact forkable point. Both operations record
their result once; replay does not re-list chats or capture a newer tip.
Simulation needs explicit workspace fixtures for both.

`await wf.search_transcripts(query, limit=5)` uses the workspace search index and
returns a bounded page as `{query, items, total, next_offset?, index,
removed_stale_result_count}`. Check the index coverage in `index`. It takes `filter`, `limit`, `offset`
and `snippet_limit`. `await wf.read_chat(chat_id, limit=5)` returns a bounded
tail, and `await wf.read_chat(chat_id, ordinal=42, before=2, after=2)` returns a
window around `ordinal`. It also takes `transcript_view_id`, which pins that view
in the request. Replay uses the
recorded page or window even if the transcript or search index changes.

`resume_chat` and `schedule` refuse existing chats in command-executing
modes. Normal conversations and non-executing Notes remain eligible
subject to the usual checks. Command execution requires a Shell call in
the approved workflow.

`await wf.resume_chat(chat_id, prompt)` admits a turn in an existing
conversation as described in [Resume and steer a chat](#resume-and-steer-a-chat).
`await wf.stop_chat(chat_id, turn_id)` addresses that exact turn, never a replacement.
Omitting `turn_id` captures the current attempt once under the existing chat
control rules. When idle it returns an idle receipt. An uncertain control
is retained for inspection and is not reissued. Workflows cannot
delete chats.

Ticket calls use the Script field names, such as
`await wf.tickets.list(project="Release")` and
`await wf.tickets.create(title="Check the build", project="Release")`. To change a
comment, call `wf.tickets.comment_edit` or `wf.tickets.comment_delete` with the
field names the
[ticket reference](garcon-script-reference.md#tickets) lists for `edit_comment`
and `delete_comment`.
Use `tickets.clear` for supported patch clears. Calls
use the browser principal who approved the run and the ticket store pinned
at Start. Ticket creation needs an explicit `project`. The operation ID
is derived from the workflow attempt; no script-supplied retry key is needed.
Replay uses recorded results and never repeats a mutation.

`await wf.schedule(chat_id, after="4h", busy="skip", body="Check the build")` creates a
prompt schedule for an existing chat. Use `at` instead of `after` for an
absolute time on a minute boundary. The call returns `schedule_id`,
`next_run_at`, and `busy`, not a workflow timer or an agent answer. A saved
prompt is independent of the run; manage it in Schedules. An uncertain
save retains the exact schedule ID without creating another schedule.

`await wf.start_chat(prompt, ...)` charges one launch and returns its receipt
as soon as the exact admission is recorded. The admitted chat continues
independently, also after the workflow ends. Read its answer with
`await wf.get_turn(receipt)`. In simulation, enter a simulated chat and turn
ID when a submission is accepted.

When a simulation pauses on a workspace read, enter a synthetic result for that operation. Search evidence includes the index coverage and page bounds; a chat window includes the transcript view, ordered messages and truncation flag. The fixture form validates the result shape without reading any real chat. Use synthetic content in saved scenarios.

Workspace fixtures can refer to a simulated chat returned earlier by the
workflow. Copy its exact `sim:sim/...` address into the result's `chatId`
field (or the corresponding window or receipt field). For an exact Stop,
use the simulated turn ID returned for that same chat. Simulation rejects
unissued addresses, and these addresses cannot name live chats.

## A walkthrough

This workflow reviews a change with a primary reviewer or a backup, then asks a person to accept the result. The choice of reviewer comes from evidence the run has recorded.

```python
async def run(wf, inputs):
    check = await wf.run_shell_blocking("check-review-quota", project=inputs["project"])
    reviewer = {"primary": inputs["reviewer_1"], "backup": inputs["reviewer_2"]}[check["output"].strip()]
    review = await wf.start_chat_blocking(
        "Review the changes and cite file locations.", model=reviewer, project=inputs["project"],
        data={"task": inputs["task"]},
    )
    answer = await wf.ask(
        "Accept the review?",
        name="verdict",
        choices=[{"id": "accept"}, {"id": "revise", "fields": {"feedback": "text"}}],
    )
    if answer["choice"] == "revise":
        related = await wf.list_chats(limit=10, filter="title:review")
        return {"review": review["text"], "feedback": answer["feedback"], "related": related}
    return {"review": review["text"]}

workflow(
    name="Review changes",
    inputs={
        "task": "text",
        "project": "project",
        "reviewer_1": "model",
        "reviewer_2": "model",
    },
    run=run,
)
```

1. Two `model` inputs name the reviewers, and ordinary Python picks one from the recorded output. Both calls sit in the run function, so the preview lists both and each keeps its own step.
2. The Shell check runs first on the project's executor and its result is recorded in the run journal. `check-review-quota` is an example command that you install on that executor, and Garcon ships no quota command. Have it print `primary` or `backup` and exit successfully for either choice. Python uses the recorded output to select the reviewer. A nonzero exit fails the Shell step before Python can choose a reviewer. A boolean launch input such as `has_quota` can drive the same choice and needs no command. Garcon does not probe quota, and it never switches to the backup after a step has started.
3. `wf.ask` waits for a person's decision. That decision stays separate from provider and Script permissions.
4. The workspace calls use the Script spelling after `await`.

Launch the saved workflow. Pick a project on the executor of the reviewer that the quota command will select, then a model for each reviewer. A saved default prefills a field, so you can change it for one run. The selections are stored with the run and used again when it is replayed.

A retryable failure can be retried on request. Garcon never resends a prompt on its own. An uncertain outcome stays unresolved until it is confirmed or abandoned.

Simulation uses the same pickers. When the executor is offline, or you want a mock, open the collapsible JSON field for a `model` input and enter any agent and model names. They never reach a provider.

## What the graph means

| Term | Definition |
| --- | --- |
| Step | One call in the saved source, with its literal settings and a stable identity for the revision. A `name=` supplies the identity and label. Display names, source line numbers and canvas positions are not identities. |
| Operation | One invocation in one run: a branch path plus its sequence number. The same step may have many operations. A retry is a distinct attempt at the same operation after definite failure, not a new review pass. |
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
| Check | Diagnostics and the steps for this draft revision. No prediction of which path will run. | No |
| Simulate | Inputs plus synthetic responses for one scenario. A graph, chronological list, source locations and result, all marked **Simulation**. Works on unsaved edits. | No |
| Save | Stores the named, validated bundle as a new immutable revision. Disabled for a stale manifest, invalid source or write in progress. A missing name prompts for one. | No |
| Run | Opens the launch preview for the saved revision. With unsaved edits it becomes **Save and run**. | Yes, after **Run** or **Run with bypass** |
| Save and run | Saves a new revision, then opens its launch preview. | Yes, after **Run** or **Run with bypass** |

The interface uses Save and saved revisions. The API keeps the canonical `published` identity and `POST /api/v1/workflows/definitions/publish` route.

To run an older revision, open **History** and select it. The launch is labelled as an earlier save, and preview uses that exact revision even if a newer one exists.

If a start loses its reply, reopen the same saved revision, enter the same inputs and preview again. **Retry start** sends the original request, so a run that already started is returned rather than started again. Check the sidebar before discarding an unknown start. Forgetting the request does not cancel the run. When the browser cannot save a retry record, it does not send a new start. You can still stop an existing run. A new start is not allowed while a prior start remains uncertain.

**From text to simulation.** Start with a preset such as "approve immediately" or "request changes twice." Supply the initial input. The fake writer and fixer return scenario text and synthetic checkpoints. At a missing turn receipt or result, command exit, signal or decision, show the partial trace and request that specific value. Never invent success or ask a real provider. Allow changing a response and rerunning from the pinned draft. Do not splice new answers into a previous trace. Show validation, running, awaiting fixture, complete, budget-limited, error and cancelled states separately. A new edit marks the previous trace stale. A slow response cannot overwrite a newer one or move a user's current selection. Simulation does not require a ready executor once the complete source bundle is available. `model` and `project` inputs use the same pickers as the launch dialog. For a `model` input, a separate collapsible field holds mock JSON for simulation, including when the executor is offline, so mock agent and model names work without a provider.

**Desktop and touch.** The result has Graph and List views with a shared selection and a detail inspector. The inspector shows inputs, decision or signal, result, cause, fork source and source line. Selecting a node can reveal its source, and only an explicit navigation action moves the caret. The graph supports pan, zoom and fit. Connections stay fixed, because editing happens in Python. Use the list for keyboard and screen-reader access and when a large graph exceeds the rendering budget. Distinguish simulation and live status by text and shape as well as color. Opening a live node may open its confirmed chat. A simulated node has no such link and no Stop, Retry or live-decision controls.

When a chat starts a workflow, it receives one notice each time a failed step, unknown outcome or launch limit stops progress and no step is running or waiting to start. A timer or question in another branch does not delay the notice. Finishing another branch does not repeat it. A retry that fails again sends another notice. A question sends none. The starting chat can inspect questions and steps with `get_child_workflow`, answer with `answer_child_workflow` and retry an eligible chat or command step up to twice with `retry_child_workflow`. The first answer wins. The run view shows the answer’s author. A person handles bypass and destinations outside the approved inputs. A chat that loses access sees only the name and status. If a failed workflow still has a running chat, the run view keeps checking until the chat finishes and Archive becomes available.

A workflow that cannot continue, for example after a Python error, ends as **Failed**. Chats it started can finish. Use **Stop** in the run view to interrupt remaining work. The run keeps its failure diagnostic.

**A live run opens in the main pane.** Selecting a run in the sidebar opens its run viewer. The header shows the run name, status, revision, origin and launch usage. It offers **Stop** while work is active, **Extend budget** while a launch limit is set, **Archive** for a settled run and **Run again** for a finished run of a saved workflow. **Run again** opens the launch dialog with the previous inputs filled in, and revalidates them. **Trace** shows the execution graph with Graph and List views. **Pinned source** shows the exact source used by the run, including for an **Unsaved** run. Selecting a step shows its inputs, result, cause, attempts and source, with **Open chat** for its confirmed chat. One blocking call is one step, with its submission and result linked in the detail. **Retry** appears only on the latest attempt of a retryable failed operation while the run is active, and starts a fresh attempt with the original launch settings. An attempt with an unknown outcome never offers **Retry** or a resend, and offers **Abandon run** where recovery allows after you inspect its chat or executor. Selecting a pending question shows its prompt and fields, or its choices for a decision, and submitting records the answer once. When an answer would newly authorize bypass, the question shows the affected settings and destination and offers **Submit with bypass**. When a step waits on a provider permission, the viewer links to that agent's chat. A finished run shows its result. Inspect past passes even while another branch is waiting. Background runs continue when hidden. Moving, hiding or closing the view never stops a real run. Simulation results must never appear in the live sidebar, transcript, run store or action endpoints.

Workflow schema version 7 supports runs with a parent chat and unsaved runs without a `definitionId` in `chats.json`. Builds from #1831 through workflow schema version 6 refuse to load the file if it contains either kind. The v0.5.1 release drops workflow run entries when rewriting the file.

An assistant can start a saved workflow by ID or exact name or submit a complete workflow as a string. See [Child workflows](garcon-script-reference.md#child-workflows). A chat allowed to run children can start any saved workflow and see its result. Keep secrets out of saved workflows. A plan needing approval shows the steps and inputs together. An inline plan also shows its full source.

For chat runs, the driver applies the script permissions and executor scope captured at launch, the current executor rules and any narrower current limits of the starting chat. Deleting the starting chat leaves the stored limits in force. Run-owned chats inherit the script ceiling. Resuming, steering, stopping, taking a checkpoint and reading a turn require a direct child with its original executor, project and agent ownership. A run cannot resume or steer an archived child or one whose permission mode exceeds the starting chat’s authority. An archived starting chat cannot steer. Before evaluation and while waiting for capacity or an executor, the run pauses if its starting chat loses access to scripts or permission to run children. The run view shows **Needs attention**. Garcon keeps the actual outcome of dispatched work and resumes when access returns. Previously recorded results remain part of the program’s history even if a child moves, changes hands or is deleted. A refused turn read never returns the saved answer. Workspace reads respect the executor scope. Ticket changes and scheduling are unavailable. Browser and scheduled runs retain their existing policies.

When a chat’s run completes, fails, stops or is abandoned, Garcon posts one message linked to the run. It joins the current turn or starts a continuation without resetting the script command allowance. Questions, launch limits and unknown outcomes wait in the run view. The message includes a result or error only when the same agent still owns the chat on the original executor and scripts remain enabled. Reports are limited to 4 KiB. Deleted chats receive nothing. Reports wait while the chat is archived, paused, offline, processing a script or busy without steering. Garcon recovers pending reports on restart. In an idle chat the report appears before the continuation starts and stays visible even if that turn fails. In a busy chat a definite steering refusal leaves the report pending for the next opportunity. An uncertain delivery is never repeated. A crash during delivery can lose the message. The outcome remains in the run view.

With nested chats enabled, a run started by a chat appears under that chat. The run’s own chats appear under the run. Stopping the starting chat leaves the run active. Deleting that chat moves the run to the top level and keeps the original chat ID in run details. The run cannot be reassigned. Idle chat filters never hide run rows. A chat owned by a run or currently below an owned chat cannot start another run. Archiving or deleting a run includes its owned chats and leaves the starting chat alone.

**Tab visibility is per pane.** On leaving a simulation or live graph, no nodes, controls, overlays, keyboard handlers or pointer targets may remain on the replacement tab. Another pane actually displaying a graph stays visible. Returning restores the draft or graph selection and camera without a focus jump.

### Watching For Pull Requests

Garcon starts no workflow from a pull request event, and no step, trigger or setting is specific to pull requests. The read-only [pull request view](pull-requests.md) covers browsing. For automation, compose the generic primitives.

- **An agent step can do the watching.** Start an ordinary chat on an executor that is signed in to GitHub, such as one with a shell and `gh`, and prompt it to wait, check again and finish once it finds a new pull request. `await wf.start_chat_blocking(prompt, ...)` returns that agent's final response as the step result.
- **A signal reports finds in one block.** Give the call `signal="pull_request"` and a literal `schema=`, and prompt the agent to put one `emit_signal` call per pull request, at most 64 items, into one block at the end of its response with no tool call after it. `await wf.each_signal(prompt, signal=..., schema=..., callback=...)` starts one callback per reported item once Garcon evaluates that block, after the producing response has ended rather than while the agent continues between tool calls. For incremental results over time, run separate producer steps. A callback can start a review chat, and `wf.ask` with `choices=` can gate what happens next.
- **Python can pace the checks.** `await wf.sleep_until(instant)` suspends the run until a deadline, and the next step runs after it. A Shell call such as `wf.run_shell_blocking("gh pr list", project=project)` is one optional way to check. Each poll is one operation and one timer, so keep the number of polls bounded.

```python
async def review(branch, item):
    return await branch.start_chat_blocking(
        "Review the pull request.", name="review", data=item["data"],
    )

async def run(wf, inputs):
    return await wf.each_signal(
        "Check for new pull requests, then report each find with emit_signal in one block at the end.",
        name="watch",
        signal="pull_request",
        schema={"number": "number", "title": "text"},
        callback=review,
    )

workflow(name="Watch pull requests", run=run)
```

### Saved Workflow Schedules

Timed prompts live in **Scheduled Prompts**. Authoring a schedule for a saved workflow from the Workflows dialog is deferred. A workflow can also create a one-off prompt schedule for an existing chat with `wf.schedule`.

A published workflow schedule stays pinned to the revision it approved. It also pins the supplied launch values and revalidates them before each start. A scheduled run that reaches a question waits for a person, and it never runs in bypass. Workflows lists each saved workflow's schedules, and Scheduled prompts lists them too. A schedule behind the latest save shows **Uses earlier save** with **Review & update**. The review shows source changes, inputs, target and launch limit and requires a fresh preview. The schedule ID, name, enabled state, cadence, end and remaining firings stay fixed. The scheduler claims a slot only in its own UTC minute. Missed slots never launch and do not spend allowance. A claimed slot spends one firing before admission, and the same slot cannot create a second run. Pause, deletion and controller shutdown cancel admission that has not yet committed. For a committed run, use Stop in the run viewer. Such runs carry their schedule origin.

An admission refusal pauses the schedule. Browser Enable rechecks the unchanged grant, and cannot enable an exhausted schedule. On restart the scheduler closes an interrupted admission against the original receipt without replaying it. A committed receipt links the existing run, and a durable refusal pauses the schedule. Check the sidebar before deleting or enrolling a replacement. Only the authenticated browser can preview, enroll, update or re-enable a workflow schedule. CLI create and update cannot write a published workflow target.

Scheduling a chat prompt from inside a workflow spends one launch credit at claim to save one future prompt for an existing chat, for manual and automatic runs alike. It must be a one-off with `busy=skip`. The destination must use a non-bypass permission mode and have Script Off. Conversation and notes models are eligible, and models that execute literal commands are refused at creation and again at dispatch. The scheduler rechecks the original chat view, ownership, executor and permission settings through execution admission, including after a controller restart. It skips a busy destination rather than queueing the prompt. A paused workflow-created prompt cannot be edited or re-enabled. This does not change ordinary prompt schedules or agent self-scheduling.

Executors own provider sessions, files and Shell. Local is a managed worker and both remote dial directions use the [same link](executor/transport.md). A database transaction cannot atomically perform a remote effect. Simulation has no access to that dispatch path.

## Execution contract

**Load, then run.** The load phase may register the workflow, define functions and read bundled helpers. It cannot start work or inspect live resources. During the run, use the workflow methods directly with `await`. Task creation is reserved for the runtime. Inputs, prompts, keyed items, models and projects can vary. Garcon records each call's kind, location and inspectable settings during validation, which requires no prediction of Python control flow or of how often a loop runs. Keep a Shell command, a permission mode, a Script restriction, a decision schema and a signal schema literal at the call, so Garcon can list the possible commands and infer the permissions needed across branches. A helper can accept a prompt, data, model or project and pass those values through. A computed selection must be a value that the run previewed, approved or received in a submitted answer. Pass command inputs with `data=`, never as script interpolation. Python has no ambient filesystem, network, process, dynamic code loading, real clock or randomness. Use ordered iteration and bounded memory, time, results and branch expansion. A tight loop with no host call must still be interruptible outside the controller event loop. Failure, an unknown outcome and Stop cannot be caught in Python and turned into success.

**Freeze the source.** Capture the entry script, explicitly bundled helpers and prompt files of the saved revision into one immutable content-addressed bundle. Pin its digest, versioned Python/host semantics, inputs, resolved steps and launch limit. Edits or deletion of a saved workflow do not alter a run. An unsupported runtime version blocks rather than reinterpreting old code. This freezes neither the checkout, chat history, current grants nor external effects. Never read a remote path on Local, fetch an unapproved dependency at re-evaluation, or expose credentials through the bundle.

**Consent.** Preview shows every step with its resolved executor, folder, agent, model, provider, permission mode and Script restriction, its literal commands and the launch limit. It lists the calls found in the saved source, and the path a run takes may differ. A model or project that the workflow chooses during the run is labelled **Chosen later**. One action starts the run. **Run** covers the plan without provider bypass. **Run with bypass** also covers the displayed bypass steps and their limits. For a manual run, that approval also covers later starts, resumes and steers of the run's own chats within the same scope, with no further prompt. It never grants access to unrelated bypass chats. Garcon verifies the executor, canonical project, agent, provider route and permission ceiling at dispatch. When a later answer would newly authorize bypass, the question shows the affected settings and destination and uses **Submit with bypass** once. If the combination becomes known only at dispatch, Garcon asks for that decision once there and reuses it within its scope for the rest of the run. A scheduled run cannot use bypass. A wider limit or changed privileged settings requires a fresh preview. Revocation is respected at each admission. Private CLI and delegated executor principals cannot act as the human. A provider permission request from a workflow agent is answered in that agent's chat. An `wf.ask` question is answered in the run.

Preview resolves effectful project folders on their selected executors and shows the resolved paths. An unchanged symlink or trailing slash can refer to the same folder; if a symlink later points somewhere else, consent for the original folder does not transfer. A workflow can use up to 64 distinct executor/folder selections. Decision-only workflows need no folder lookup.

Starting a run sends the `previewDigest` from the launch preview. Admission prepares the launch again and compares `manual_preview_digest(source, plan.preview_digest(budget))` with the submitted digest. It also requires the plan to be launchable and the approved controller action set for the current snapshot version to match. Any mismatch returns `409 WORKFLOW_PREVIEW_CHANGED` with `retryable` false before a run ID is reserved. Because that refusal is definite, the browser settles its intent receipt and never enters unknown-start recovery. In the Run dialog the refusal discards the refused preview, fetches one fresh preview and keeps the message visible. **Run** stays disabled until the fresh preview is ready and starts nothing until the person clicks **Run** or **Run with bypass** again. A new preview that newly requires bypass shows **Run with bypass** and its bypass notice.

A started run never reopens launch consent or adopts later settings. Its `RunSnapshot` freezes the source bundle digest, pinned revision source, launch `inputs` and `inputs_digest`, resolved `targets.selections`, launch limit and initial consent `preview_digest`. Editing, restoring or deleting the saved workflow changes no existing run. Dispatch rechecks the frozen snapshot through `recheck_snapshot` and `LaunchBatch` against live executor readiness, canonical paths and rules, and refuses a step whose resolved settings differ from the approved run instead of substituting a new target. Only bounded run-scoped changes are admitted after launch. **Extend budget** requires a fresh `extension_digest` over `launchIdentity`, `runId`, `journal_version` and the raised budget, accepts only an increase, and leaves model, project, provider mode and Script restriction untouched. Later `wf.ask` selections and **Submit with bypass** approvals are recorded once under their question's scope and reused within it. Explicit retries recheck the recorded destination and current rules and never turn a retry into a steer or a wider permission.

**Journaled control flow.** Re-evaluate the pinned program from recorded immutable inputs and accepted results. Return matching recorded values to Python without performing their effects. Suspend where evidence ends. For newly eligible operations, compare-and-commit the triggering evidence, branch identities, input digests and intents before dispatch. A mismatch on a previously recorded operation blocks the run; do not repair history by issuing a different call. Stable keyed branch paths, not sibling completion order, distinguish two parallel calls at the same source line. Persist externally observed order when the order is an input. Re-evaluation reconstructs control flow, not processes, chat turns or the process-local command ledger.

**Fan-out and joins.** Named parallel branches may consume the same input independently. A signal group also needs the signal name and schema from the producer call, one consumer identity per subscription and an explicit close/collect boundary. Example: Research emits F-7 and F-9. Verify and Audit each receive both, giving four child operations. The same key and payload from that producer instance is a duplicate, including across retries; changed content is a conflict. Consumers can start before Research settles. Summary waits for confirmed close and all accepted keys, including queued or human-added keys. Zero items after confirmed close is a valid empty collection. A failed item, missing required text, lost output or unknown producer is not success. Only admitted live assistant envelopes from the exact managed turn or confirmed structured Shell outcomes count; copied history, quoted examples, tool results and late callbacks never emit work.

Subscribe before the producer starts. Each callback uses its own branch. A captured parent or sibling cannot issue calls on its behalf. For independent work use `await wf.parallel({"check": check_branch, "audit": audit_branch})` with one `async def` per member taking a branch argument. The result maps names to results in canonical name order. Each callback receives its own context. It can ask a question, loop, fork from a checkpoint or start another parallel group, and waiting suspends only that branch. Pass named functions. An inline call such as `wf.parallel({"check": check_branch(wf)})` is not supported, because Python would evaluate it with the parent context before the branches exist.

```python
async def consume(branch, item):
    result = await branch.start_chat_blocking("Check the finding.", name="verify", data=item["data"])
    return result["text"]

async def run(wf, inputs):
    return await wf.each(
        "Find issues.", name="research", signal="finding", schema={"text": "text"},
        subscribers={"verify": consume},
    )

workflow(name="Check findings", run=run)
```

The subscribed assistant puts one complete block at the end of its response, on its own lines outside Markdown fences, with no tool call after it. One block holds one `emit_signal` call per item, up to 64 items. Only `emit_signal` is available. There is no ordinary script state or approval path. Some providers condense text written before a tool call, and a block inside that text never reaches Garcon. Losing a signal block this way can leave the workflow waiting. For incremental results over multiple responses, use separate producer steps instead of several blocks in one response. Condensed progress updates never run commands.

```xml
<garcon-script>
emit_signal("finding", "F-7", {"text": "Missing example."})
</garcon-script>
```

Signal names begin with a lowercase ASCII letter and may contain lowercase letters, digits and underscores, up to 64 bytes. An item key has 1 to 256 UTF-8 bytes, without surrounding whitespace or control characters. These rules also apply in simulation. The payload must match the schema. Consumers receive the item key and data. The collection for each consumer is an array of `{key, value}` records. In a simulation, submit a `signal` observation for the producer, not a real chat message. To finish intake, supply its successful final response and then a `close` observation. A temporarily empty list is not a close. A producer with one durably accepted signal cannot be retried, even while a subscriber is still queued. Ordinary Script policy does not gate signals.

### Run and signal limits

| Limit | Value and behavior |
| --- | --- |
| Signals in one reply | One emit-only block holds at most 64 items of at most 16 KiB each, within 256 KiB. A block that breaks any of these limits is rejected as a whole. |
| Signal scripts | Across all replies in one producer turn, Garcon accepts at most 1,024 blocks and 1 MiB of script source. |
| Signal items | A producer accepts at most 1,000 distinct items and a run at most 1,024. One producer turn is limited to 1 MiB of signal data. |
| Recorded data and result | 2 MiB for everything one evaluation records, with a signal counted again for each subscriber that passes it on. The workflow result is limited to 256 KiB. |
| Program operations | A run admits at most 1,000 program operations in total, including those replayed from earlier evaluations. Exceeding this budget blocks further admission. |
| Branches | One evaluation admits at most 1,000 branches, so 999 besides the main one. |
| Signal subscriptions | One evaluation registers at most 1,000. A subscription is registered for each named subscriber, and those recorded by earlier evaluations do not count. In a simulation the count starts again after each answer. |
| Stored run operations | A run journal holds at most 4,096 operations, including operations added through **Add declared action**. |
| Run journal | 16 MiB, checked when new work is added, so a journal can end up slightly larger. |
| Run detail | Trace and pending-decision pages hold at most 100 entries. Follow `nextCursor` for more trace entries. Pending entries also have a 2 MiB presentation budget, with `pendingTruncated` marking an omitted remainder. |
| Sidebar links | A run supplies at most 32 candidate links. The complete sidebar keeps at most 1,024 links within a shared 2 MiB budget, preferring active and recent links. `linksTruncated` marks omissions without affecting execution. |

Exceeding the operation, branch, subscription, signal-item or recorded-data limit stops further work and names that limit in the run diagnostic. A journal refusal uses `WORKFLOW_LIMIT_REACHED` where the route reports it directly, and the run records the refusal with the numeric limit when the driver cannot commit its frontier. A signal limit ends the intake of further signals. The producer's turn continues, and if it would otherwise succeed, it settles with a message that names the limit. Sidebar and page truncation only changes presentation.

**Point forks.** A successful managed agent turn captures a checkpoint with the exact transcript view and inclusive ordinal. A workflow fork uses both fields when creating the child and admitting its first turn. A workflow requires a [native fork](transcript-ledger-v5-design.md#123-fork) at that exact point on the source executor. For Claude, the first prompt starts a new session from the source session ID and the checkpoint’s native message UUID. Claude resolves the source using its active profile. Moving the source chat to a different project folder after preview invalidates the fork and does not authorize a child in the new folder. A stale view, missing source, unsupported mode or unproved checkpoint cannot fall back to the current tip, a sessionless child or a different provider. Source authorization and the child's approved settings both apply. A fork intersects the source's Script restriction with its own, so a forked chat never widens the source. Forked writers sharing a checkout still see each other's file changes.

The [native point-fork suite](../integration-tests/tests/sacs/native-forking.test.ts) checks the actual first model request, not just the copied transcript:

| Provider in the scripted suite | Native point behavior |
| --- | --- |
| Claude and OpenCode on Linux | Verified on Local and both remote dial directions. Forking at a message point seeds the prefix into a new native session and resumes independently, and the forked model request receives the selected source reply and new prompt without a later user turn. |
| Antigravity | Covered when `ANTIGRAVITY_BIN` is set, which includes the Linux CI runs on Local and both remote dial directions with the pinned `agy` CLI and the fake Gemini model. Point forks run through ACP `session/fork` and pass the same checks for a seeded prefix, a new native session ID, independent continuation and a model request that omits later turns. Garcon records fork positions only on a completed turn's final assistant reply because `agy` includes the whole turn, and a point position requires the CLI to advertise fork support and report version 1.5.28 or later. |
| Codex | Whole-session forking does not imply point support. Its native forking facet does not advertise point forks, and it is not a workflow point-fork target in this version. |
| Direct OpenAI Responses, Direct Chat Completions, Direct Anthropic, Pi | They have no native point fork. The suite's separate handoff test confirms their ordinary handoff fork seeds only the selected prefix into a fresh session, and a handoff still cannot substitute for a native point fork. |

For each native point-fork driver above, the suite also checks that an unsettled or unavailable native point is refused with `409 TRANSCRIPT_NOT_YET_PERSISTED` and `retryable` true until the caller passes `allowHandoffFork` consent. That explicit consent belongs to the ordinary chat fork API and produces a sessionless handoff fork with no native session ID. A workflow point fork never falls back to a sessionless handoff child. Live `wf.fork` inside a workflow is exercised end to end for Claude, and OpenCode and Antigravity workflow point forks rely on this provider-level native proof plus preview and admission capability checks. Preview reports native point capability per agent on the selected executor. Simulation uses synthetic checkpoints, so even a completed simulation is not proof of native fork support.

**Operating a run.** Record a user's answer exactly once. Run-only additions, made with **Add declared action**, reference an inspected step, current authority and an explicit causal occurrence. The step needs a fixed target and a literal prompt or Shell command, and a signal producer cannot be added. They cannot change Python, retroactively subscribe to old events or grant new privileges, and a later selection cannot widen the workflow's permissions. Accept new item keys only before intake closes. If one branch needs attention, the other branches already in its group continue through their own questions and later steps, and their parent waits at the join. A run-wide Stop, an invalid replay or an exhausted shared limit still takes precedence. Archive a settled run without deleting its source or evidence. If dispatch may have occurred, retain the identity and show **outcome unknown**: inspect the original executor/chat, do not automatically send another prompt. A reservation is not a confirmed chat link.

Replay never asks an answered question again or repeats a completed operation. It returns the recorded answers, including each snapshot that a read observed. A read of a confirmed failure remains a failure. Recovery depends on what Python and the journal already hold.

**Retry** is offered only from `canRetry` on the latest attempt of a failed operation on an active unarchived run, and the journal enforces the same eligibility on `POST /api/v1/workflows/runs/retry`. A failed attempt is retryable only below the 32-attempt limit on an operation other than a `get_turn` read or a workflow `stop_chat` call, with no claimed attempts in flight and no durably accepted producer signal. An accepted steer is never retryable. An attempt with an accepted turn is retryable only when its recorded turn outcome is `failed` or `interrupted` and Python has not already received that observation.

| What happened | Recovery |
| --- | --- |
| Definite refusal before acceptance | **Retry** submits again after Garcon rechecks the target and rules. |
| Python received a receipt or a result | The observation is fixed. A read of a confirmed failure stays a failure and offers no retry. Plan for it with `check=False` and submit fresh work, or abandon the run to start over. |
| A blocking step failed before Python received a result | **Retry** submits a fresh attempt on that step and keeps the previous attempts visible. Each retry counts against the launch limit when one is set and can repeat external effects an earlier attempt started. Garcon excludes an accepted steer and a producer with one durably accepted signal. A retry whose original submission started a new turn requires an idle target again. |
| Delivery or outcome is unknown | Garcon keeps the evidence and offers reconciliation or **Abandon run**. It never offers a resend while uncertain. |

Retry is explicit, and a lost browser reply is read back under the same operation ID. An explicit retry rechecks its recorded destination and the current rules, and a changed destination requires a new choice.

**Recovery has two exits from unknown.** If the existing execution protocol supplies trusted settlement for the exact reserved turn and checkpoint, record it once. A confirmed success resumes the blocked call; a proved failure follows the normal failure path without returning a Python value. Otherwise an authorized user can abandon the run: preserve the unknown attempt and references, fence future work and terminate orchestration without certifying what happened remotely. A fresh run is a separate launch with a duplicate-effects warning. A human assertion, missing transcript row or matching prose is not proof of non-dispatch and cannot turn unknown into retryable failure.

An executor reconnect and a controller restart are different. While the controller and worker survive, a temporary link loss can still return complete evidence for the original turn. After a controller restart the chat transcript does not prove that exact turn's identity or complete signal intake. An attempt that may already have dispatched stays unknown; inspect it and abandon the run rather than resending it. A durable child chat proves a fork was created, not that its first prompt completed. A pending human decision, on the other hand, survives restart and can still be answered.

Preview reports native point capability per agent. Dispatch checks the exact source, executor, route, point and destination. Changed source bytes or launch settings before start need a fresh preview. Each admitted attempt, including explicit retries, counts against the launch limit when one is set.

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

A step's result and its progress commit together in that run's journal. The sidebar enumerates history from compact rows in `workflows.sqlite` without opening every journal. Creation and deletion recover by ID after an interruption. If the central workflow database cannot open, live routes that need it return `503 WORKFLOW_STORAGE_UNAVAILABLE`.

When Garcon finds an older, nonzero schema version, it checkpoints or rolls back and closes the database, then moves it with its remaining side files and `workflow-runs/` to `workflows-previous/v<version>/`, adding a numeric suffix when that folder is already complete. The database moves last and is never converted or deleted. Garcon then opens an empty database, removes the old run entries from the sidebar and leaves their chats as ordinary chats. Schedules whose saved workflow no longer exists are paused before the scheduler starts.

A newer incompatible store reports `WORKFLOW_SCHEMA_INCOMPATIBLE` and keeps deletion fenced. A file whose schema version cannot be read also stays in place and keeps deletion fenced. A store whose exclusive lock or checkpoint cannot complete moves nothing. Older data pages are not integrity-checked: a readable older version is set aside even when other pages are damaged, and the preserved folder remains available for recovery. Deletion of resources a journal may reference is refused. The chat deletion refusal names the central storage error after a central storage fault, including one that appears while Garcon is running. Ordinary chat and source simulation remain usable. Preserve workflow storage for recovery rather than deleting it to clear an unknown outcome.

Chats and workflow executions share one allocator and the existing 16-digit epoch microsecond format. The allocator starts at the later of the current time and the last allocation plus one. It checks chats and executions, including archived and reserved IDs, adds one microsecond on each collision, and reserves the free ID in the same operation as the check. Each new execution has its own ID and pins its source. Runs of saved workflows also reference the definition and revision. A retried launch returns the original run through a durable receipt, so a lost reply or a controller restart never starts the same work twice.

This layout replaces the former shared execution journal and `run-…` run IDs in one clean cutover. Earlier saved workflows and runs are not migrated. Existing chat IDs and transcript ledgers stay in place. To retire an old development workspace, pause its schedules, settle active work and archive the entire workspace intact. Start the new controller with `GARCON_CONFIG_DIR` pointing to a fresh development directory. Never remove workflow storage from an existing workspace or reset chats, transcripts, tickets or schedules. Recreate drafts in Python, simulate, save new revisions and start new runs.

A workflow timer records its absolute UTC deadline before waiting. It consumes an operation but no launch credit. An overdue timer can settle after a restart; duplicate wakes do not advance the journal. Stop fences pending timers. A workflow timer is part of an existing run, not a scheduled start.

A successful managed chat result records `chat_id` from the confirmed attempt, alongside its exact checkpoint. Each confirmed submission records its receipt, and each logical turn saves one bounded outcome with what every read observed. Later reads reuse that outcome. Workspace calls such as listing chats record their bounded results, not a native turn reservation or a launch charge. A workspace checkpoint capture commits the original chat, view, turn, ordinal, native anchor, and ownership epoch with its result. Replay never resolves a new point from the current chat. While the run is unarchived, its checkpoint protects the captured chat and executor from deletion.

The controller validates an entire producer signal batch against the pinned signal schema and live attempt before exposing it to workflow replay. A repeated key and matching data are a no-op; a conflicting key, invalid payload, or exhausted limit rejects that batch without affecting previously accepted items.

Run reads report how a run started. `GET /api/v1/workflows/runs` accepts `origin=manual`, `origin=schedule` or `origin=chat`. A chat origin records the starting `chatId` permanently. The sidebar supplies `parentChatId` only while the parent exists. The public launch request still requires a saved workflow and cannot set the origin. The filter applies before pagination. A trusted scheduled start identifies a saved revision and UTC slot of a specific schedule. A lost reply to a start can be reconciled with its original receipt. Retrying the receipt does not grant new authority or start another run.

### Stop, Archive And Delete

**Stop** is available only in the main run surface and cancels only the active turns that the run owns, including a resume in an existing chat and a submission whose receipt Python already holds. It fences new work first and then requests cancellation of each captured turn. It targets only that turn and leaves a replacement alone. A steer or a waiting read grants no cancellation rights. Normal completion leaves independent turns running. Creating a turn in someone else's chat never transfers ownership of that chat for archive or deletion. Stop does not prove that remote work has ended.

Ownership is fixed when a chat is created and is separate from its place in the sidebar. A chat created by a run, or by one of the chats the run owns, belongs to that run's owned branch for its whole life, even after it is moved under another chat. Chats the run only contacted are never part of it.

**Archive** hides a settled run together with the chats it owns. Their source, results and history are kept, and archived runs remain searchable. The journal records the branch membership first, and the sidebar order then changes in one batch. Startup finishes only an archive that did not complete, using the recorded membership. Archive becomes available once every attempt is settled.

**Delete** removes the run's registry entry, sidebar references, journal and artifacts and always deletes its entire owned branch with it. Every owned chat is deleted, including descendants that were moved under other chats, together with their own ledgers. There is no keep-children option for run deletion. Chats the run merely contacted, resumed or steered are never part of the owned branch and keep their transcript and their parent. Deleting a run keeps its saved workflow, other runs and the receipts that prevent duplicate launches.

The browser request carries the confirmed owned list in `expectedChildChatIds`, which must equal the complete owned branch when the request arrives. The run is archived first when it is not archived yet. The request is refused when the owned set no longer matches, a claimed attempt is still running, the run is still live or awaiting Stop cancellation, an owned chat is busy, or another unarchived run still references an owned chat. If the deletion stops partway, the run and the remaining captured chats stay archived and nothing else is deleted. The controller never resumes a branch deletion on its own, including after a restart. Confirming the remainder requires a fresh confirmation with a new request ID for the remaining owned set, and server reference guards on chat deletion remain.

A live run cannot be archived or deleted. An abandoned run with unknown attempts can be archived, and its evidence is kept. Unresolved effects still prevent its deletion. While a Stop waits for the terminal evidence of a turn it cancelled, both actions stay blocked.

Deleting a saved workflow keeps its runs.

Archived runs stay until you delete them. Garcon has no automatic cleanup of archived runs, and an archived run is removed only through **Delete**.

## Unified Sidebar

The sidebar loads chats and workflow runs as one list with one loading state. A run uses the same row as a chat, with its name, status, origin and attention indicators. Active statuses (**Running**, **Awaiting decision** and **Needs attention**) use the same right-aligned status area as chats, and approvals on a run row use the same right-aligned icon as a chat waiting for approval. The **Completed** icon (a green circled checkmark) and the **Failed**, **Stopped** and **Abandoned** icons stay after the run name. Its badges count agent chats awaiting approval, steps awaiting a decision, failed steps, unknown outcomes, budget-limited steps and running steps, and its chats add working and unread counts. Recent order follows activity, and the list carries every registered run. Grouping by executor, project, activity or status, pins and archive apply to runs the same way. Manual ordering by drag is available for manual and scheduled runs. A run groups under its primary executor and project.

Chats created by a workflow sit under its run with the delegated indentation, expand and collapse, unread indicators and navigation. They can have delegated children of their own. Expand a run to open the chats shown under it. A delegated descendant that is later moved under another chat is shown there and still belongs to the run's owned branch. A chat that a run only contacted keeps its existing parent and appears once. Such a chat, including one the run resumed or steered, opens from the jump links on the run's row. The row shows up to two inline and groups the rest under **Linked chats**. Each chat keeps its own ID and transcript, and opening it shows the normal chat controls. Grouping alone grants no chat permissions. When delegated chats are nested, direct and deeper workflow children follow the same **Show idle delegated chats** visibility choice as other delegated chats (`idleDelegateVisibility`, default `unread-errors`, label **Unread errors only**). Processing and selected chats pass that filter but remain hidden inside a collapsed run. Search reveals matching chats even in collapsed runs. Flat mode keeps chats in the list. Display filtering never changes `ownedChatIds` or branch deletion membership.

**Rename** on a run follows the chat rename flow and works on active and archived runs, from the row menu or the chat rename shortcut (**Rename selected chat**, `Ctrl+R` by default) when the run is selected. It changes only the run's display name (`name` in its summary and `title` in filter targets). It never reorders `sidebarOrder` and never renames the saved workflow, another run or a chat.

A workspace window holds one shared chat or run view. Sidebar selection of a run or an owned chat reuses the current window and focuses an already-open target even when **Swap already open chats on drag or delegated chat selection** (`swapDraggedOpenChats`) is on. The Workflow tray action on an owned chat follows that delegated-chat setting. On desktop the tray action swaps when the preference is on, and with it off focuses an already-placed run or otherwise replaces the current chat. On mobile the tray action shows the workflow in place of the visible chat and reuses an existing run view, with no swap.

Desktop sidebar drags use the same drop targets for chats and runs. A center drop opens the item in the target window’s conversation slot and keeps its other tabs. An edge drop opens a split when space allows. An item already open in a desktop window gets focus unless the user drops it on another active chat or run with swapping enabled. In that case the two conversations trade windows.

Use the sidebar filter or the search dialog to find runs. `workflow:` matches every run, `workflow:release` matches runs by a display-name fragment or definition ID, and `workflow:"Release notes"` matches the exact display name case-insensitively. `workflow:id:<definitionId>` matches the saved workflow identity across run renames and revisions. Renaming a run changes what name and title searches match, while `workflow:id:` and **View runs** keep matching its saved workflow. Use `parent:<chatId>` to find runs under a chat. Add `is:archived` for archived runs. The search dialog lists matching runs and chats in one results list, and selecting a result opens that run or chat, while transcript hits stay tied to chats. **View runs** in Workflows filters the sidebar by definition identity, and opening a run keeps the filter. Clear the search to restore the combined list.

On desktop, right-clicking a run row on its main button or ellipsis trigger opens one menu at the cursor, and clicking the ellipsis button opens the same menu anchored to the row. Right-clicking inline or overflow jump links keeps the browser context menu, and right-click on mobile is left to the platform. Every item in the run menu has an icon. Alongside delegated-branch expand or collapse and **Move up** or **Move down** where offered, the menu holds **Pin** or **Unpin** on unarchived runs and **Archive** when available, then **Rename** on every run, active or archived, and **Details**, then one red **Delete** with a trash icon for settled runs that have no active status and no unresolved attempts. Run menus never offer **Stop**, **Share** or **Select**. **Stop** is available only in the main run surface header while the run is live, where it opens the **Stop this run?** confirmation. Decisions, retry, launch limit extension and abandon also stay in the run viewer with the existing receipt and refreshed detail checks. Run rows themselves provide navigation and disclosure only.

In the sidebar `runActions` controls **Archive** and **Delete** availability, with **Archive** also accepting an abandoned run with unknown attempts once its running attempts have settled and **Delete** requiring a settled run with no unresolved attempts. The red **Delete** item opens the **Delete run** confirmation with the red **Delete** confirm button and a **Cancel** button. It shows the run name and run ID. When the run owns chats it lists the captured owned chats by name and ID under **Chats to delete (N)**, naming descendants moved under other chats and stating that chats the run only contacted are kept. When the run owns no chats the list and count heading are skipped and the dialog uses `sidebar_run_delete_leaf_description` (`This permanently deletes the run. This cannot be undone.`). If the owned set changes while the dialog is open, the **Delete** button is disabled and `sidebar_run_membership_changed` is shown until you cancel and reopen the action. While workflow runs are unavailable, the **Delete** button stays disabled without that message and is enabled again when the runs return with the same owned chats. A fresh `requestId` is generated each time the dialog opens and stays fixed for that open dialog. If a delete request fails or is refused, the dialog closes and shows an error notification, so reopening starts a new confirmation with a new `requestId` and the current owned list.

The list loads and refreshes through the chat list lifecycle, so chats and runs arrive together and share one loading and error state. Refreshes are coalesced, including workflow changes that arrive during a fetch, and replies for a previous account or controller are ignored. A quiet refresh keeps the last good list visible, and a failed first read raises the chat list error. When Garcon cannot read its central workflow database for the registered runs, the sidebar and the search dialog show a notice that workflow runs are unavailable, including beside an empty list or a filter that matches nothing. Without a registered run the database is not read, so neither shows a notice. Chats stay listed and usable, and an open run tab keeps its unsent decisions until runs are listed again. Committed workflow revisions reach the browser as `workflows-invalidated` events, and each one starts a quiet refresh of the chat list. There is no sidebar polling interval and no run paging. Run actions use fresh detail checks. A confirmed logout or an account or controller change clears the list with the chats.

### Chat List Response

`GET /api/v1/chats` is a browser-only, owner-scoped read that returns chats and runs together. It keeps `sessions`, `total` and `lastSelectedChatId`, where `total` counts `sessions`, and adds three required fields. `workflowRuns` holds one summary per registered run, including archived runs. `sidebarOrder` is the complete mixed list of unique chat and run IDs in authoritative order, covering pinned, unplaced, normal and archived entries. Each ID occurs once, and its chat IDs in sequence equal `sessions`. `workflowRunsAvailable` is `true` whenever the runs were read, including for a workspace with no registered run. It is `false` only in a reply that leaves runs out because the central workflow database could not be read. Such a reply still returns 200 with every chat in its usual order, an empty `workflowRuns` and a `sidebarOrder` that holds only chat IDs. The controller resolves pins, manual ordering, unplaced entries and archived membership from the registry and project settings. The browser keeps local grouping, collapse, sorting and drag feedback, and `ChatSessionsStore` exposes `workflowRuns`, `sidebarOrder` and `workflowRunsAvailable`.

Each run carries `runId`, `name`, `status`, `origin`, optional `definitionId`, `updatedAt`, `journalVersion`, `executorId`, `projectPath`, `isArchived`, `isPinned`, `childChatIds`, `ownedChatIds`, `attention` counts, required boolean `hasUnresolvedAttempts`, `links` and `linksTruncated`. A link covers one chat and carries `operationId`, `attempt`, `chatId` and `attemptCount`. It adds `active: true` while that chat has a claimed attempt or a confirmed turn without a settled outcome, and omits the field while the link is inactive. `childChatIds` lists the chats created directly by the run. `ownedChatIds` lists the complete owned branch, those chats and their owned descendants, and drives the branch actions. `links` come from confirmed starts, Shell commands, forks, resumes and steers, including chats the run only contacted. A chat that the run resumed or steered keeps its own owner and parent and stays out of `childChatIds` and `ownedChatIds`. The response contains no bundle, inputs, journal events, transcripts, approval details or generated chat records. Journal versions and counts are JavaScript-safe nonnegative integers, attempts and attempt counts are positive, timestamps are canonical UTC and chat IDs are validated. The browser client sends no owner or executor override and rejects malformed or duplicate records as errors. It also rejects a reply with an unknown field, a repeated or unknown ID, a changed chat order, or `workflowRunsAvailable: false` together with a listed run. The response carries no revision and pages nothing. The full `GET /api/v1/workflows/runs` endpoint keeps its archive filter, origin selection and older and newer cursors. The route and `workflows-invalidated` browser event are not added to the executor gateway allowlist.

The run summaries are one coherent read of the compact run rows in `workflows.sqlite` on the private SQLite worker under normal admission. Request cancellation is checked before admission, on worker entry and between runs. The read opens no run journal, and a workspace with no registered run skips it. Summaries for runs that left the registry during the read are dropped, and the combined reply is encoded off the controller loop. When the summary read fails with `WORKFLOW_STORAGE_UNAVAILABLE` or `WORKFLOW_SCHEMA_INCOMPATIBLE`, the chat list answers 200 with `workflowRunsAvailable: false` instead, also when storage becomes unavailable during the read's recheck for a newly registered run. Any other failure of the summary read still fails the whole chat list read with its error.

The browser `workflows-invalidated` event carries only `type` and `revision`. It is published on the authenticated workspace chat topic after a committed workflow revision, including confirmation without a reference change, timer, decision, receipt, schedule start, recovery, archive and deletion. Failures, no-ops, rolled-back scheduled starts and reads publish none. The event is sent after the store lock is released and coalesced workspace-wide, and drains on shutdown. It is a refresh hint and carries no run state.

Run lifecycle routes are browser-only. `POST /api/v1/workflows/runs/archive` takes `{requestId, runId}`. `POST /api/v1/workflows/runs/delete` takes `{requestId, runId, expectedChildChatIds}` and has no `deleteChildChats` field. `expectedChildChatIds` is a required array of unique chat IDs that the browser always sends, using `[]` when the run owns no chats, and it must equal the run's complete owned branch when the request arrives. `POST /api/v1/workflows/definitions/delete` takes `{definitionId, expectedHead, requestId}`, refuses a head that no longer matches, and keeps the workflow's runs.

Each route records its result under the request ID and the actor. A repeated archive request returns the recorded run without applying the archive again, so a chat you unarchived later stays unarchived. A completed deletion repeated with the same request ID only detaches the run if it is still registered. A new request for an already deleted run is refused, and a request whose run ID now belongs to a chat is rejected without touching that chat. An interrupted deletion keeps its record and its archived state. Repeating that interrupted deletion with the same request ID is refused with a message to confirm the remaining chats again with a new request ID. A new confirmation uses a new request ID and supersedes the old record once it confirms the remaining owned set. Startup recovery completes only the pending sidebar archive of the captured chats and run, and never deletes chats or detaches the run on its own.

Deleting a saved workflow requires pausing every enabled schedule pinned to any of its revisions. Each schedule keeps its own grant, and a paused grant can remain stored but cannot resume against a deleted workflow. Existing runs keep their original revisions.

## Design evidence

- The [pre-Rust operator guide](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/docs/workflows.md) and [research recipe](https://github.com/cfal/garcon/blob/d01025aa8a65693f69accada93fdc5eda52b9ee7/common/workflow-definition/fixtures/research.workflow.yaml) establish fan-out, evidence, execution certainty and intake closure. Port the behavior, not the YAML or the retired server. The [earlier PR delivery engine](https://github.com/cfal/garcon/pull/984) is not the product being ported.
- [Obelisk](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L65-L97) separates deterministic workflow logic from effectful activities; its [history matcher](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/crates/wasm-workers/src/workflow/event_history.rs#L1475-L1509) refuses a different operation at a recorded position. Borrow that separation, structured child work and the distinction between the dependency graph and an [individual trace](https://github.com/obeli-sk/obelisk/blob/a74189035ed837cc81584d90262010bf66d59549/README.md#L24-L53). Do not copy automatic activity retries: Obelisk requires idempotent activities. Garcon prompts and Shell effects are not generally idempotent.
- [n8n](https://github.com/n8n-io/n8n-docs/blob/1646ebd08ef07df7f85a02635e4bd96b5d0c3c95/docs/build/flow-logic/loop.md#L39-L57) distinguishes conditional back-edges from processing an item list. [ADK](https://google.github.io/adk-docs/agents/workflow-agents/loop-agents/) has an explicit loop body and exit; [Argo](https://argo-workflows.readthedocs.io/en/latest/walk-through/recursion/) can recursively instantiate a template. Python expresses the same unknown depth with ordinary control flow. [Dagster map/collect](https://docs.dagster.io/api/dagster/dynamic) is the better precedent for keyed *width*, not review depth.
- [Graphviz DOT](https://graphviz.org/doc/info/lang.html) supplies useful visual direction, not authority to implicitly create a step. [Claude sessions](https://platform.claude.com/docs/en/agent-sdk/sessions) distinguish fork from resume; [LangGraph checkpoints](https://docs.langchain.com/oss/python/langgraph/use-time-travel) illustrate why replaying a workflow and copying conversation history are different operations.
