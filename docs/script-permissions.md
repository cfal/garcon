# Script And Executor CLI Permissions

Garcon Script permissions govern Garcon operations requested by an agent in a
chat. They are separate from provider tool permissions and from the CLI access
of a worker account. Turning off scripts leaves both grants in place and is not
an OS sandbox.

## Permissions Settings

**Settings > Permissions** is the single page for script permissions, executor
permissions, and remote CLI defaults. A sticky navigation row links the three
sections. Settings search finds rule names, workspace reads, built-in profile
names, CLI defaults, executor management, and executor names. A search result
or an executor row's **Permissions** link opens the page, expands the named
section or row, scrolls the settings content pane to it, and focuses its
heading or control. Manual tab navigation reaches the same sections. The
Executors dialog keeps one **Permissions** link per host.

The page is scoped to the current authenticated server. Reads abort and late
replies are discarded when the server owner or session changes. Each server
tab uses one confirmed workspace snapshot and policy revision for workspace
settings. Remote executor rows keep independent revisions. Workspace writes
share one serialized mutation queue, and each write starts from the latest
confirmed snapshot.

## Script permissions

The **Script permissions** section holds the master controls and the workspace
default profiles. **Allow agent commands** is the workspace master switch.
**Allow garcon-script** enables Python script blocks. Python scripts require
both. The master switch always applies. The page lists hosts that block
workspace reads and separately reports hosts with unknown policies. Each listed
host links to its executor row. Chat workspace-read rules link to the chat's
originating executor, and rules on the page link to a blocked host.

### Master, legacy, and first configuration

The legacy agent command category switches remain during the transition. The
six switches (chat ID auto-discovery, send message, start agent, child lifecycle
commands, scheduling, and ticket commands) appear under **Allow agent commands**
only while agent commands are enabled and workspace script policy is
unconfigured. Disabled categories supply Deny entries to the legacy workspace
defaults. An explicit chat policy takes precedence.

The confirmed `scriptPolicyConfigured` flag, the master state, and the editor
policy revision are authoritative. A first-apply warning appears before a
change that completes script setup. Enabling scripts, installing workspace
defaults, or changing the Local **Script workspace reads** switch completes
setup permanently. A Local workspace-reads change completes setup on its own.
After setup, the legacy category switches no longer appear or authorize
commands, even when scripts stay off. Profile-only edits and CLI-defaults-only
saves never complete setup. A CLI-defaults-only save echoes the current script
fields unchanged and omits `configureScriptPolicy`.

Controls stay visible while a workspace write is pending and are serialized
with it. After a change, the browser refreshes the authoritative feature and
policy snapshots. A conflict keeps the draft and requires review of the latest
settings before another save.

### Workspace default and profiles

The **Workspace default** summary shows the applied rules. A unique profile
match appears as `<name> (applied copy)`, multiple matches list the matching
profile names, and **Custom** appears when the applied rules match no profile.
An exact match describes current rules only. **View rules** shows all 29 applied
rules.

The server generates four immutable built-in profiles in table order. The
browser localizes their names by ID. Profile names label agent permissions and
never describe human access roles.

| Rule keys | Read-only | User | Delegator | Admin |
| --- | --- | --- | --- | --- |
| `chat_id`, `list_children`, `read_tickets` | Allow | Allow | Allow | Allow |
| `persist`, `add_row`, `reply_parent`, `send_message` | Deny | Allow | Allow | Allow |
| `start_chat`, `resume_chat`, `stop_chat`, `watch_turns` | Deny | Ask | Allow | Allow |
| `schedule`, `write_tickets`, `read_chat_details` | Deny | Ask | Ask | Allow |
| `retire_child`, `copy_history`, `change_target`, `delete_chat`, `add_row_other`, `manage_chats`, `manage_schedules`, `export_chat`, `fork_chat` | Deny | Deny | Ask | Allow |
| `list_chats`, `search_transcripts`, `read_chat`, `chat_status`, `discover_agents`, `read_schedules` | Ask | Ask | Ask | Allow |

No profile lifts a hard constraint. Workspace master controls, scripts enabled,
executor limits, child ceilings, and turn restrictions still apply.

Profiles are templates. **New profile** starts from the displayed complete
rules. **Duplicate** creates a profile with a new ID. **Save profile** edits
only that template. Built-in profiles are fixed and can only be duplicated.
Custom profiles use lowercase UUID IDs generated in the browser and kept across
edits. Names are trimmed, contain 1 to 64 UTF-8 bytes, have no control
characters, compare by trimmed lowercase, and reserve the built-in names. A
workspace holds at most 32 custom profiles.

Every profile contains all 29 rule keys with `allow`, `ask`, or `deny` values.
Requests reject missing or unknown keys, unsupported Ask on `chat_id`,
`persist`, and `list_children`, inherit tokens, invalid values, reserved IDs,
and duplicate IDs or names. Malformed requests return HTTP 400 with
`VALIDATION_FAILED` and do not echo submitted values. Invalid stored
`scriptPermissionProfiles` fail the settings load closed and leave the file
untouched. A failed reload keeps the last confirmed policy.

Only custom profiles are stored, under `scriptPermissionProfiles` in
`project-settings.json`, and the field is omitted when the list is empty.
Profile changes advance the remote settings version after durable confirmation
and refresh settings readers. They leave applied workspace defaults, chat
policies, `scriptPolicyConfigured`, and the script authority generation
unchanged. Generic settings saves preserve grants and profiles.

### Copying a profile

Selecting a profile in a chat or in the workspace editor previews its rules.
Nothing changes until you save or apply.

**Set as workspace default** requires saved profile values. Its confirmation
dialog lists additions and restrictions, affected Global chats and inheriting
Custom chats, automation implications, and the remaining limits. It shows a
first-apply warning when setup is incomplete. A separate **Save workspace
default** writes a complete `scriptDefaults` map. Existing sparse defaults stay
untouched until you apply a profile. Applying a profile is a script-defaults
save, so it completes script setup.

**Apply profile** in a chat stages a **Custom** copy with concrete values for
every unlocked rule, including values that equal the current defaults. The
preview lists the diff and the count of skipped locked rules. It compares what
the old and new policies would allow if temporary restrictions lifted. For
example, changing from Off to Custom can make a skipped read inherit Allow
from the workspace. The executor limit still denies that read while in force.
Any wider grant requires confirmation before **Apply profile** is enabled. Locked
rules keep their override or inheritance. The partial copy warning lists
skipped rules even after a cap lifts. Unlocking a rule leaves its profile
value unapplied, so its saved override or live workspace default can take
effect. Editing a skipped rule removes it from the list. Cancel and Escape
never write.

Editing or deleting a profile cannot change applied workspace defaults or chat
policies. Applied copies keep their concrete values. Changing the workspace
default later affects Global chats, Bypass chats, and Custom rules that inherit
the workspace value.

## Chat Policy

Open **Script permissions** next to the provider permission control in a saved
chat. The Garcon mark is separate from the provider shield. The button remains
available when the chat's saved mode is Off.

The dialog previews the effective rules. Only Save changes the chat policy.
Cancel and Escape discard the draft. A failed save keeps the draft open and
preserves its edits.

While a draft is open, a change to workspace defaults, executor limits, turn
restrictions, or the chat's saved policy makes the draft stale. The editor stays
disabled and a review lists the refreshed defaults, limits, and saved chat
changes. Rules changed in both the draft and the refreshed chat require a choice
between the draft setting and the refreshed setting before the draft can be
retained. In Custom mode, untouched rules take the refreshed override or
inheritance even when locked. If a newly locked rule conflicts with an edit,
the review shows the lock reason and requires a choice. Other modes ignore
hidden Custom edits. Retaining a widening draft requires fresh confirmation
even when a cap currently blocks the wider permission. Earlier
confirmations are not reused. Retaining updates the draft to the latest
revision without writing. Save sends the retained draft, Cancel discards it, and
a chat, view, or ownership change discards the draft.

| Mode | Effective rules |
| --- | --- |
| Global (**Follow workspace**) | Follow live workspace defaults. This is the initial policy for ordinary chats. |
| Bypass (**Auto-allow Ask (Advanced)**) | Derive from workspace rules and treat an Ask as Allow. Deny stays Deny. |
| Custom | Override selected rules. Unspecified rules follow Global. Each rule can explicitly inherit the workspace value. |
| Off | Do not run ordinary scripts. |

Global is the live workspace default selection. Bypass derives from the same
workspace rules and converts Ask to Allow while keeping Deny. Custom stores
explicit overrides and can inherit individual keys. A Custom rule can override
a workspace default Deny. The chat dialog also lists built-in and custom
profiles. Selecting one previews the change for this chat. Applying it stages a
Custom copy as described above.

The workspace master switch, scripts enabled, the originating executor's
workspace-read limit, child ceilings, and unattended or emit-only turn
restrictions remain authoritative over chat rules. Unattended turns deny
interactive-only rules and any rule set to Ask. Emit-only turns deny every
script rule. A hard constraint cannot be overridden by a chat rule.

## Script rules and defaults

The workspace master switch and executor limits always apply. Enable
**Allow garcon-script** in **Settings > Permissions** for
[Python blocks](garcon-script.md). The table shows initial rule values once
enabled, before a workspace default profile is applied. Only `chat_id`,
`persist` and `list_children` lack Ask support. Selecting a
[script preamble](garcon-script-preambles.md) grants no additional authority.
Unattended delegation needs effective Allow for every required operation,
including `retire_child` when a watch requests archival. See the
[API reference](garcon-script-reference.md) for arguments and results.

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

Enable **Script workspace reads** on the Local row and on each remote executor
row for the three workspace queries and every interactive-only rule except
`add_row`. The workspace-read rules are
`list_chats`, `search_transcripts`, `read_chat`, `read_chat_details`,
`add_row_other`, `chat_status`, `discover_agents`, `manage_chats`,
`read_schedules`, `manage_schedules`, `export_chat`, and `fork_chat`. This
applies even to a status query about the emitting chat. For a chat that only
needs to post progress, grant `add_row` and leave that executor limit off.
Check every required rule before expecting an approval. An executor's CLI grant
does not satisfy this limit. A worker with both read and messaging rights can
forward what it reads. Revoking a grant cannot recall data already sent to a
provider or worker.

For example, a custom policy with
`{"mode":"custom","rules":{"read_chat":"ask","write_tickets":"deny"}}`
requests approval for each eligible chat read and prevents ticket changes. If
workspace reads are not enabled on the origin executor, the read is refused
without prompting. A separate Allow cannot override a required Deny.

An ordinary fork copies saved policy, never temporary approvals. Delegated
child starts can inherit or narrow the parent's effective rules. A child policy
that widens the parent's effective rules is refused, comparing both unattended
and interactive profiles and each executor's workspace-read limit. Child policy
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
originating executor ID. Only authenticated interactive browser history, reload
and replay show the source. Malformed, mixed or oversized frames appear only as
a rejected placeholder with the frame error code. A proven policy denial carries
a plain-language cause in the outcome, one of `workspace-disabled`,
`executor-limit`, `turn-profile` or `rule`. User denials, expired approvals,
stale requests and uncertain failures carry no cause. Child and watch updates
are separate secondary entries on the command and never count as another
completion. Stored requests and results are read-only, and reload or import
never runs them again. An **unknown** outcome means a write or delivery may have
happened. Inspect the reported effects before attempting the operation again.

## Executor permissions

The **Executor permissions** section lists Local first, then every configured
remote executor, including offline and disabled hosts. The table columns are
Executor, Status, Script workspace reads, CLI access, and Management. Remote
policy reads are bounded to four in flight. Readiness, loading, and unavailable
errors are tracked per row. An unknown policy shows as unknown and never becomes
Off. The Local row shows **Private** CLI access and **Not available** for
management. Its **Script workspace reads** switch uses the workspace policy and
never calls the remote executor route.

A remote row expands into an editor for its script workspace-reads limit, CLI
access mode, target scope, rules, and management switch. Saving sends the
captured remote executor ID with its `policyRevision`, `scriptLimits`,
`cliPermissions`, and `allowExecutorManagement` in one PUT. Unedited fields
keep their saved values. Rules and scope are sent only for Custom mode. A
conflict refreshes the row once, shows the updated policy, and requires
**Accept updated policy** before another save. A failed refresh requires
**Reload policy**. An uncertain save is never replayed and requires reload
before saving again. Row state is fenced against executor replacement and
deletion.

When a CLI edit depends on workspace defaults, the editor sends the rules
and scope it used for the review. If another session changed those defaults,
review the refreshed policy and confirm any wider access before saving again.
Switching CLI access off and changing only workspace reads remain independent
of the defaults. Global and inherited Custom rules continue to follow future
changes to **Remote CLI defaults**.

### CLI access modes

| Mode | Effective CLI access |
| --- | --- |
| Off | Disable ordinary and management CLI operations. This is the default for a new executor. Script workspace reads stay independent. |
| Global | Follow the rules and scope in **Remote CLI defaults**. |
| Full | Allow all ordinary registered operations across all executors. Management remains a separate switch. |
| Custom | Set each rule to Global, Allow, or Deny. Defaults to this executor only. Ask is unavailable. |

**Allow executor management via CLI** is a separate switch that defaults off.
Effective management requires the switch and a mode other than Off. Off keeps
the stored management preference visible. That preference becomes active again
when CLI access returns, and saving that change requires widening confirmation.
Full grants ordinary operations across executors and leaves management
separate. Local has no management switch.

Saving a widening change requires confirmation. The confirmation lists widened
rules, broader scope, newly effective management, and workspace reads. It
explains that CLI access runs as the worker OS account and can be used by shell
processes while chat scripts are Off. The Custom read-only preset allows chat
metadata, transcripts, ticket reads, and schedule reads. It denies writes,
execution, control, provider permission answers, maintenance, and workspace-wide
reads, and sets scope to this executor only.

### Remote CLI defaults

The **Remote CLI defaults** section sets the rules and scope used by Global
executors and inherited Custom rules. Its scope is **This executor only** or
**All executors**. The eleven rules cover chat metadata, transcripts, workspace
reads, execution, control, provider permission answers, ticket reads and writes,
schedule reads and writes, and maintenance. Saving a change that widens access
for executors using these defaults shows a widening warning. Sparse defaults
stay sparse, and edits reverted to the saved value are dropped. A stale draft
keeps its edits and warning. Saving requires the latest confirmed base, and a
conflict requires review.

### Workspace CLI scope and authority

Remote CLI policy applies to the authenticated worker OS account across its
permitted targets. A shell on that worker can use the grants even when the
chat's own scripts are Off. Scope **All executors** allows operations on other
executors. **This executor only** limits operations to the authenticated origin.
Cross-executor pages require both all-executor scope and the Workspace-wide
reads rule. Legacy unscoped transcript and schedule collections have the same
requirement. Existing-chat operations check the current executor binding
against the authenticated origin, including fork sources, parents, and handoff
destinations. A nested operation needs its own grant even when its enclosing
HTTP operation is allowlisted. An unavailable or unconfirmed policy denies and
never falls back to Local or a previous grant.

Renaming, pinning, archiving, tag updates and recovery, and changing delegation
parents require both chat metadata and maintenance. The current parent and any
new parent must also be in scope when changing a relationship.

An existing saved `allowControllerCli: true` is interpreted as Full. False or
missing is Off. An explicit saved policy takes precedence over the legacy flag.
Once an explicit policy is saved, executor updates through the legacy grant
fields are refused with `SCRIPT_POLICY_CHANGED` and must use the browser policy
editor. A delegated CLI request cannot change these grants. Grant changes
neither require idleness nor replace the connector or stop PTYs and agents.
They invalidate the old authorization lease and cancel bridge waits best
effort. Already accepted work is not rolled back. Provider credentials already
disclosed to a worker cannot be recalled by revoking a grant.

The controller's verified private operator CLI is a different authority from a
forwarded CLI request. The web listener cannot acquire Local CLI authority.
CLI forwarding grants no script permissions and exposes no evaluator endpoint.
No script-permission route is forwarded through the executor CLI.

## Browser API

All script-permission routes require an authenticated browser principal. Other
callers receive HTTP 403 `SCRIPT_BROWSER_REQUIRED`. Policy request bodies are
limited to 8 KiB and use strict JSON parsing. Malformed input returns HTTP 400
`VALIDATION_FAILED` without echoing submitted values. A stale revision returns
HTTP 409 `SCRIPT_POLICY_CHANGED` without writing. An unavailable policy returns
HTTP 503 `SCRIPT_POLICY_UNAVAILABLE`. Mutations run under the workspace write
fence.

Dedicated GET and PUT policy routes are available at the following paths.

- `GET` and `PUT /api/v1/script-permissions/workspace` return and update the
  workspace policy. GET returns the editor projection with `builtInProfiles`,
  `profiles`, `resolvedScriptDefaults`, and the workspace snapshot fields. PUT
  accepts `policyRevision`, `scriptsEnabled`, `scriptDefaults`,
  `localScriptLimits`, `cliDefaults`, and optional `configureScriptPolicy`.
- `PUT /api/v1/script-permissions/workspace/profile` changes one custom
  profile. The body is `{policyRevision, change}`. A `change` is
  `{kind: "create", profile}`, `{kind: "update", profile}`, or
  `{kind: "delete", id}`. Create requires an absent ID and name. Update and
  delete require an existing custom profile. The response is the refreshed
  workspace snapshot. This route is browser-only and has no executor CLI
  forwarding.
- `GET` and `PUT /api/v1/script-permissions/executors/:executorId` read and
  update one remote executor's script limits, CLI permissions, and management
  switch. For a CLI policy change that keeps access enabled or turns it on,
  include `reviewedCliDefaults` if either the old or new policy inherits
  defaults. The value has the same shape as `cliDefaults` on the workspace
  policy. The controller compares the scope and every rule, treating an
  omitted rule as Deny. A missing or outdated required value returns HTTP 409
  `SCRIPT_POLICY_CHANGED`. A successful PUT returns the executor policy and
  effective access at the time of the write. Later workspace changes still
  apply to inherited rules. The Local ID is rejected with HTTP 400.
- `GET /api/v1/chats/script-permissions?chatId=...` and PUT on the same path
  read and update a chat policy. PUT requires `chatId`, `transcriptViewId`,
  `agentOwnershipEpoch`, `policyRevision`, and `scriptPermissions`. A null view
  means no transcript exists. Editing its policy does not initialize one.

The chat `policyRevision` is an opaque token built from the editor epoch, the
workspace authority generation, the executor generation, and the chat
revision. The chat revision is the final decimal segment. Changes to workspace
script authority, the executor script policy, or the chat invalidate it. The
token omits the ephemeral instance ID. A stale chat revision disables saving
until the draft is reviewed against the refreshed defaults, limits, and saved
chat policy. Retaining applies reviewed edits to the refreshed policy and
requires fresh widening confirmation. Only Save writes the changes.
The workspace `policyRevision` is the remote settings version and advances on
workspace policy, feature, and profile changes.

The workspace snapshot's read-only `scriptPolicyConfigured` field indicates
that overlapping legacy command categories no longer authorize those commands.
Changing a script setting, applying a profile to the workspace default, or
explicitly saving with `configureScriptPolicy: true` makes that transition
permanent, even when scripts are disabled. A CLI-defaults-only update that
echoes the current script fields and omits that flag does not transition a
legacy workspace.

The chat resource provides pending approval and session-grant summaries. Use
`POST /api/v1/chats/script-permissions/decision` and
`POST /api/v1/chats/script-permissions/revoke` for the respective actions. The
`chat-script-permissions-invalidated` event names only the affected chat.
Clients fetch the current snapshot after receiving it.
