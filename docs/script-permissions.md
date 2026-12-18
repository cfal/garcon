# Script And Executor CLI Permissions

Garcon Script permissions govern Garcon operations requested by an agent in a
chat. They are separate from provider tool permissions and from the CLI access
of a worker account. Turning off scripts does not revoke either of those grants
and is not an OS sandbox.

## Chat Policy

Open **Script permissions** next to the provider permission control in a saved
chat. The Garcon mark is separate from the provider shield. The button remains
available when the chat's saved mode is Off. Enable agent commands in
**Settings > General** and open **Script defaults**. Applying the rules
replaces the old category switches, even if you leave Python scripts disabled. Chats
with their own saved mode also use these rules. The control and approval
cards remain available for legacy commands while Python scripts are disabled.

If `project-settings.json` contains an invalid `scriptPermissions` policy,
Garcon rejects the load and leaves the file untouched. Check the rule names
and values against the tables below before retrying. A failed reload keeps
the last confirmed policy in effect.

The dialog previews the effective rules. Only Save changes the chat policy.
Cancel and Escape discard the draft. A failed save keeps the draft open.

| Mode | Effective rules |
| --- | --- |
| Global | Follow workspace defaults. This is the initial policy for ordinary chats. |
| Bypass | Treat a workspace Ask as Allow. Deny stays Deny. |
| Custom | Override selected rules. Unspecified rules follow Global. |
| Off | Do not run ordinary scripts. |

## Script rules and defaults

The workspace master switch and executor limits always apply. Enable Scripts
for [Python blocks](garcon-script.md). The table shows initial rule values
once enabled. Only `chat_id`, `persist` and `list_children` lack Ask support.
Selecting a [script preamble](garcon-script-preambles.md) grants no additional
authority. Unattended delegation needs effective Allow for every required
operation, including `retire_child` when a watch requests archival.
See the [API reference](garcon-script-reference.md) for arguments and results.

| Rule keys | Default | Scope |
| --- | --- | --- |
| `chat_id`, `persist`, `list_children` | Allow | Identity, private state, direct child listing |
| `start_chat`, `resume_chat`, `stop_chat`, `send_message` | Allow | Corresponding operation |
| `reply_parent` | Allow | Reply through the current parent binding |
| `watch_turns` | Allow | Watch direct-child turns and read individual results with `get_turn` |
| `retire_child` | Ask | Retire an idle child or additionally authorize `watch_turns` with archival. No session grant. |
| `copy_history` | Allow | Required for `start_chat` with `copy_history=True` and for `fork_chat` |
| `change_target` | Ask | Change target |
| `delete_chat` | Ask | Delete a direct child without requiring `stop_chat`. No session grant. |
| `schedule` | Ask | Schedule commands. Python create, update and enable also require `manage_schedules`. |
| `read_tickets`, `write_tickets` | Allow | Ticket queries and mutations respectively |
| `list_chats`, `search_transcripts`, `read_chat` | Deny | Corresponding workspace query |

The following rules **default to Deny and require an interactive turn**.
Unattended turns cannot use them even with Allow.

| Rule | Operations |
| --- | --- |
| `add_row` | Append to the emitting chat |
| `add_row_other` | Append to another chat. This replaces the self rule for that target. |
| `chat_status` | Inspect turn and queue state |
| `discover_agents` | `list_agents`, `list_models` |
| `manage_chats` | Rename, archive, unarchive, pin, unpin and replace tags with `set_chat_tags` |
| `read_chat_details` | Nonempty `include` also requires `read_chat` |
| `read_schedules` | List, get and history |
| `manage_schedules` | Disable and delete. Create, update and enable also require `schedule`. |
| `export_chat` | `export_chat` and `export_handoff` |
| `fork_chat` | Fork a chat. Also requires `copy_history`. |

Enable **Allow workspace reads** on the originating executor, including Local,
for the three workspace queries and **every interactive-only rule except
`add_row`**. This applies even to a status query about the emitting chat.
For a chat that only needs to post progress, grant `add_row` and leave that
executor limit off. Check every required rule before expecting an approval.
An executor's CLI grant does not satisfy this limit. A worker with
both read and messaging rights can forward what it reads. Revoking a grant
cannot recall data already sent to a provider or worker.

For example, a custom policy with
`{"mode":"custom","rules":{"read_chat":"ask","write_tickets":"deny"}}`
requests approval for each eligible chat read and prevents ticket changes. If
workspace reads are not enabled on the origin executor, the read is refused
without prompting. A separate Allow does not override a required Deny.

An ordinary fork copies saved policy, never temporary approvals. Delegated
child starts can inherit or narrow the parent's effective rules. Child policy
does not follow later parent edits. Workflow children default to Off. An
explicit Custom policy in a workflow denies unlisted rules unless the author
selects Global for those rules. Unattended turns cannot Ask or use interactive
session grants.

A delegated start that changes the executor, integration, model or provider
route also needs the Change target rule. The built-in direct API integrations
can compare Default to Default under the ordinary rules.

For other cross-integration starts, both Allow and Ask for `change_target`
require fresh interactive confirmation of the exact resolved target on
every start. Choose **Allow once** in a non-legacy interactive script.
Garcon cannot approve these starts silently or save approval for the
session. Deny and unattended starts are refused. Both integrations must
support their selected permission modes, and the child's mode must be no
broader than the parent's.

With `change_target` set to Allow, an unattended wake-up can resume an
already approved mixed-provider child if all other checks pass.

## Approvals

An approval applies to one resolved operation and target. Allow once is bound
to the exact chat, view, owner, request, call and resolved target. An eligible
operation may offer Allow for this session, bounded to the displayed operation
and target on that chat. Delete has no session shortcut. Decisions cannot be
submitted through the CLI, agent messages or provider permission prompts.

Stop, loss of authority, deletion, shutdown or expiry clears a pending
approval without performing its operation. Revocation also prevents disclosure
under a revoked session approval. Temporary grants and pending decisions are
not stored in the transcript and do not survive controller restart.

You can revoke session approvals in **Script permissions**.

The originating chat view shows the validated request as an Execute garcon-script
command with its paired outcome and any child or watch updates. Results are
bounded summaries and never include returned private data, arbitrary exception
messages, operation arguments, effect payloads or secrets. Shared links, exports,
CLI reads, read-window requests and seed summaries redact the source and omit the
originating executor ID; only authenticated interactive browser history, reload
and replay show the source. Malformed, mixed or oversized frames appear only as
a rejected placeholder with the frame error code. A proven policy denial carries
a plain-language cause in the outcome, one of `workspace-disabled`,
`executor-limit`, `turn-profile` or `rule`. User denials, expired approvals,
stale requests and uncertain failures carry no cause. Child and watch updates
are separate secondary entries on the command and never count as another
completion. Stored requests and results are read-only, and reload or import
never runs them again. An **unknown** outcome means a write or delivery may have
happened. Inspect the reported effects before attempting the operation again.

## Forwarded CLI

Open **CLI permissions** for a remote executor in **Settings > Executors**.
The Custom read-only preset leaves writes and workspace-wide reads denied.
A shell running on a remote worker can exercise that account's grants even
when the chat's own scripts are Off. Managed Local uses the controller's
account-private CLI listener and does not have a remote CLI policy.

Remote executor CLI policy applies to the authenticated worker account across
its permitted targets. CLI Global follows CLI defaults, which deny
all operations initially. Full grants ordinary registered operations across
executors. Custom can use independently configured operation groups and
target scope. It defaults to This executor only. Off disables both ordinary
and management access and is the default for a new executor. Management
has a separate opt-in, not included in Full.

An existing saved `allowControllerCli: true` is interpreted as Full. False
or missing is Off. An explicit new policy takes precedence over the legacy
flag. A delegated CLI request cannot change these grants. The controller's
verified private operator CLI is a different authority from a forwarded CLI
request.

## Browser API

Dedicated GET and PUT policy routes live at `/api/v1/script-permissions/workspace`,
`/api/v1/script-permissions/executors/:executorId`, and
`/api/v1/chats/script-permissions` (GET uses `chatId`). PUT requires the policy
revision from the corresponding GET. Chat edits also require the displayed
ownership epoch and transcript view. A null view means no transcript exists.
Editing its policy does not initialize one. A conflict requires a fresh read.
An uncertain write does not publish a new grant.

The workspace snapshot's read-only `scriptPolicyConfigured` field indicates
that overlapping legacy command categories no longer authorize those
commands. Changing a script setting, or explicitly saving with
`configureScriptPolicy: true`, makes that transition permanent, even when
scripts are disabled. A CLI-defaults-only update that echoes the current
script fields and omits that flag does not transition a legacy workspace.

The chat resource provides pending approval and session-grant summaries. Use
`POST /api/v1/chats/script-permissions/decision` and
`POST /api/v1/chats/script-permissions/revoke` for the respective actions. The
`chat-script-permissions-invalidated` event names only the affected chat.
Clients fetch the current snapshot after receiving it.
