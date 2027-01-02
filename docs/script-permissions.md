# Script And Executor CLI Permissions

Garcon Script permissions decide which Garcon operations an assistant may
request from a chat. Provider tool permissions and the CLI access of a worker
account are separate systems with their own controls. Each executor owns the
Script rules for code that originates there, and a chat follows them unless you
[narrow them for that chat](#script-permissions-in-a-chat). A provider bypass
mode affects provider tools alone.

## Where Permissions Live

**Settings > Server > Executors** lists Local first and then every configured
remote executor. Disconnected and disabled machines stay visible and editable.
Each row summarizes its Script and CLI rules and links to **Permissions**.
Settings search finds Script rules, selected rule names, initial permissions,
executor administration and executor names, and opens the matching control.

**Defaults** holds the initial permissions copied once when you add an
executor. Editing the defaults later leaves existing executors unchanged.
Local starts with **Privileged** Script rules and its private CLI. The built-in
defaults for a new remote executor are **Privileged** Script rules and CLI
**Off**, with every CLI action denied and the scope **This executor only**.
Executors without saved rules use Privileged.

An update keeps Script on. Rules saved by an earlier version keep their level:
**Privileged**, **Standard**, **Read-only** or **Off**. This applies to Local,
the defaults, every executor, chats and workflows. An earlier custom set
becomes the preset that matches its rule for starting chats: Allow becomes
Privileged, Ask becomes Standard and Deny becomes Read-only. A chat, launch
limit or workflow that would become Privileged follows its executor instead.
Check these presets if you narrowed single rules before. After v0.5.1 every
remote executor becomes Privileged. Local and the defaults do too, unless the
workspace rule for starting chats was Ask or Deny. The CLI defaults of v0.5.1
reset to Off. Rules that cannot be read are Off. Publish a workflow again
before you start it if it had its own Script limit. Garcon drops unreadable
workflow grants and their prompts at startup.

The editor has one **Save** button. A preset fills every visible rule, and
editing a value selects **Custom**. Saved rules apply to new operations and to
running scripts as described under
[Script permissions in a chat](#script-permissions-in-a-chat). If another
session saved newer rules first, Save fails with `SCRIPT_POLICY_CHANGED` and
keeps the draft. Reopen the permissions to load the latest rules. A disabled
executor refuses Script operations until it is enabled again.

## Script Rules

Allow runs the operation. Ask needs approval. Deny refuses it. The most
restrictive choice across the executor, launch and chat wins.

### Presets

Off disables Script. Privileged asks before answering agent requests and allows the other rules. Custom denies every
rule you leave out. Even an empty Custom selection keeps Script on.

### Rules And Operations

| Rule | Operations | Read-only | Standard |
| --- | --- | --- | --- |
| `run_child_chats` | Start, resume and stop a child chat and start, retry or stop a child workflow | Deny | Ask |
| `archive_child_chat` | Archive an idle direct child | Deny | Allow |
| `delete_child_chat` | Delete a child | Deny | Ask |
| `run_chats` | Start, resume and stop any chat | Deny | Ask |
| `read_chats` | List, search, read any category, check status and export | Allow | Allow |
| `send_message` | Message another chat | Deny | Allow |
| `manage_chats` | Rename, pin, unpin, tag or add a row to another chat | Deny | Ask |
| `archive_chat` | Archive or unarchive a chat | Deny | Ask |
| `fork_chat` | Fork or copy history on start | Deny | Ask |
| `answer_requests` | Answer one agent request in another chat or a child workflow question | Deny | Deny |
| `reply_parent` | Reply to the parent | Deny | Allow |
| `snippets` | Read, create and update snippets | Deny | Ask |
| `workflows` | Create, change and delete saved workflows | Deny | Ask |
| `schedules` | Create, update, enable, disable or delete schedules | Deny | Ask |
| `read_tickets` | Read tickets | Allow | Allow |
| `write_tickets` | Change tickets | Deny | Ask |
| `preamble_data` | Set or delete a shared script data key | Deny | Ask |

The `snippets` rule covers all snippets across executors. Deny blocks reading
contents and saving changes. A custom set missing this rule denies both.
Ask permits reads and asks before each save. Allow saves immediately.
Bypass does not change the rule. Before approving, review the change,
affected chats and schedules, automatic use and any removed groups.
Garcon checks the snippet and permissions again before writing.

Listing metadata and checking proposed source need no snippet permission.
These calls are unavailable in emit-only turns.

Writing script data changes shared settings across all chats and executors. Even with
Allow, Garcon asks unless the agent runs its own tools in Bypass Permissions.
A chat saved in Bypass keeps that access when a single turn runs in Default mode.
Direct API chats always need approval. Ask requires a person for every key,
including in Bypass. The card shows the title, key and complete old and new
values. There is no session grant.

When Script is on, you can always get the current chat ID, use `chat_data`,
add a row to this chat, list children, list agents
and models, and read schedules and saved workflows. Reading a child's chat with
`read_chat` requires `read_chats`, even when the child is direct. The `workflows` rule controls creating, changing and deleting saved workflows across the workspace. Starting a run requires `run_child_chats`. XML commands follow the same rules.

### Script Permissions In A Chat

A chat follows its executor by default. Choose a preset or Custom to narrow
what the chat can do. Returning to executor settings keeps any launch limit.
A running script stops at its next step while the chat's limits, that is this
choice together with any launch limit, differ from those it started with. It
also stops at its next step after any change to the executor's Script rules,
even if the change does not alter what the script may do or is changed back. A
choice that is changed back before that step might not stop the script. A
result that is already queued is dropped under the same conditions when the
queue delivers it. Changing the choice or the executor's rules does not make a
waiting workflow report disappear: the report still arrives, but its content
may be withheld. Ordinary messages from other chats are not withdrawn; a
queued `send_message` can still arrive.

### Scope

**Where can Script work?** sets which machines the rules reach. The origin is
the executor running the chat that made the request. The target is the
executor of the chat the operation acts on.

| Scope | Direct operations | Lists and search |
| --- | --- | --- |
| This executor only | Origin executor | Origin executor |
| Direct access to other executors | Known target on any executor | Origin executor |
| All executors with shared search | Any executor | All executors |

The default is **This executor only**. Scope narrows allowed actions and can
never grant a rule that is denied. An operation that names a chat or executor
outside the scope is refused with cause `executor-limit`, even when its rule
is Allow. A query can ask for a narrower scope and can never widen access.
Schedule rules apply to schedules in the current chat at every scope.

### Launch Restrictions

Pass a preset name (`"off"`, `"read-only"`, `"standard"` or `"privileged"`)
or a dictionary such as `script_permissions={"reply_parent": "allow"}`.
Omitting the argument gives the new chat the caller's limits. A broader request
is narrowed automatically. Only `"off"` disables Script.

### Delegation

A start or a change of settings on resume cannot request a broader provider
permission mode. Resume keeps omitted settings, including a saved bypass mode.
Starting outside the caller's project or changing settings there requires one
approval per call. The same path on another executor is a different project.
Switching agents or raising the mode of a chat whose agent cannot be compared
with the caller's also needs one approval. Direct API agents in Default mode
can switch among themselves under the normal rule. Only a caller that runs
tools itself in bypass mode on the same executor can skip the extra approval.
Legacy XML commands
require an interactive turn for such agent changes.
Both starts with `copy_history=True` also need `fork_chat`.

Garcon compares the caller's saved mode with the mode selected for a resume
or the recipient's saved mode for a message. This applies across agents and
when steering.
From least to most permissive, the modes are `plan`, `default`, `acceptEdits`,
`manualBypass` and `bypassPermissions`. Direct API agents have no tools, so
they count as `default` on both sides. A more permissive recipient needs
approval even if the rule says Allow. Deny still blocks delivery. One decision
covers the whole call. Garcon checks both sides again before delivery.
Replies through `reply_parent` are exempt from this check.

In interactive turns, Allow lets a session approval cover later
messages using the same operation and recipients. With Ask or in an
automatic turn, it covers only the same message. The result of a script
starts an automatic turn, so the next message asks again. Approval applies
only while both chats have the same owner and the compared modes stay the
same.
Steering checks the saved mode even when a running turn uses a more permissive override.
Queued messages run with the mode in effect when they run, so raising the
mode also gives more permissions to work already in the queue.

### Turns

Every turn that can run scripts can ask for approval, including turns started
by the CLI, a schedule, a report or a helper reply. Only a person using
the browser can decide. When authentication is on, they must sign in first. Emit-only turns offer only `emit_signal`.

### Approvals

An approval applies to one resolved operation and target. **Allow once** is
bound to the exact chat, view, owner, request, call and resolved target.
Eligible operations also offer **Allow for this session**, which covers that
operation and target on that chat for the rest of the session. Delete has no
session grant. One action has one decision, so an alias of the same operation
reuses it.

The card shows when the request was made and whether Garcon treats the turn as automatic. A browser steer that arrives after the turn ends starts a new automatic turn. The card stays open across turns without a time limit.
An archived chat cannot open a new card.
An open card blocks other scripts in this chat, but workflow reports and helper notices still arrive.

When Telegram notifications are enabled, a pending script approval sends the
chat and the operation summary to Telegram. Decide in Garcon.

Decisions cannot be submitted through the CLI, agent messages or provider
permission prompts. Stop, archive, loss of authority, deletion or shutdown
clears a pending approval without performing its operation. A change to the
executor's Script rules or scope, a change to the chat's Script permissions, a
handoff to another executor, or a changed destination invalidates the affected
pending approvals and session grants.
Revocation also prevents disclosure under a revoked grant. Temporary grants
and pending decisions are not stored in the transcript and do not survive a
controller restart.

You can revoke session approvals yourself. While the active chat holds them,
**Session approvals (N)** appears at the bottom of its transcript, above the
composer. Open it to see each approved operation and choose **Revoke**.

### Handoffs

A handoff discards old approvals and uses the destination executor's live
rules. When a chat moves to another executor, its saved launch restriction
and its Script permissions stay with it and apply under the destination's
rules, and the active turn keeps its own restriction until it finishes. If an
active workflow turn cannot be moved safely, Garcon prevents the move until
the turn finishes.

### Denial Causes

A proven policy denial carries a plain-language cause in the outcome.

| Cause | Meaning |
| --- | --- |
| `executor-limit` | The target is outside the executor's Script scope |
| `turn-profile` | An emit-only turn can only send signals |
| `rule` | The rule is Deny |

User denials, stale requests and uncertain failures carry
no cause.

## Child workflow approvals

A custom rule set saved before the `workflows` rule existed denies these writes. Older builds that do not recognize the key can turn scripts off for an affected custom limit. Review executor and chat limits after a downgrade. The named presets retain their stored names.

A chat with scripts enabled can list saved workflows and inspect its own runs. Starting, retrying or stopping one needs `run_child_chats`. This rule includes workflows with commands, and without Bypass Permissions on the same executor each command plan and retry needs its own approval. An agent may retry an eligible step twice. Answering a question needs `answer_requests`. The approval shows the question and proposed answer or the step and prompt. A command retry shows the full command, executor, folder and `GARCON_WORKFLOW_INPUT_JSON`. Approval applies only to this attempt, including when a person selects Retry in the run view. Stopping the chat cancels answers and retries still waiting to be saved. If `run_child_chats` changes from Allow to Ask, the run waits for a person to restore Allow. A retry refused before it is saved uses no attempt. A permission failure after the step starts counts as an attempt. If a card cannot show all the details, a person must act in the run view. The first answer wins. Bypass approvals and new model or project choices require a person. An approval covers a single plan, including the pinned source, resolved targets, inputs and launch limit. The run keeps the original permission ceiling. Later steps must also satisfy current rules and any narrower permissions on the starting chat. Approval never expands executor scope. Only the original owner on the original executor with scripts enabled receives result text, errors and questions.

## Executor CLI Rules

Remote CLI permissions stay independent of Script rules and choose their own
scope. Each action is **Allow** or **Deny**.

### Presets

| Preset | CLI actions |
| --- | --- |
| Off | Deny all actions. The built-in default for a new executor. |
| Read-only | Allow chat metadata, transcripts, ticket reads and schedule reads |
| Privileged | Allow every action except Workspace maintenance |
| Admin | Allow all actions |
| Custom | Use the displayed choices |

Editing a value selects Custom. A Custom choice with every action denied
behaves as Off and is shown as Off.

Choosing **Privileged** also turns **Allow executor administration** off, and
it never turns that grant on. Privileged rules saved together with that grant
are shown as Custom. Turning the grant on from Privileged selects Custom, and
turning it off again returns to Privileged.

### Scope

**Where can the CLI work?** applies to every allowed action. The executor
running the CLI is the origin.

| Scope | Direct actions on a known target | Chat lists and searches | Shared schedules |
| --- | --- | --- | --- |
| This executor only | Origin executor | Origin executor | Out of scope |
| Direct access to other executors | Any executor | Origin executor | Out of scope |
| All executors with shared search | Any executor | All executors | Subject to the schedule and related grants |

A direct target can be a specific chat or executor ID. With **Direct access to
other executors**, the CLI can read a chat on another executor by ID when
transcript access is allowed. Lists and searches stay on the origin until
**All executors with shared search** is selected. Some controller operations,
including executor administration, have separate authority.

### Actions

| Action | Grants |
| --- | --- |
| Chat metadata and snippets | Chat lists and metadata and the snippet library. Both resume commands need it. |
| Transcripts, search and exports | Transcript reads, transcript search and export |
| Start and resume | Starting and resuming turns, including through `resume-async` |
| Control running chats | Steering, Stop and reading turn receipts |
| Answer provider permissions | Approving provider tool requests |
| Read schedules, Write schedules | Schedule list and history, and schedule changes |
| Read tickets, Update tickets | Ticket reads and writes |
| Workspace maintenance | Tags, archive, pin and delegation parent edits, each together with chat metadata |

Shared schedules apply only with **All executors with shared search**. Reading
them also requires transcripts, and writing them also requires Read schedules
and Start and resume.

Both resume commands need an in-scope chat, chat metadata and transcripts for
the snapshot, then Start and resume for Run. `resume-async` inherits the
chat's saved permission mode, including `manualBypass` and `bypassPermissions`.
With `--allow-steer`, only a busy Run (409 `SESSION_BUSY`) leads to Steer,
which also requires Control running chats. Reading a receipt requires Control
running chats as well. Adding tags to an existing chat during a run requires
chat metadata and workspace maintenance in addition to the run's grants.

Renaming, pinning, archiving, tag updates and recovery, and changing delegation
parents require both chat metadata and workspace maintenance. The current
parent and any new parent must also be in scope when changing a relationship.
Chat catalogs and filtered search restrict candidates before computing totals
or coverage. Existing-chat operations check the current executor binding
against the authenticated origin, including fork sources, parents, and handoff
destinations. A nested operation needs its own grant even when its enclosing
HTTP operation is allowlisted. An unavailable or unconfirmed policy denies and
never falls back to Local or the previous grant.

### Executor Administration

**Allow executor administration** is a separate switch on each remote executor
and defaults off. It permits executor administration, revealing connection
secrets and assigning existing provider profiles to Local or other executors.
Those machines can receive provider credentials. While every CLI action is
denied, administration stays inactive. The editor keeps the saved grant with
that notice and offers **Remove grant**. The grant takes effect when a CLI
action is allowed. It cannot change Script or CLI grants.

Only the controller operator may change grants. No CLI route can change
another executor's grants or its own. Local has no administration switch.

### Local And Authority

Local uses the controller's verified private operator CLI and has no remote
CLI rules. The web listener cannot acquire Local CLI authority. CLI forwarding
grants no Script permissions and exposes no evaluator endpoint. No
script-permission route is forwarded through the executor CLI.

CLI rules apply to the authenticated worker OS account across its permitted
targets. A shell on that worker can use the grants while chat Script rules are
Off. This is an OS-account trust boundary. The private endpoint and peer
checks do not identify which agent issued a shell command.

Grant changes require no idle time and do not replace the connector or stop
PTYs and agents. They invalidate the old authorization lease and cancel
bridge waits best effort. Already accepted work is not rolled back. Provider
credentials already disclosed to a worker cannot be recalled by revoking a
grant.

## Browser API

All script-permission routes require an authenticated browser principal.
Other callers receive HTTP 403 `SCRIPT_BROWSER_REQUIRED`. Policy request
bodies are limited to 8 KiB and use strict JSON parsing. Malformed input
returns HTTP 400 `VALIDATION_FAILED` without echoing submitted values. A stale
revision returns HTTP 409 `SCRIPT_POLICY_CHANGED` without writing. An
unavailable policy returns HTTP 503 `SCRIPT_POLICY_UNAVAILABLE`. Mutations
run under the workspace write fence.

- `GET` and `PUT /api/v1/script-permissions/workspace` return and update
  Local's Script rules and the initial rules for new executors. The body is
  `{policyRevision, localScript, initialScript, initialCli}`. Each Script
  value is `{scope, limit}` where `limit` is a preset name or `{rules}`. `initialCli`
  is `{rules, scope}`.
- `GET` and `PUT /api/v1/script-permissions/executors/:executorId` read and
  update one remote executor's Script rules, CLI rules and administration
  switch. PUT accepts `{policyRevision, script, cliPermissions,
  allowExecutorManagement}`. `cliPermissions` is `{mode: "full" | "off"}` or
  `{mode: "custom", rules, scope}`. A Custom value must list every action.
  A successful PUT returns the executor policy and its `effectiveCliPermissions`
  at the time of the write. The Local ID is rejected with HTTP 400.
- `GET /api/v1/chats/script-permissions?chatId=...` returns a chat's saved
  `chatScriptPermissions`, the interactive `ceiling` allowed by the executor
  rules and launch restriction, the `effective` rules after applying the chat
  choice, pending `approval`, `sessionGrants` and Script `activities`.
- `PUT /api/v1/chats/script-permissions` saves the chat's Script permissions
  and returns the same snapshot. It accepts `{chatId, transcriptViewId,
  agentOwnershipEpoch, policyRevision, chatScriptPermissions}`.
  `chatScriptPermissions` is `"executor"`, a preset name or `{rules}`. A changed view, owner or revision
  returns HTTP 409 `STALE_TRANSCRIPT_VIEW`, `STALE_CHAT_OWNERSHIP` or
  `SCRIPT_POLICY_CHANGED` without writing. A browser start request may carry
  the same value to set it for a new chat.
- `POST /api/v1/chats/script-permissions/decision` records `allow-once`,
  `allow-session` or `deny` for `{chatId, approvalId}`.
  `POST /api/v1/chats/script-permissions/revoke` ends `{chatId, grantId}`.
  A stale or unknown identity returns HTTP 409 `SCRIPT_POLICY_CHANGED`.

The chat `policyRevision` is an opaque token built from the editor epoch, the
Local authority generation when the chat runs on Local, the executor
generation and the chat revision. The chat revision is the final decimal
segment. The workspace `policyRevision` is the remote settings version. An
executor's `policyRevision` advances with its saved policy.

The `chat-script-permissions-invalidated` event names only the affected chat.
Clients fetch the current snapshot after receiving it.
