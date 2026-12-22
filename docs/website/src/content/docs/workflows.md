---
title: "Workflows"
description: "Author a Python workflow, simulate a scenario, set run defaults and start, inspect and manage real runs."
---

Open **Workflows** from the sidebar's **More actions → Workflows** menu or the mobile navigation bar. To add Workflows to the mobile navigation bar, turn it on under **Settings > Appearance > Mobile navigation bar**. A workflow coordinates chats, Shell commands and human decisions. Edit the Python source to change the steps. Use the graph to inspect a run.

The Workflows dialog can be maximized and lists saved workflows. **New** opens a starter draft in the editor. **Import** saves a copy of a workflow file in Workflows, and the original file stays unchanged. A workflow runs from its saved copy.

A **Drafts** section lists the drafts kept in this browser. Open one to continue editing, or duplicate or delete it.

Each saved workflow shows its name, a **History** link, **View runs**, and **Edit** and **Run** buttons. Its menu holds **Duplicate**, **Run defaults** and **Delete workflow**. **Duplicate** copies the source and run defaults, while schedules and run history stay with the original. **Delete workflow** removes the saved workflow and keeps existing runs.

Before deleting a workflow, pause its schedules in **Scheduled Prompts**, including those using older revisions. Paused schedules cannot resume after deletion.

## Try a simulation

Use [Garcon Script](/garcon-script/) to coordinate work during a conversation. Use a workflow to repeat the same steps and try different decisions before starting a live run.

Choose **New**. The editor opens a Python starter with this program.

```python
async def run(wf, inputs):
    draft = await wf.start_chat_blocking(
        "Draft a release note.", name="write", data={"topic": inputs["topic"]},
    )
    while True:
        verdict = await wf.ask(
            "Approve the note or request edits.\n" + draft["text"],
            name="review",
            choices=[{"id": "approved"}, {"id": "changes_requested", "fields": {"feedback": "text"}}],
        )
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(
            draft["checkpoint"], "Revise the draft.", name="fix", data={"feedback": verdict["feedback"]},
        )

workflow(name="Review a release note", inputs={"topic": "text"}, run=run)
```

Each awaited call is one step. `wf.ask` waits for a person, and `wf.fork` starts a new chat from the checkpoint of an earlier answer.

1. Open the **Simulate** tab. Under **Response**, choose **Approve immediately** and select **Simulate**. The writer produces draft A. The review approves it and the workflow returns A.
2. In the same draft, choose **Request changes twice** and simulate again. The first request forks draft A's checkpoint with feedback to produce B. The second forks B's checkpoint to produce C. The third review approves C.
3. Choose **Inspect first change** and expand **Compare inputs and result**. Look for the first review where the decision changed. In a live run a person supplies that decision and any requested feedback.

The **Simulate** tab shows the graph beside the scenario controls. Drag the divider or use the arrow keys to resize them. On a phone the graph and controls stack. Simulation uses synthetic responses and needs no agent or live execution. It works on unsaved edits. A `model` or `project` input uses the same picker as the Run dialog. For a `model` input, a separate collapsible field holds mock JSON for simulation, including when you are offline.

## Save revisions

**Save** stores an immutable revision in the workspace on the controller. With unsaved edits, **Run** becomes **Save and run**, which stores a new revision first. The run then names the revision it uses. **History** lists earlier revisions. Select one to compare sources with **Compare saves**, run that revision, or restore its source into a draft.

Drafts and scenarios stay in this browser and are cleared on logout or a confirmed account change. Saved revisions and runs remain on the controller.

## Run defaults

**Run defaults** are saved with the workflow and apply to every step that leaves a choice open. Open them from the editor toolbar or from a saved workflow's menu. Changing the defaults of a saved workflow stores a new revision, because they are part of the saved source.

| Setting | Effect |
| --- | --- |
| Agent and model | The default agent, provider, endpoint, model and thinking mode for conversational steps without their own model |
| Project Path | The default executor and folder for steps without their own project |
| Inputs | Saved values that prefill each input when you start a run |
| Provider permissions | The provider permission mode for steps without their own mode |
| Garcon Script restriction | **Use executor rules**, **Read-only** or **Off** for the agents the workflow starts |
| Reset defaults | Clears every default |

A step uses its own argument first, then a choice you make under **Run defaults** in the Run dialog, then the saved run default. A step with none of these uses the executor and agent defaults. A Shell step ignores the model defaults. A selection you make in the Run dialog is stored with the run and reused in replay and schedules. Starting a run never changes the saved workflow or its permissions. A Script restriction can only narrow the [executor rules](/permissions/#script-rules), which stay the ceiling.

## Choose models and projects

Declare a `model` input to let a person pick the agent and model for a kind of step, and a `project` input to pick where a step runs. Pass both to each step. Several steps can share one input.

```python
async def run(wf, inputs):
    result = await wf.start_chat_blocking(
        "Review the changes.", name="review", model=inputs["reviewer"], project=inputs["project"],
        data={"task": inputs["task"]},
    )
    return await wf.start_chat_blocking(
        "Apply the review.", name="write", model=inputs["reviewer"], project=inputs["project"],
        data={"review": result["text"]},
    )

workflow(
    name="Revise",
    inputs={"task": "text", "project": "project", "reviewer": "model"},
    run=run,
)
```

Each `model` picker uses the catalog of the executor you choose for it. Each `project` picker has an executor and a path, with the same pins and folder browser as New Chat. A model and a project must be on the same executor, and Garcon refuses a step that mixes two. Use `{"type": "project", "allow_new": True}` for a destination folder that does not exist yet. Garcon never swaps in another model. A missing selection, or one that is unavailable on its executor, blocks the start and names the problem.

Use launch inputs for values you know before the run, such as the task text and a model. Use `wf.ask` for values you learn during the run. A question can ask for a model or a project as well as text. A workflow can declare no inputs at all and ask its first question with `wf.ask`.

Quota and fallbacks belong in the workflow. A recorded step result or a launch input can tell the Python which model to use. Garcon does not check quota and does not retry a failed or uncertain step on its own. The [workflow engine guide](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) has a complete walkthrough.

## Steps, receipts and results

A step is one awaited call. `wf.start_chat_blocking` starts a chat and returns its answer, with `text` and a `checkpoint` you can pass to `wf.fork`. `wf.run_shell_blocking` runs a literal command on the project's executor and returns its `exit_code` and `output`. Both accept `data=` for the input to the prompt or command.

`wf.start_chat` and `wf.run_shell` return a receipt as soon as the turn is accepted, so you can start several and collect the replies in order with `wf.get_turn(receipt)`. `wf.resume_chat` adds a turn to an existing chat. With `allow_steer=True` it can guide a turn that is already running.

A failed or interrupted turn pauses the run in **Needs attention**. Pass `check=False` to handle the outcome in Python. A retry starts a fresh attempt, and Garcon never resends a prompt on its own.

## Start real work

Choose **Run** on a saved workflow to review its inputs and start it immediately. A schedule is optional.

1. The Run dialog shows the revision and one control for each input. Text inputs take several lines. A `model` input uses the model selector from Settings. A `project` input uses the executor and **Project Path** picker from New Chat, with that executor's pinned paths underneath and actions to browse or pin.
2. If some steps inherit their model, open **Run defaults** for **Default model for this run**. It is the same model selector as in Settings. It starts on your saved run defaults and applies to conversational steps without a model of their own. Picking another agent or model there overrides the defaults for this run only, and **Use defaults** returns to them. Your saved workflow stays unchanged, and so do its permissions.
3. Fill in the inputs. A note explains that later steps can reuse these selections in this run. Then review **Steps**. It lists every call in the source, including a call that this run may skip. Each step shows its prompt or command, agent and permission mode. Open a step for its resolved executor, folder, model, provider and Script restriction. A model or project that the workflow picks later is shown as **Chosen later**.
4. When several executors are configured, choose one for a project field to see that executor's pinned paths. Open **Advanced options** for an optional launch limit. An empty limit means no limit.
5. Choose **Run**. When a step uses bypass, the button reads **Run with bypass** and a notice explains that those agents can use provider tools without asking. Script rules still apply.

A manual workflow agent may pause on an Ask rule. Answer it in that agent's chat. Workflow questions appear in the run. A scheduled run never runs in bypass and never approves Ask on its own.

**Run with bypass** covers the work in the preview for this run. Later steps that start, resume or steer the run's own chats within that scope need no further prompt. When an answer to a later question would add bypass, the question shows the affected settings and destination and offers **Submit with bypass**.

If a launch reply is lost, check the sidebar before starting another. Reopen the same revision with the same inputs and choose **Retry start** to get back the run that already started. See the [workflow engine guide](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) for authoring and recovery.

## Watching for pull requests

Garcon starts no workflow from a pull request event. The [pull request view](/pull-requests/) covers browsing. To review each new pull request, compose ordinary workflow steps.

- Start a chat on an executor that is signed in to GitHub, such as one with a shell and `gh`. Prompt it to wait, check again and finish when it finds a new pull request.
- To report several finds, give that step a signal with `signal=` and `schema=`, and prompt the agent to emit one block per pull request. `wf.each_signal` starts a callback for each, such as a review step. A question with `choices=` can gate what happens next.
- `wf.sleep_until` pauses the run until a deadline. A Shell step such as `wf.run_shell_blocking("gh pr list", project=project)` is one optional way to run a check, and each poll is one step and one timer.

## Runs in the sidebar

Runs appear in the same sidebar list as chats, with their status and origin. The sidebar loads chats and runs together and shows one loading state. A run groups under its primary executor and project, and the chats it created sit under it with the usual indentation. Expand a run to open its chats. A chat that a run only resumed or steered keeps its own parent. Each chat appears once, and grouping grants no extra chat permissions.

Open a run from [search](/search/#open-a-chat-or-run-from-search), or narrow the list with `workflow:` for all runs, `workflow:release` for runs whose name contains that text, `workflow:"Release notes"` for one saved workflow, or `workflow:id:<id>` for its stable identity across renames. Add `is:archived` to include archived runs. **View runs** applies the identity filter, and opening a run keeps it. Clear the search to restore the combined list.

Select a run to open it in the main pane. The header shows its status, revision and origin. **Stop** cancels the turns the run owns. **Trace** shows the graph and **Pinned source** shows the exact revision. Select a step to see its inputs, result and source, then open its chat. A failed or unknown attempt offers **Retry** or **Abandon run**. A pending question shows its fields, or its choices for a decision. A finished run shows its result and offers **Run again**.

**Details** in a run's row menu shows its status and origin, its executor and project, and copy buttons for the run ID and for the ID of its saved workflow when it has one.

A settled run can be archived with the chats it owns, and archived runs stay searchable. The run menu offers **Delete run**, which keeps its chats as independent chats, and **Delete run and child chats**. That choice opens a confirmation listing every chat the run owns by name and ID, including delegated chats that were later moved under other chats. If that list changes while the dialog is open, confirm is disabled until you cancel and reopen the action. If the deletion stops partway, the run and the remaining chats are archived, and nothing else is deleted until you confirm the remaining list again. Garcon never finishes it on its own, even after a restart. Chats the run only contacted are always kept. A live run or a run with unknown outcomes cannot be archived or deleted.

Archived runs stay until you delete them. Garcon never removes a run on its own.
