# Script And Executor CLI Permissions

Garcon Script permissions govern Garcon operations requested by an agent in a
chat. They are separate from provider tool permissions and from the CLI access
of a worker account. Turning off scripts does not revoke either of those grants
and is not an OS sandbox.

## Chat Policy

| Mode | Effective rules |
| --- | --- |
| Global | Follow workspace defaults. This is the initial policy for ordinary chats. |
| Bypass | Treat a workspace Ask as Allow. Deny stays Deny. |
| Custom | Override selected rules. Unspecified rules follow Global. |
| Off | Do not run ordinary scripts. |

The workspace master switch and executor limits always apply. Workspace chat
listing, transcript search and transcript reads default to Deny. They also
require the originating executor's **Allow workspace reads** limit, including
on Local. An executor's CLI grant does not satisfy this limit. A worker with
both read and messaging rights can forward what it reads. Revoking a grant
cannot recall data already sent to a provider or worker.

For example, a custom policy with
`{"mode":"custom","rules":{"read_chat":"ask","write_tickets":"deny"}}`
requests approval for each eligible chat read and prevents ticket changes. If
workspace reads are not enabled on the origin executor, the read is refused
without prompting. A separate Allow does not override a required Deny.

An ordinary fork copies saved policy, never temporary approvals. Delegated
child starts can inherit or narrow the parent's effective rules. Child policy
does not follow later parent edits. Workflow children default to Off; an
explicit Custom policy in a workflow denies unlisted rules unless the author
selects Global for those rules. Unattended turns cannot Ask or use interactive
session grants.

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

## Forwarded CLI

Remote executor CLI policy applies to the authenticated worker account, not
the chat a CLI request names. CLI Global follows CLI defaults, which deny
all operations initially. Full grants ordinary registered operations across
executors. Custom can use independently configured operation groups and
target scope; it defaults to This executor only. Off disables both ordinary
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
revision from the corresponding GET; chat edits also require the displayed
ownership epoch and transcript view. A null view means no transcript exists;
editing its policy does not initialize one. A conflict requires a fresh read.
An uncertain write does not publish a new grant.

The chat resource provides pending approval and session-grant summaries. Use
`POST /api/v1/chats/script-permissions/decision` and
`POST /api/v1/chats/script-permissions/revoke` for the respective actions. The
`chat-script-permissions-invalidated` event names only the affected chat;
clients fetch the current snapshot after receiving it.
