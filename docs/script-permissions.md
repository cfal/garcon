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
Changing **Defaults** changes what later executors receive. Local starts with
**Privileged** Script rules and its private CLI. The built-in defaults for a
new remote executor are **Privileged** Script rules and CLI **Off**, with
every CLI action denied and the scope **This executor only**. An upgrade
applies the same rules where none were saved. An executor without saved
Script rules uses **Privileged** as well, including one added before Script
rules existed. Script settings saved in the current format keep their values.

Settings saved by v0.5.1 or earlier used an older format. Every limit in that
format is replaced with **Privileged** Script rules, for the workspace
(including its Script defaults and Local read limits), for every chat and for
every remote executor. Every chat also returns to **Use executor settings**,
including chats saved **Off** or **Custom** and chats whose launch limits came
from delegation, schedules or workflows. Scripts switched off for the
workspace and agent commands switched off no longer limit Script access. Only
turn rules and launch restrictions saved in the current format still apply.
Set limits again before you resume a chat from v0.5.1 or earlier.

CLI access granted to executors never widens on upgrade. Rules and scope an
executor inherited from workspace CLI defaults become **Deny** and
**This executor only**, so set **CLI rules** and **Where can the CLI work?**
on the executor again. **Defaults** for executors added later resets to CLI
**Off**. Executor administration with every CLI action denied becomes
inactive until at least one CLI action is allowed.

A `change_target` rule saved by an earlier version is ignored. After
upgrading from such a version, publish every workflow again whose run defaults
restrict Script. Its schedules still point to the old revision: update or
recreate them, then preview and approve them again. Garcon refuses unfinished
runs of such workflows and one-off prompts that a workflow scheduled before
the upgrade, so they have to be started or scheduled again.

The editor has one **Save** button. A preset fills every visible rule, and
editing a value selects **Custom**. Saved changes apply to the next operation,
including inside existing sessions. If another session saved newer rules
first, Save fails with `SCRIPT_POLICY_CHANGED` and keeps the draft. Reopen the
permissions to load the latest rules. A disabled executor refuses Script
operations until it is enabled again.

## Script Rules

An executor's Script rules apply to every Script block and legacy agent command
that originates on that executor. Equivalent requests share one rule. **Get
chat ID** covers `chat_id()` and `garcon-get-chat-id`, so one decision settles
either form.

### Presets

| Preset | Script behavior within the selected scope |
| --- | --- |
| Off | Deny all actions |
| Read-only | Allow the listed reads, deny mutations |
| Standard | Keep every Read-only grant, allow ordinary collaboration and ask for selected changes |
| Privileged | Allow all listed actions |
| Custom | Use the displayed choices |

Each rule takes **Allow**, **Ask** or **Deny**. `chat_id`, `persist` and
`list_children` offer Allow or Deny.

| Rule keys | Off | Read-only | Standard | Privileged |
| --- | --- | --- | --- | --- |
| `chat_id`, `list_children`, `read_tickets` | Deny | Allow | Allow | Allow |
| `list_chats`, `search_transcripts`, `read_chat`, `read_chat_details`, `chat_status`, `discover_agents`, `read_schedules` | Deny | Allow | Allow | Allow |
| `persist`, `add_row`, `reply_parent`, `send_message` | Deny | Deny | Allow | Allow |
| `start_chat`, `resume_chat`, `stop_chat`, `watch_turns`, `schedule`, `write_tickets` | Deny | Deny | Ask | Allow |
| `retire_child`, `copy_history`, `delete_chat`, `add_row_other`, `manage_chats`, `manage_schedules`, `export_chat`, `fork_chat` | Deny | Deny | Deny | Allow |

No preset lifts a hard limit. Scope, the turn type, a launch restriction and
the chat's Script permissions still apply. Selecting a
[script preamble](garcon-script-preambles.md) grants no additional authority.
See the [API reference](garcon-script-reference.md) for arguments and results.

### Script Permissions In A Chat

A chat follows its executor's rules until you narrow them for that chat. Open
**Script permissions** in the composer controls or in **New Chat** and choose
**Use executor settings**, **Off**, **Read-only**, **Standard**, **Privileged**
or **Custom**. **Custom** opens a dialog that shows each action beside its
current limit. The result is always the stricter of the executor rules, the
launch restriction, the turn type and your choice, so a chat never gains
access. Deny wins over Ask, then Allow.

The choice is saved with the chat and applies from the next operation. **New
Chat** sends it with the first request, so the first turn already follows it.
You can change it later or return to **Use executor settings**. It stays
separate from the launch restriction. Only the browser can read or write it,
and a start from the CLI or an executor cannot send it.

### Rules And Operations

| Group | Rule | Operations |
| --- | --- | --- |
| This chat | `chat_id` | `chat_id()` and `garcon-get-chat-id` |
| This chat | `persist` | Read and write the private `persist` dictionary |
| This chat | `add_row` | `add_row()` to the emitting chat |
| Delegation | `list_children` | `list_children()` |
| Delegation | `start_chat` | `start_chat()` |
| Delegation | `resume_chat` | `resume_chat()` |
| Delegation | `stop_chat` | `stop_chat()` |
| Delegation | `reply_parent` | `reply_parent()` |
| Delegation | `watch_turns` | `watch_turns()` and `get_turn` |
| Delegation | `retire_child` | `retire_child()` and `watch_turns(archive=True)` |
| Delegation | `copy_history` | `start_chat(copy_history=True)` and `fork_chat()` |
| Delegation | `delete_chat` | `delete_chat()` |
| Messaging | `send_message` | `send_message()` |
| Scheduling | `schedule` | Creating a schedule, including the legacy schedule command. Updating and enabling an existing schedule also require `manage_schedules`. |
| Tickets | `read_tickets`, `write_tickets` | Ticket queries and mutations |
| Workspace | `list_chats`, `search_transcripts`, `read_chat` | The corresponding workspace query |
| Workspace | `read_chat_details` | A nonempty `include` on `read_chat`, which also requires `read_chat` |
| Workspace | `add_row_other` | `add_row()` to another chat. This replaces the self rule for that target. |
| Workspace | `chat_status` | `chat_status()` |
| Workspace | `discover_agents` | `list_agents()` and `list_models()` |
| Workspace | `manage_chats` | Rename, archive, unarchive, pin, unpin and replace tags with `set_chat_tags` |
| Workspace | `read_schedules`, `manage_schedules` | Schedule reads, and changing an existing schedule. Creating needs only `schedule`. Update and enable also require `schedule`. |
| Workspace | `export_chat` | `export_chat()` and `export_handoff()` |
| Workspace | `fork_chat` | `fork_chat()`, which also requires `copy_history` |

The rules `add_row_other`, `chat_status`, `discover_agents`, `manage_chats`,
`read_chat_details`, `read_schedules`, `manage_schedules`, `export_chat` and
`fork_chat` require an interactive turn. An unattended turn denies them even
when the rule is Allow. `add_row` to the emitting chat needs no interactive
turn: an unattended turn allows it when its rule is Allow.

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

Run defaults and a workflow chat call's `script_permissions` may add a Script
restriction beside the provider permission mode. The restriction has three
modes.

| Mode | Effect |
| --- | --- |
| `executor` | Use the originating executor's rules. This is the default. |
| `off` | Deny every Script action. |
| `custom` | Set rules to Allow, Ask or Deny. Each result is the narrower of the restriction and the executor rule. A rule the restriction leaves out takes the executor rule. |

A restriction can only narrow access. A child cannot obtain more access
through a parent, a workflow or a provider bypass mode. The restriction is
saved with the chat as `launchScriptRestriction` and kept for the active turn.
It has no editor and stays separate from the chat's Script permissions.

A workflow step resolves its Script access in order. An explicit
`script_permissions` in the call takes precedence over a choice made in the
launch dialog, then the saved run default, and the executor rules stay the
ceiling. A step with none of these uses the executor rules. A later answer
cannot add bypass or widen Script authority.

### Delegation

`start_chat` alone decides whether a chat may start a child, whatever the
child's agent, model, effort, permission mode, provider or executor. Copying
the parent's history also needs `copy_history`. `resume_chat` alone decides
whether a chat may resume a child.

A delegated start intersects the parent's restriction with the requested one.
A request that would widen the parent's effective rules is refused, comparing
interactive and unattended turns. A child that is not Off also needs a
destination scope equal to or narrower than the origin scope. **Off** is
always accepted.

For a start that changes the integration, permission modes cannot be compared.
In `default`, Claude Code prompts before each edit, Pi and Codex run tools
without prompting, and the direct API integrations run no tools at all.

A non-legacy script start that changes the integration follows `start_chat`
on its own only from a chat whose saved mode is `bypassPermissions`. That
chat's integration must run tools, the child must stay on the parent's
executor, both integrations must advertise their selected modes, and neither
may run literal commands. **Allow** then starts the child without an approval,
also in unattended turns. **Ask** needs **Allow once** for the exact resolved
target on every start and cannot be saved for the session.

Every other parent needs a fresh **Allow once** in a non-legacy interactive
script for each such start, even when `start_chat` is Allow. That approval
cannot be saved, unattended turns are refused, both integrations must support
their selected modes, and the child's mode must be no broader than the
parent's. The built-in direct API integrations can compare Default to Default
under the ordinary rules. A legacy `<garcon-start-agent>` command cannot
change the integration this way.

### Turns

An interactive turn has a person who can answer. An unattended turn runs from
a schedule, a callback or an automatic start. A subscribed signal producer
turn is emit-only.

- **Allow** runs the operation at once.
- **Ask** pauses an interactive turn for one decision. Unattended turns deny
  an Ask rule without prompting.
- **Deny** is final.

An emit-only turn denies every interactive rule and offers only
`emit_signal`. Unattended delegation needs effective Allow for every required
operation, including `retire_child` when a watch requests archival.

A manual workflow agent runs as an interactive turn and may pause on Ask
through the usual approval card. An automatically triggered workflow runs
unattended, never approves Ask on its own and never runs in provider bypass.
Ordinary Script policy does not gate workflow signals.

### Approvals

An approval applies to one resolved operation and target. **Allow once** is
bound to the exact chat, view, owner, request, call and resolved target.
Eligible operations also offer **Allow for this session**, which covers that
operation and target on that chat for the rest of the session. Delete has no
session grant. One action has one decision, so an alias of the same operation
reuses it.

Decisions cannot be submitted through the CLI, agent messages or provider
permission prompts. Stop, loss of authority, deletion, shutdown or expiry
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
| `turn-profile` | The turn is unattended or emit-only, so an Ask or interactive-only rule is denied |
| `rule` | The rule is Deny |

User denials, expired approvals, stale requests and uncertain failures carry
no cause.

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
| Chat metadata | Chat lists and metadata. Both resume commands need it. |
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
  value is `{scope, rules}` with a complete map of the 28 rules. `initialCli`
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
  Unattended turns can have stricter limits at execution time. These temporary
  limits never become part of the saved choice.
- `PUT /api/v1/chats/script-permissions` saves the chat's Script permissions
  and returns the same snapshot. It accepts `{chatId, transcriptViewId,
  agentOwnershipEpoch, policyRevision, chatScriptPermissions}`.
  `chatScriptPermissions` is `{mode: "executor" | "off"}` or `{mode: "custom",
  rules}` with any of the 28 rule keys. A changed view, owner or revision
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
