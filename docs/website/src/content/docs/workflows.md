---
title: "Workflows"
description: "Simulate a Python workflow, compare outcomes and approve a live or scheduled run."
---

Open **Workflows** from **More actions → Workflows**, a window's add menu or the mobile navigation bar. To add Workflows to the mobile navigation bar, turn it on under **Settings > Appearance > Mobile navigation bar**. A workflow coordinates chats, Shell commands and human decisions. Edit the Python source to change the steps. Use the graph to inspect a run.

## Try a simulation

Use [Garcon Script](/garcon-script/) to coordinate work during a conversation. Use a workflow to repeat the same steps and try different decisions before authorizing a live run.

In **Workflows**, find **Release note review** under **Templates** and choose **Use template**. The draft includes this Python program and sample responses. You can simulate it without an agent or live execution.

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

1. Under **Scenario > Preset**, choose **Approve immediately** and select **Simulate**. The writer produces draft A. The first review approves it and the workflow returns A.
2. In the same draft, choose **Request changes twice** and simulate again. The first request forks draft A's checkpoint with feedback to produce B. The second forks B's checkpoint to produce C. The third review approves C.
3. Choose **Inspect first change** and expand **Compare inputs and result**. Look for the first review where the decision changed. In a live run a person supplies that decision and any requested feedback.

Drafts and scenarios stay in this browser and are cleared on logout or a confirmed account change. **Save** stores an immutable version in the workspace on the controller. Saving a correction leaves existing runs and automation on their saved version. **Save as copy** creates a separate workflow and leaves the original and its automation unchanged. Open a saved workflow to review **History**, run or edit an earlier save, or restore earlier source into a new draft.

## Start real work

Both controller switches default to off. The controller includes the Python evaluator.

- For manual starts, set `GARCON_WORKFLOW_LIVE=1`. Select a saved version, review the launch preview including destinations and budget, then confirm in the browser. Running a draft with unsaved changes offers **Save and run** or **Test draft**.
- For [schedules](/schedules/) or pull request triggers, also set `GARCON_WORKFLOW_AUTOMATIC=1`. Pin a saved version and confirm enrollment in the browser. A newer save shows **Uses earlier save** with **Review & update** in schedule links and the pull request trigger dialog. Review requires a fresh preview and approval before automation moves to that save. Use the same non-bypass agent permission mode across destinations and set ordinary scripts to **Off**.
- If the workflow declares signals, enable workspace agent commands and scripts as well. This lets managed chats emit signals. The workflow still requires its own approval.

Open the run in **Workflows** to inspect actual steps and decisions. If a launch reply is lost, check existing runs before starting another. See the [workflow engine guide](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) for authoring and recovery.

## Runs in the sidebar

The sidebar can show workflow runs beside chats. Use the **All | Chats | Workflows** control next to the list controls. **All** shows chats and runs. **Chats** shows only chats in their usual order. **Workflows** shows runs with their linked chats. The control works independently of text search, and transcript search and chat filters stay chat-only.

In the default recent view, runs appear among chat branches by latest activity. With manual sort or grouping by executor, project, activity or status, runs appear in a collapsible **Runs** band above the normal rows. A run row shows its name, status and origin, with badges for running work, awaiting decisions, failures, unknown outcomes and budget limits. A pending decision stays visible while other steps run. Expand a run to see its linked chats. A step link shows the newest confirmed attempt for that chat and how many confirmed attempts the run made for it. Each chat appears under one run at a time. A chat that belongs elsewhere stays in its usual place and the run offers a jump link where available. Expanding a run changes only the view. Linked chats keep their unread and working indicators, which also appear on a collapsed run.

Two or more completed schedule or pull request runs group together when they share a saved workflow and the same schedule or trigger and have no outstanding attention, unresolved attempts, truncated links or child attention. Select a group to see its runs. Manual, draft, active, failed, stopped, abandoned and attention-needing runs stay separate.

The sidebar shows all live runs and the latest 50 unarchived finished runs. When more finished runs exist, use **View all in Library**. A run shows up to 32 linked chats, and a run with more shows **More steps in run**. The [Workflows Library](/workflows/) keeps the complete run list, origin and archive filters, older and newer pages and archived runs.

Selecting a run opens its run viewer. Stop, decisions, retry, budget extension, abandon and archive stay in the run viewer. Archiving a settled run removes it from the sidebar and leaves linked chats in their usual positions. Chat menus, pinning, renaming, dragging and bulk selection apply only to chat rows.

The sidebar updates when run changes commit, when the connection returns and when the window comes back to the foreground. After a temporary connection loss the last run list stays visible marked **Outdated** with **Retry**. A hidden sidebar catches up when shown. Signing out clears run rows immediately, and changing account or controller clears the sidebar run state. The Workflows Library remains available for the full run history when the sidebar is unavailable.
