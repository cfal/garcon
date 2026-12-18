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
