# Workflows, the sidebar and executor permissions

## Authority

Provider tool modes and Garcon Script rules are independent. Provider bypass affects provider tools alone. An executor owns the Script rules for code originating there. Remove the global Script master, workspace-read switch, separate command toggles and profile manager. Keep chat-specific Script limits as a choice that only narrows. Equivalent commands and Script operations use the same rule, including Get chat ID. Keep the existing command implementations until their separate retirement.

Run defaults and individual chat calls may specify both the provider mode and a Script restriction. Resolve explicit call settings first, followed by temporary run defaults, saved defaults and the normal executor and agent defaults. By default use the executor rules. A launch restriction can only narrow access, including for delegation. A child cannot obtain more access through a parent, a workflow or a provider mode. It stays separate from the chat's Script permissions. A handoff discards old approvals and uses the destination's live rules. Preserve any restriction on the active turn. If an active workflow turn cannot be moved safely, prevent that move until it finishes.

A chat follows its executor by default. Let a person narrow the allowed actions for that chat from the composer, its overflow menu or New Chat, change the choice later or return to following the executor. Save the choice as `chatScriptPermissions` in `chats.json`, omitted when inheriting and separate from `launchScriptRestriction`, and send the New Chat choice with the initial browser start request. Evaluate the most restrictive combination of live executor rules, launch restrictions, the chat choice and the turn profile. Deny takes precedence over Ask, then Allow. Keep the saved launch restriction and the chat choice when a chat moves to another executor and apply both under the destination's rules. See [Script permissions in chats](chat-script-controls.md).

Apply changes on the next operation, including in existing sessions. Allow runs immediately. Ask offers once or this session for supported interactive actions. Invalidate affected grants after a policy or destination changes. Deny is final. A single action has a single decision, including when called through a command alias. Avoid repeated prompts. Session approvals can be revoked from the chat that granted them.

### Executor settings

Keep all machines visible and editable even while disconnected. Configure permissions from each executor row. Presets fill every visible rule. Editing a value selects Custom. Save once. New executor defaults copy both sets of rules once. Local starts with Privileged Script rules and its private CLI. The built-in defaults for a new remote executor are Privileged Script rules and CLI Off. An executor without saved Script rules uses Privileged after an upgrade as well, and saved rules keep their values.

| Preset | Script behavior within scope |
|---|---|
| Off | Deny all actions |
| Read-only | Allow the listed reads, deny mutations |
| Standard | Keep every Read-only grant, allow ordinary collaboration and ask for selected changes |
| Privileged | Allow all listed actions |
| Custom | Use the displayed choices |

Remote CLI permissions remain independent with Allow or Deny actions. Their built-in default for a new remote executor denies every action, and Defaults sets what new executors receive. The Privileged CLI preset allows every action except Workspace maintenance and turns executor administration off. They belong to the originating worker, so their scope can reach chats on Local as well as on other workers. Executor administration is separate. The Local CLI uses a private connection to the controller and keeps its own authority outside these rules. Choose a scope independently for Script and remote CLI.

| Scope | Direct operations | Lists and search | Shared schedules |
|---|---|---|---|
| This executor only | Origin executor | Origin executor | Excluded |
| Direct access to other executors | Known target on any executor | Origin executor | Excluded |
| All executors with shared search | Any executor | All executors | Subject to the schedule rules |

Scope narrows allowed actions and cannot grant a denied operation. Default to this executor only. Keep the origin distinct from the target. Direct access to other executors allows known targets on any executor while lists and searches stay on the origin. Listing and searching across executors requires All executors with shared search plus the grant for that operation. This executor only limits executor-targeted chat operations. Separately granted operations with no executor target, such as ticket reads and updates, reach workspace-wide data in every scope. The shared schedules column applies to remote CLI. Script schedule rules apply to schedules in the current chat at every scope. **Follow-up** — let list and search callers request a narrower scope, such as one executor, within their authorized scope. Never let a query widen access.

### Workflows

See [Workflow authoring and inputs](workflow-authoring-design.md) for the agreed Python API, record design and execution policies.

Write each operation once. Keep `workflow(...)` for registration and the optional launch form. The workflow context tracks the current branch and its recorded results. Garcon derives the preview from calls in the saved source.

#### Shell

`wf.run_shell(...)` returns a receipt through `wf.start_chat(..., agent_id="shell")`. `wf.run_shell_blocking(...)` returns the completed result through `wf.start_chat_blocking(..., agent_id="shell")`. Each wrapper only selects the Shell agent.

#### Busy chats and steering

Replace `wf.send_message` with optional `allow_steer=True` on both `wf.resume_chat` and `wf.resume_chat_blocking`. By default both require a new turn. With steering enabled, start a turn if idle or guide an eligible active turn. Return the chat ID, turn ID and delivery mode. Blocking resume also waits for that exact turn’s final answer. A steered turn can give several callers the same answer. Delivery cannot guarantee the model acted on the guidance.

If delivery is unavailable, refuse without waiting for an idle slot, queuing or resubmitting. The workflow API gives up automatic queued delivery and batch receipts. Interactive Script keeps its distinct messaging and child delegation rules.

#### Turn results

`wf.start_chat`, `wf.resume_chat` and `wf.run_shell` return receipts. The contract pairs `ChatReceipt` with `ChatTurnResult` and `ShellReceipt` with `ShellTurnResult`. Use typed records in Rust, TypeScript and Python, with a `kind` field and Python dictionary access. Pass the receipt directly to `wf.get_turn(receipt)`. This is the only workflow lookup form and waits for completion by default. Both wait modes return the same keys for a given turn. Set `wait=False` to inspect the current status immediately. A chat’s `text` stays `None` until the final answer. Either mode pauses on failure by default. Use `check=False` to handle failures in Python. The blocking variants wrap submission and a waiting read. Start several chats before collecting their replies for simple parallel work. Keep `wf.parallel` for branches with their own logic.

Bind the turn before sending. Save its exact outcome once and record what each lookup observed for replay. A later turn cannot replace that answer. Observing a steered or independent turn must leave its ownership and cancellation rules intact. Rereading a result never repeats the original prompt. Keep every receipt immutable. Explicitly retrying an eligible failed blocking step creates a fresh attempt. A standalone read cannot replace a submission that Python already observed.

#### Starting a workflow

Starting a saved workflow is always available. There is no switch, environment flag, stored setting, paused state or settings link for manual starts. The Automation settings tab keeps its other cards. A browser administrator's manual launch authorizes the supported controller operations shown in its preview. Keep provider, project and executor identity checks and evaluate live rules on each new operation. Ordinary Script policy does not gate workflow signals. Scheduled starts are optional and keep their own rules.

Launch forms and later questions share the same model, project and multiline text controls. A model includes its executor and uses the Automation picker. A project pairs an executor with a path and uses New Chat’s browser, pins and manual entry. A proposed output path may be new. Selecting it creates nothing. A working directory must exist on its executor before a step runs. One project selection can serve several calls, including a chat and its Shell tests. Python passes these values at each call. A chat needs its model and project on the same executor.

Keep run defaults optional. A workflow can ask its first question after launch. Preview possible operations, literal commands, permissions and known settings across branches. Simulation shows the path taken with the supplied inputs and mock results. Mark unresolved choices **Chosen later**. Record each answer as it arrives and the effective destination before dispatch. Reuse selections within the run without repeating ordinary confirmations. Preserve explicit consent for bypass. A manual run uses **Run** or **Run with bypass**. Reuse approval for the same work and destination within the run, including follow-ups in its own bypass chats. A later selection that needs new authority uses **Submit with bypass** once. There is no separate acknowledgment or fixed 20-launch limit. Manual workflow agents may pause on Ask through the existing approvals UI. Workflow decisions are separate from agent permissions. Scheduled runs wait for human answers when needed, never auto-approve Ask and never run in bypass. There are no pull request triggers.

### Pull requests

The pull request view is read-only and shows the selected project's open pull requests directly through the executor's `gh` login, with checks, diff, review status and existing comment threads. There is no repository connection, scan, automatic review, workflow trigger or posting. Settings > GitHub shows only the GitHub CLI status of each executor. It requires no setup and links nothing. Garcon starts no review. Users compose a workflow themselves. An ordinary agent with tools that reach GitHub or its API is prompted to wait, check until it finds a new pull request, then emit a workflow signal or result. A Shell step is optional and there is no dedicated feature. Historic review chats and files stay on disk, and the old automation database is no longer opened.

## Library and run viewer

Use one maximizable Workflows modal. Import before running. Provide Edit, Run, View runs and Duplicate on saved definitions. Duplicate copies source and defaults without schedules, history or decisions. Remove templates and the Runs tab. Keep revisions, comparison, restore and drafts. Save and run makes the version clear. Reuse the model selector. Use a full editor tab and a Simulate tab with graph and controls separated by a resizable divider. Stack on phones. Follow the application theme. Keep timed tasks in Scheduled Prompts and defer scheduled workflow authoring.

Open executions in the main pane. View runs filters the regular sidebar by stable definition identity. Support `workflow:` searches, quoted names, archive filters and all history. Use the same chat rows, grouping, activity, ordering, drag, pins and child branches, without filter tabs. Keep sidebar grouping independent of where individual steps execute. Use a single unambiguous launch project or the effective project default for grouping. Leave a run with no clear primary project ungrouped. Later step choices never move it between groups. Chats created by a workflow belong under its execution and can have delegated children. Existing chats contacted by a run keep their parent. Keep one entry per chat. Grouping does not grant control. Nested workflow children follow the sidebar **Show idle chats** choice, which defaults to **Unread errors only**. Processing and selected children pass that filter and stay visible, search can reveal hidden matches, and flat mode keeps every chat in the list. Display filtering never changes owned branch membership for archive or deletion. Every run offers **Rename** in its menu and through the chat rename shortcut on active or archived runs, changing only its display name and name or title search matches with no reordering and no change to the saved workflow's name or other runs and chats. **View runs** and `workflow:id:` keep the saved workflow identity. A window holds one shared chat or run view. Sidebar selection of a run or an owned chat reuses the current window and focuses an already-open target even when the delegated-chat swap preference (**Swap already open chats on drag or delegated chat selection**) is on. The Workflow tray action on an owned chat follows that delegated-chat setting. On desktop it swaps when the preference is on, and when off focuses an already-placed run or otherwise replaces the current chat. On mobile it shows the workflow in place of the visible chat and reuses an existing run view, with no swap.

The [sidebar search and loading design](sidebar-search-and-loading.md) refines this list. Chats and runs load together in one response with one loading state, and the search dialog opens a matching run directly.

## Identity, storage and deletion

Use the existing 16-digit epoch microsecond format and one allocator. Begin at the current time or the last allocation plus one, whichever is later. Check both chats and executions, including archived and reserved IDs. Add one microsecond on each collision until free. Check and reserve together. Preserve launch deduplication across retries and restarts with a durable receipt. Each new execution has its own ID and references the saved definition.

| Store | Owner of data |
|---|---|
| chats.json | Typed chat and workflow execution entries, identity, project, parent and enumeration fields |
| chat-metadata.json | Rebuildable previews and recent activity |
| project-settings.json | Shared manual order, pins and archived ordering |
| workflows.sqlite | Definitions, revisions, scheduling, launch receipts and cross-run coordination |
| workflow-runs/<id>/journal.sqlite | Pinned source and launch values, step destinations, attempts, events, decisions, signals, checkpoints, recovery and final results |
| workflow-runs/<id>/artifacts/ | Execution-owned files |
| Existing chat directories | Each chat's own transcript ledger |

Persist a result and progress together. Recover interrupted creation and deletion by ID. Enumerate history without opening every journal. Keep heavy work off the event loop. Clean cutover with no migration, legacy workflow readers, deprecation period or duplicate writes. Preserve chat IDs and ledgers.

Stop is available only in the main run surface and never in a sidebar run menu. It requests cancellation only for active turns owned by the run. The authoring design covers the boundary for newly submitted turns and steers. On desktop, right-clicking a run row or opening its ellipsis menu opens the same menu, and on mobile the row menu trigger opens it. Alongside branch expand and move actions where offered, the menu provides **Pin** or **Unpin** on unarchived runs, **Archive** on eligible unarchived runs, **Rename** on active or archived runs, **Details**, and one red **Delete** on settled runs with no unresolved attempts. It never offers Stop or chat-only actions such as Share or Select.

Chat ownership for archive and deletion is fixed at chat creation and is separate from both turn cancellation and sidebar hierarchy. Archive hides the settled owned branch together, recording the membership first and applying the sidebar change as one batch. Startup finishes only an incomplete archive. Delete always removes the run and its entire owned chat branch, including descendants reparented under other chats, after confirming the exact list of names and IDs under **Chats to delete (N)** when the run owns chats. For a run that owns no chats the confirmation skips the list and its count heading entirely and uses the description `sidebar_run_delete_leaf_description`. Chats the run merely contacted, resumed or steered keep their transcript and parent. The browser sends `POST /api/v1/workflows/runs/delete` with `{requestId, runId, expectedChildChatIds}` and never sends `deleteChildChats`. `expectedChildChatIds` is always an array of unique chat IDs, `[]` when the run owns none, and must equal the complete owned branch when the request arrives. A deletion that stops partway is never resumed automatically, even after a restart. Startup completes only the pending sidebar archive of the captured chats and run. The run and remaining owned chats stay archived, and deleting the remainder requires a fresh confirmation with a new request ID and the current remaining list. Deleting a saved workflow preserves its runs and requires pausing every schedule pinned to its revisions. Archived runs are retained until a user deletes them, with no age-based cleanup, and stay deletable once settled with no unresolved attempts. Keep live work, unresolved effects and receipts needed to prevent duplicate launches.
