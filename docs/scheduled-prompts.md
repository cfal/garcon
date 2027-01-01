# Scheduled prompts

Scheduled prompts are enabled by default. Open **More actions → Scheduled prompts** and use the switch on the right of a prompt to pause or resume its automatic runs. Paused prompts retain their configuration, position, and run history, and show **Paused** instead of a next-run countdown.

Pausing prevents future dispatches. A run already claimed, started, or queued continues normally. Pauses persist across controller restarts and apply equally to Local and remote executor targets. The switch remains available when a target executor is offline.

When a recurring prompt resumes, its next run uses the first future slot on its original cadence. Occurrences during the pause are skipped without catch-up dispatches or missed-run log entries. An overdue paused one-off needs a future run time before enabling; an expired recurring prompt needs an updated end date. Editing a paused prompt keeps it paused.

The controller owns enablement in `scheduled-prompts.json`. Records without an `enabled` field load as enabled. `PUT /api/v1/scheduled-prompts/enabled` accepts `{ expectedRevision, id, enabled }` and returns the existing mutation snapshot envelope. Revision conflicts require refresh; the browser retains the saved switch value until persistence succeeds. The same handlers serve browser, direct CLI, and authorized executor-gateway requests.

Prompts can contain up to 256,000 UTF-16 code units, both before and after
variable expansion. For inline `<garcon-schedule>` commands, the complete XML
command and the saved action must each fit this limit, including their tags
and escaped text.

## Row Actions

The row menu supports **Move to top**, **Move to bottom**, and **Open in new chat**.
Opening prepares an editable prompt without running or changing the schedule.
Runtime variables expand once using the prospective new chat ID and controller
time, shared with prompt expansion; subsequent edits are sent as ordinary text.
Retained unsent text keeps its prospective chat ID across closing and reloading.
An ordinary New Chat reopen restores that text and ID, not the copied startup
settings; the form uses its normal defaults and recents.
Clearing all prompt content releases the ID for a new prompt. Start blocks an
ID already known to this tab, preserving the text instead of changing the
rendered ID. This is best-effort protection: simultaneous starts of the same
retained draft across tabs are not coordinated. The server rejects duplicate
IDs, but the losing tab's unsent edits may not be retained.
Saved new-chat execution settings and prompt or script choices are copied. Existing-chat
tasks copy the current execution settings, without history, and use New Chat's
default prompts and scripts. Missing or stale literal targets cannot be copied. Explicit
unavailable executors or mismatched model routing remain selected and cannot
start until explicitly repaired.
Task names and scheduled custom titles are not applied to manual chats.

`POST /api/v1/scheduled-prompts/render` accepts `{ chatId, prompt }` and returns
`{ success: true, chatId, expandedText }`. This authenticated, read-only browser
helper does not reconcile schedules, register IDs, or contact executors. Like
`/in` and `/reorder`, it is not part of the CLI forwarding allowlist. Existing
HTTP, CLI, and executor-link contracts are unchanged; no migration is required.

## CLI Management

`garcon-cli schedule` supports list, show, history, create, update, enable,
disable, and delete. Creation and single-definition replacement accept JSON;
edits, toggles, and deletion require an explicit collection revision. See the
[CLI guide](cli.md#scheduled-prompts) for complete definitions and examples.
New-chat definitions require an explicit executor and a ready target at save
time. Reads and enable/disable/delete remain available while a target is offline.

Definitions persist, but run history is only the latest 200 workspace-wide
dispatch outcomes in the current controller process. Queued inputs are also
process-local. A saved or queued occurrence is not proof of eventual execution.
Unknown mutation outcomes must be inspected before retrying; the CLI never
automatically resubmits. In-band `<garcon-schedule>` remains current-chat creation
only, while the CLI manages schedules across the workspace.

## Workflow Schedules

Published workflow schedules share the same collection and revision checks. A
browser operator can move one to a newer save of the same workflow through
`POST /api/v1/scheduled-prompts/workflows/update-preview` and
`PUT /api/v1/scheduled-prompts/workflows`. Preview accepts
`{ id, expectedRevision, expectedWorkflowRevision, config }`. Update accepts
the same fields plus `configDigest`. Both routes are browser-only and are not
forwarded through the executor CLI gateway. The schedule ID, definition, name,
enabled state, cadence, end, outstanding anchor and remaining firing allowance
stay locked. Inputs, budget and execution target may change and require fresh
preview and approval against the selected save and current authority. The
schedule and its matching grant persist together without deleting or recreating
the schedule. A pending or in-flight firing, shutdown or changed slot, quota,
generation, grant or reviewed save refuses the update. CLI create and update
cannot write a published workflow target. See the
[workflow engine guide](workflow-engine.md#saved-workflow-schedules) for review
and recovery behavior.

## Literal Chat Targets

Existing-chat schedules for Shell, including Notes, capture the saved agent,
ownership epoch, and mode at creation. The same guard applies to Settings, API,
and composer `/in` creation. When the agent catalog is unavailable, creation
conservatively captures the selection too. Known conversational targets retain
their current-selection behavior.

Dispatch checks the capture under the chat's mutation lock before admitting
input. A changed owner or mode fails with a run-log entry, without sending or
queueing the payload. An unguarded older schedule cannot dispatch to a literal
agent. Captures survive restarts and edits to the same target; recreate the
schedule to intentionally target a different mode. This prevents delayed Notes
text from becoming executable shell input.

Editing an older unguarded schedule captures the current selection, just as
creating a new schedule does.

`POST /api/v1/scheduled-prompts/in` accepts optional `expectedSelection` with
`agentId`, nullable `agentOwnershipEpoch`, and nullable `model`. The composer
sends its displayed literal selection; a stale selection is rejected before
saving. Existing-chat schedule targets retain the same optional typed field.
The CLI forwards these guards through the general creation/update routes;
the browser-only `/in` convenience route is not forwarded.

`/in` remains a one-off, busy-skip operation, using the current confirmed cwd
when it fires. A paused queue also skips it. Template substitution still applies,
but literal payloads keep their whitespace and slash-leading text. Scheduled
payloads never run composer app commands. See [Shell app commands](shell.md#app-commands).
