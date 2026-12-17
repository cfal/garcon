---
title: "Workflows"
description: "Simulate a Python workflow, compare outcomes and approve a live or scheduled run."
---

Open **Workflows** from a window's add menu or the mobile chat drawer. A workflow coordinates chats, Shell commands and human decisions. Edit the Python source to change the steps. Use the graph to inspect a run.

## Try a simulation

1. Find **Auto-review** under **Templates** and choose **Use template**. This makes a local draft with a sample scenario.
2. Choose **Simulate**. The scenario supplies the outcomes, so you can explore the review without GitHub access, an agent or live execution.
3. Change the scenario to request changes and simulate again. Choose **Inspect first change** and expand **Compare inputs and result** to see where the paths diverge. After editing source or inputs, simulate again before acting on an earlier result.

Drafts and scenarios stay in this browser and are cleared on logout. **Publish** saves an immutable revision on the controller. Publishing a correction leaves existing runs unchanged.

## Start real work

Both controller switches default to off. The controller includes the Python evaluator.

- For manual starts, set `GARCON_WORKFLOW_LIVE=1`. Select a published revision, review the launch preview including destinations and budget, then confirm in the browser.
- For [schedules](/schedules/) or pull request triggers, also set `GARCON_WORKFLOW_AUTOMATIC=1`. Pin a revision and confirm enrollment in the browser. Use the same non-bypass agent permission mode across destinations and set ordinary scripts to **Off**.
- If the workflow declares signals, enable workspace agent commands and scripts as well. This lets managed chats emit signals. The workflow still requires its own approval.

Open the run in **Workflows** to inspect actual steps and decisions. If a launch reply is lost, check existing runs before starting another. See the [workflow engine guide](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) for authoring and recovery.
