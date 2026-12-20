# Workflows, the sidebar and executor permissions

## Authority

Provider tool modes and Garcon Script rules are independent. Provider bypass affects provider tools alone. An executor owns the Script rules for code originating there. Remove the global Script master, workspace-read switch, separate command toggles, profile manager and editable chat overrides. Equivalent commands and Script operations use the same rule, including Get chat ID. Keep the existing command implementations until their separate retirement.

Run defaults and an individual agent declaration or start_chat may specify both the provider mode and a Script restriction. Resolve an explicit step first, then the saved run defaults, then the normal executor and agent defaults. By default use the executor rules. A launch restriction can only narrow access, including for delegation. A child cannot obtain more access through a parent, a workflow or a provider mode. It never becomes an editable chat policy. A handoff discards old approvals and uses the destination's live rules. Preserve any restriction on the active turn. If an active workflow turn cannot be moved safely, prevent that move until it finishes.

Apply changes on the next operation, including in existing sessions. Allow runs immediately. Ask offers once or this session for supported interactive actions. Invalidate affected grants after a policy or destination changes. Deny is final. A single action has a single decision, including when called through a command alias. Avoid repeated prompts. Session approvals can be revoked from the chat that granted them.

### Executor settings

Keep all machines visible and editable even while disconnected. Configure permissions from each executor row. Presets fill every visible rule. Editing a value selects Custom. Save once. New executor defaults copy both sets of rules once. Local starts with Standard Script rules and its private CLI. The built-in defaults for a new remote executor are Read-only Script rules and CLI Off.

| Preset | Script behavior within scope |
|---|---|
| Off | Deny all actions |
| Read-only | Allow the listed reads, deny mutations |
| Standard | Keep every Read-only grant, allow ordinary collaboration and ask for selected changes |
| Admin | Allow all listed actions |
| Custom | Use the displayed choices |

Remote CLI permissions remain independent with Allow or Deny actions. Their built-in default for a new remote executor denies every action, and Defaults sets what new executors receive. They belong to the originating worker, so their scope can reach chats on Local as well as on other workers. Executor administration is separate. The Local CLI uses a private connection to the controller and keeps its own authority outside these rules. Choose a scope independently for Script and remote CLI.

| Scope | Direct operations | Lists and search | Shared schedules |
|---|---|---|---|
| This executor only | Origin executor | Origin executor | Excluded |
| Direct access to other executors | Known target on any executor | Origin executor | Excluded |
| All executors with shared search | Any executor | All executors | Subject to the schedule rules |

Scope narrows allowed actions and cannot grant a denied operation. Default to this executor only. Keep the origin distinct from the target. Direct access to other executors allows known targets on any executor while lists and searches stay on the origin. Listing and searching across executors requires All executors with shared search plus the grant for that operation. This executor only limits executor-targeted chat operations. Separately granted operations with no executor target, such as ticket reads and updates, reach workspace-wide data in every scope. The shared schedules column applies to remote CLI. Script schedule rules apply to schedules in the current chat at every scope. **Follow-up** — let list and search callers request a narrower scope, such as one executor, within their authorized scope. Never let a query widen access.

### Workflows

Starting a saved workflow is always available. There is no switch, environment flag, stored setting, paused state or settings link for manual starts. The Automation settings tab keeps its other cards. A browser administrator's manual launch authorizes the supported controller operations shown in its preview. Keep provider, project and executor identity checks and evaluate live rules on each new operation. Ordinary Script policy does not gate workflow signals. Scheduled starts are optional and keep their own rules.

Show the actual resolved choices for every step, with one Run or Run with bypass action and concise context where needed. Drop the acknowledgment and fixed 20-launch limit. Launch limits are optional. Manual workflow agents may pause on Ask through the existing approvals UI. Distinguish agent permissions from workflow decisions. Scheduled runs never auto-approve Ask or run in bypass. There are no pull request triggers.

### Pull requests

The pull request view is read-only and shows the selected project's open pull requests directly through the executor's `gh` login, with checks, diff, review status and existing comment threads. There is no repository connection, scan, automatic review, workflow trigger or posting. Settings > GitHub shows only the GitHub CLI status of each executor. It requires no setup and links nothing. Garcon starts no review. Users compose a workflow themselves. An ordinary agent with tools that reach GitHub or its API is prompted to wait, check until it finds a new pull request, then emit a workflow signal or result. A Shell step is optional and there is no dedicated feature. Historic review chats and files stay on disk, and the old automation database is no longer opened.

## Library and run viewer

Use one maximizable Workflows modal. Import before running. Provide Edit, Run, View runs and Duplicate on saved definitions. Duplicate copies source and defaults without schedules, history or decisions. Remove templates and the Runs tab. Keep revisions, comparison, restore and drafts. Save and run makes the version clear. Reuse the model selector. Use a full editor tab and a Simulate tab with graph and controls separated by a resizable divider. Stack on phones. Follow the application theme. Keep timed tasks in Scheduled Prompts and defer scheduled workflow authoring.

Open executions in the main pane. View runs filters the regular sidebar by stable definition identity. Support workflow: searches, quoted names, archive filters and all history. Use the same chat rows, grouping, activity, ordering, drag, pins and child branches, without filter tabs. Group under the primary executor and project. Chats created by a workflow belong under its execution and can have delegated children. Existing chats contacted by a run keep their parent. Keep one entry per chat. Grouping does not grant control.

## Identity, storage and deletion

Use the existing 16-digit epoch microsecond format and one allocator. Begin at the current time or the last allocation plus one, whichever is later. Check both chats and executions, including archived and reserved IDs. Add one microsecond on each collision until free. Check and reserve together. Preserve launch deduplication across retries and restarts with a durable receipt. Each new execution has its own ID and references the saved definition.

| Store | Owner of data |
|---|---|
| chats.json | Typed chat and workflow execution entries, identity, project, parent and enumeration fields |
| chat-metadata.json | Rebuildable previews and recent activity |
| project-settings.json | Shared manual order, pins and archived ordering |
| workflows.sqlite | Definitions, revisions, scheduling, launch receipts and cross-run coordination |
| workflow-runs/<id>/journal.sqlite | Frozen source and configuration, steps, attempts, events, decisions, signals, checkpoints, recovery and final results |
| workflow-runs/<id>/artifacts/ | Execution-owned files |
| Existing chat directories | Each chat's own transcript ledger |

Persist a result and progress together. Recover interrupted creation and deletion by ID. Enumerate history without opening every journal. Keep heavy work off the event loop. Clean cutover with no migration, legacy workflow readers, deprecation period or duplicate writes. Preserve chat IDs and ledgers.

Stop cancels only active turns owned by the run. Ownership is fixed at creation and is separate from sidebar hierarchy. Archive the settled owned branch together, recording the membership first and applying the sidebar change as one batch. Finish only an incomplete archive at startup. Delete run preserves child chats as independent entries. Delete run and child chats confirms the exact owned list, including descendants moved under other chats, and explicitly removes the owned branch. An interrupted branch deletion is never resumed automatically. The remaining chats are archived and need a fresh confirmation. Preserve existing contacted chats. Deleting a saved workflow preserves its runs and requires pausing every schedule pinned to its revisions. Archived runs are retained until a user deletes them, with no age-based cleanup. Keep live work, unresolved effects and receipts needed to prevent duplicate launches.
