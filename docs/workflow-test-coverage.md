# Workflow Test Coverage

This document shows which tests protect each [workflow](workflow-engine.md) scenario and where that coverage stops. Multi-step workflows run end to end on the server and in the browser, including typed feedback, native forks and approval.

## Where Tests Live

| Tier | Location | What it exercises |
| --- | --- | --- |
| Interpreter and simulation | `crates/garcon-workflows/tests/workflows/` | Branching, joins, fan-out, forks and replay without a server |
| Run store | `crates/garcon-stores/tests/integration/workflow_journal/` | Saved runs, turns and names across a reopened database |
| Driver and run service | `driver/tests/` and `runs/tests.rs` in `crates/garcon-controller/src/workflows/` | Claims, budgets, timers, signals, retries and crash recovery with a fake runtime |
| Web unit and component | `__tests__/` under `workflows` and `workspace` in `web/src/lib/`, and beside the owning component in `web/src/lib/components/` | Launch, receipts, decisions, run surfaces, sidebar rows, window placement and routes with a mocked API |
| Server integration | `integration-tests/tests/server/workflow-*.test.ts` | Real controller and worker, with the real Claude CLI and a scripted model where agents run |
| Browser | `integration-tests/tests/chromium/workflow-*.test.ts` | Real server and Chromium. One WebKit file covers tab visibility. |

## Scenarios

### Launch and Consent

| Scenario | Main tests |
| --- | --- |
| A changed preview is refused, refreshed once and started only by a new click | `workflow-launch.logic.test.ts`, `WorkflowSavedLaunch.test.ts`, Chromium `workflow-start-retry.test.ts` |
| A replacement preview that fails opens **Run defaults** so the person can preview again | `WorkflowSavedLaunch.test.ts` |
| A lost Start reply never creates a second run | Server `workflow-start-receipts.test.ts`, Chromium `workflow-start-retry.test.ts` |
| Bypass needs explicit approval | Server `workflow-runs.test.ts` and `workflow-turn-policy.test.ts`, Chromium `workflow-editor-live-gate.test.ts` |
| Model and project inputs stay bound to the approved choice | Server `workflow-model-inputs.test.ts` and `workflow-project-inputs.test.ts` |

### Multi-Step Runs

| Scenario | Main tests |
| --- | --- |
| The shipped starter drafts, takes two change requests through native forks and is approved | Server `workflow-point-fork.test.ts`, "each review forks the chosen completion" |
| The starter takes typed feedback and approval in the browser | Chromium `workflow-editor-live-gate.test.ts`, "the starter takes typed feedback through a native fork" |
| Both starter presets simulate to completion | Server `workflow-runs.test.ts`, Chromium `workflow-tab-visibility.test.ts` |
| Parallel branches and later questions | Server `workflow-model-inputs.test.ts` and `workflow-recovery.test.ts`, Chromium `workflow-later-questions.test.ts` |
| Signals start one isolated agent per item and join results by key | Server `workflow-live-signals.test.ts`, "a final emit-only block" |
| Local and remote steps share one run | Server `workflow-model-inputs.test.ts`, driver `mixed_executors.rs` |

### Failure and Recovery

| Scenario | Main tests |
| --- | --- |
| A fork whose CLI fails to start reports a confirmed failure and can be retried from the original checkpoint | Server `workflow-point-fork.test.ts`, "an explicit retry after a failed fork CLI launch" |
| A changed or unsuitable source refuses the fork without a fallback | Server `workflow-point-fork.test.ts`, "source refuses the point fork" |
| A failed Shell command runs again only on request | Server `workflow-run-actions.test.ts` |
| A controller crash leaves an unknown attempt without a second launch | Server `workflow-recovery.test.ts`, driver `recovery.rs` |
| Stop fences later work | Server `workflow-turn-policy.test.ts`, Chromium `workflow-older-run-stop.test.ts` |
| Timers survive restart and respect Stop | Server `workflow-recovery.test.ts`, driver `timers.rs` |

### Schedules, Sidebar and Windows

| Scenario | Main tests |
| --- | --- |
| A scheduled run waits for a signed-in answer and then completes | Server `workflow-schedules.test.ts` |
| A schedule update needs fresh consent | Server `workflow-schedule-updates.test.ts`, Chromium `workflow-schedule-review.test.ts` |
| Delete removes exactly the confirmed owned chats, even while the run and chat are open | Server and Chromium `workflow-sidebar.test.ts` |
| Deleting the only open run leaves an empty chat view in its place | `workspace-coordinator.test.ts`, Chromium `workflow-sidebar.test.ts` |
| An interrupted deletion needs a new confirmation after restart | `workflow_routes.rs` in `crates/garcon-controller/src/server/tests/` |
| Idle child chats follow the shared visibility setting | `sidebar-workflow-rows.logic.test.ts`, Chromium `workflow-sidebar.test.ts` |
| Rename changes only the run's display name, survives restart and never overwrites a newer name | Store `run_rename.rs`, server and Chromium `workflow-sidebar.test.ts` |
| The rename dialog keeps the typed name after a lost reply and retries with the same request ID | `sidebar-run-details.test.ts` |
| With a run open, the rename shortcut renames it and the delete shortcut does nothing, with focus in the run or the sidebar | `keyboard-shortcuts.test.ts`, Chromium `workflow-sidebar.test.ts` |
| The Workflow tray appears only on chats a run owns | `owning-workflow-run.logic.test.ts`, `ConversationPanel.test.ts` |
| The tray follows the swap setting on desktop and replaces the visible chat on mobile | `workspace-run-placement.logic.test.ts`, Chromium `workflow-window-placement.test.ts` |
| An ordinary sidebar selection focuses an open run or owned chat without swapping | Chromium `workflow-window-placement.test.ts` |
| Desktop sidebar drags place runs in windows and respect the swap preference | Chromium `workflow-window-placement.test.ts` |
| Each window keeps one chat or run through restore, merges and tab moves | `layout-schema.test.ts`, `workspace-layout.test.ts` |
| Reload, browser Back and quick switches on desktop settle on the last selected run or chat | `app-shell-chat-navigation-controller.test.ts`, Chromium `workflow-window-placement.test.ts` |
| On mobile, in-app Back and browser Back and Forward keep the address and visible chat or run in sync without moving desktop tabs | `mobile-run-back.test.ts`, Chromium `workflow-window-placement.test.ts` |
| Going back and immediately reopening a run on mobile keeps an unsent answer attached to the same pending decision | `mobile-run-cleanup.test.ts`, Chromium `workflow-window-placement.test.ts` |
| A chat replaced by a run returns with its unsent text | Chromium `workflow-window-placement.test.ts` |
| Returning to a chat through the sidebar or browser Back restores the visible message, its pixel offset and composer focus on desktop | `WorkspaceRootRunReplacement.test.ts`, Chromium `workflow-window-placement.test.ts` |
| A replaced run keeps its pane and unsent decision | `workflow-run-displacement.logic.test.ts` |

## Providers and CI

`[WF-POINT-01]` in `integration-tests/tests/sacs/native-forking.test.ts` covers native point forks for Claude, OpenCode on Linux and Antigravity. Only Claude also forks inside a workflow, because the engine is provider neutral. Pull requests run every tier above. Server integration runs on Local and in both remote dial directions, and browser tests run on Linux. The credential-backed live suites contain no workflow tests, because the scripted tier already uses the real CLI.

## Limits

Mobile navigation tests use Chromium with touch input and a phone-sized viewport. The component tests cover a reopen queued while Back is still in progress. The desktop browser tests use a long text conversation with tool grouping enabled and disabled because that setting also controls whether Garcon retains inactive transcripts. They do not exercise a collapsed tool group as the reading position.

Timers that come due during a live run stay in driver tests, where the clock is controlled. Third-party CLI launchers are out of scope beyond the generic startup failure and retry. Prefer extending the suites above to adding new ones, and import `WORKFLOW_REVIEW_STARTER` in starter tests instead of copying it.
