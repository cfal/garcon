---
title: "Workflows"
description: "Author a Python workflow, simulate a scenario, set run defaults and start, inspect and manage real runs."
---

Open **Workflows** from **More actions → Workflows**, a window's add menu or the mobile navigation bar. To add Workflows to the mobile navigation bar, turn it on under **Settings > Appearance > Mobile navigation bar**. A workflow coordinates chats, Shell commands and human decisions. Edit the Python source to change the steps. Use the graph to inspect a run.

The Workflows dialog can be maximized and lists saved workflows. **New** opens a starter draft in the editor. **Import** saves a copy of a workflow file in Workflows, and the original file stays unchanged. A workflow runs from its saved copy.

A **Drafts** section lists the drafts kept in this browser. Open one to continue editing, or duplicate or delete it.

Each saved workflow shows its name, a **History** link, **View runs**, and **Edit** and **Run** buttons. Its menu holds **Duplicate**, **Run defaults** and **Delete workflow**. **Duplicate** copies the source and run defaults, while schedules and run history stay with the original. **Delete workflow** removes the saved workflow and keeps existing runs.

Before deleting a workflow, pause its schedules in **Scheduled Prompts**, including those using older revisions. Paused schedules cannot resume after deletion.

## Try a simulation

Use [Garcon Script](/garcon-script/) to coordinate work during a conversation. Use a workflow to repeat the same steps and try different decisions before starting a live run.

Choose **New**. The editor opens a Python starter with this program.

```python
writer = agent(name="write", prompt="Draft a release note about the supplied topic.")
fixer = agent(name="fix", prompt="Revise the draft using the supplied feedback.")
review = user_decision(
    name="review",
    prompt="Approve the note or request edits.",
    choices=[{"id": "approved"}, {"id": "changes_requested", "fields": {"feedback": "text"}}],
)

async def run(wf, inputs):
    draft = await wf.run(writer, {"topic": inputs["topic"]})
    while True:
        verdict = await wf.ask(review, {"text": draft["text"]})
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(fixer, draft["checkpoint"], {"feedback": verdict["feedback"]})

workflow(name="Review a release note", inputs={"topic": "text"}, run=run)
```

1. Open the **Simulate** tab. Under **Response**, choose **Approve immediately** and select **Simulate**. The writer produces draft A. The review approves it and the workflow returns A.
2. In the same draft, choose **Request changes twice** and simulate again. The first request forks draft A's checkpoint with feedback to produce B. The second forks B's checkpoint to produce C. The third review approves C.
3. Choose **Inspect first change** and expand **Compare inputs and result**. Look for the first review where the decision changed. In a live run a person supplies that decision and any requested feedback.

The **Simulate** tab shows the graph beside the scenario controls. Drag the divider or use the arrow keys to resize them. On a phone the graph and controls stack. Simulation uses synthetic responses and needs no agent or live execution. It works on unsaved edits.

## Save revisions

**Save** stores an immutable revision in the workspace on the controller. With unsaved edits, **Run** becomes **Save and run**, which stores a new revision first. The run then names the revision it uses. **History** lists earlier revisions. Select one to compare sources with **Compare saves**, run that revision, or restore its source into a draft.

Drafts and scenarios stay in this browser and are cleared on logout or a confirmed account change. Saved revisions and runs remain on the controller.

## Run defaults

**Run defaults** are saved with the workflow and apply to every step that leaves a choice open. Open them from the editor toolbar or from a saved workflow's menu. Changing the defaults of a saved workflow stores a new revision, because they are part of the saved source.

| Setting | Effect |
| --- | --- |
| Agent and model | Provider, endpoint, model and thinking mode for steps without their own selection |
| Permission mode | The provider permission mode for steps without their own mode |
| Garcon Script restriction | **Use executor rules**, **Read-only** or **Off** for the agents the workflow starts |
| Reset defaults | Clears every default |

A step's own setting takes precedence over the run default, and a step with neither uses the executor and agent defaults. A Script restriction can only narrow the [executor rules](/permissions/#script-rules), which stay the ceiling.

## Start real work

Choose **Run** on a saved workflow to review its inputs and start it immediately. A schedule is optional.

1. A preview opens with the revision and executor. A **Folder** field sits at the top until you set a project folder.
2. Fill in the inputs. A line above **Steps** summarizes the workspace operations the run can use, such as reading, messaging and stopping chats. Open it for the list. Then review **Steps**. Each step shows its agent and permission mode. Open a step for its resolved model, provider and Script restriction.
3. Open **Advanced options** to change the executor or agent, or to set an optional launch limit. An empty limit means no limit. Once a folder is set, its path shows in the header and the **Folder** field moves here.
4. Choose **Run**. When a step uses bypass, the button reads **Run with bypass** and a notice explains that those agents can use provider tools without asking.

A manual workflow agent may pause on an Ask rule. Answer it in that agent's chat. Workflow decisions appear in the run. A scheduled run never runs in bypass and never approves Ask on its own.

If a launch reply is lost, check the sidebar before starting another. Reopen the same revision with the same inputs and choose **Retry start** to get back the run that already started. See the [workflow engine guide](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) for authoring and recovery.

## Watching for pull requests

Garcon starts no workflow from a pull request event. The [pull request view](/pull-requests/) covers browsing. To review each new pull request, compose ordinary workflow steps.

- Give an agent tools that reach GitHub, such as a shell with `gh` on an executor that is signed in. Prompt it to wait, check again and finish when it finds a new pull request.
- To report several finds, declare a signal on that agent and prompt it to emit one block per pull request. `wf.each_signal` starts a callback for each, such as a review agent. A decision step can gate what happens next.
- `wf.sleep_until` pauses the run until a deadline. A Shell step is one optional way to run a check, and each poll is one step and one timer.

## Runs in the sidebar

Runs appear in the same sidebar list as chats, with their status and origin. A run groups under its primary executor and project, and the chats it created sit under it with the usual indentation. Expand a run to open its chats. A chat that a run only messaged or resumed keeps its own parent. Each chat appears once, and grouping grants no extra chat permissions.

Search with `workflow:` for all runs, `workflow:"Release notes"` for one saved workflow, or `workflow:id:<id>` for its stable identity across renames. Add `is:archived` to include archived runs. **View runs** applies this filter, and opening a run keeps it. Clear the search to restore the combined list. Older history loads as you scroll.

Select a run to open it in the main pane. The header shows its status, revision and origin. **Stop** cancels the turns the run owns. **Trace** shows the graph and **Pinned source** shows the exact revision. Select a step to see its inputs, result and source, then open its chat. A failed or unknown attempt offers **Retry** or **Abandon run**. A pending decision shows its prompt and choices. A finished run shows its result and offers **Run again**.

A settled run can be archived with the chats it owns, and archived runs stay searchable. The run menu offers **Delete run**, which keeps its chats as independent chats, and **Delete run and child chats**. That choice opens a confirmation listing every chat the run owns by name and ID, including delegated chats that were later moved under other chats. If that list changes while the dialog is open, confirm is disabled until you cancel and reopen the action. If the deletion stops partway, the run and the remaining chats are archived, and nothing else is deleted until you confirm the remaining list again. Garcon never finishes it on its own, even after a restart. Chats the run only contacted are always kept. A live run or a run with unknown outcomes cannot be archived or deleted.

Archived runs stay until you delete them. Garcon never removes a run on its own.
