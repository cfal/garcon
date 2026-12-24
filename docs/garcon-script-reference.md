# Garcon Script interactive API

[Writing a block](garcon-script.md) · [Rule matrix](script-permissions.md#presets) · [Complete Python types](garcon_script.pyi)

The 49 interactive functions accept required arguments by position or name.
For example, `start_chat("Review this", notify=True)` and
`start_chat(prompt="Review this", notify=True)` request the same operation.
In the signatures below, `*` marks the start of keyword-only parameters.
A trailing `?` marks optional parameters and result fields. Some choices
require other keywords, as described under each function.

Omit unused arguments. Passing `None`, a positional options dictionary (even
`{}`), an unknown keyword or the same argument twice fails. To forward
computed keywords to an interactive function, unpack a string-keyed dictionary
with `**`. The same argument rules apply. Structured values such as
`script_permissions` and a ticket `patch` remain dictionaries.

An optional `chat_id` defaults to the emitting chat. Use verified string IDs.
Offsets start at zero and page limits are 1–100 unless specified. Check for
optional result keys before indexing them.

The static [preamble declaration](garcon-script-preambles.md#declare-the-interface)
and installed exports are separate from the 49 runtime functions.

Garcon supplies `args: dict[str, Value]` (empty in ordinary blocks) and,
only with permission, `persist: dict[str, Value]`. Values can be strings,
booleans, signed 64-bit integers, finite floats, lists or string-keyed
dictionaries of these values.

An assistant message carries one complete block on its own lines outside
Markdown fences. The block must be the last thing in the assistant's response,
with no tool call after it. Some providers condense text written before a tool
call, and a block inside that text never reaches Garcon. Keep legacy commands
out of that response. Condensed progress updates never run commands.

Each function needs its rule to be Allow or Ask on the executor where the
chat runs. Set the rules under **Settings > Server > Executors**. A rule that
targets another chat or executor also needs that target inside the executor's
Script scope. An unattended turn cannot Ask. See
[Script permissions](script-permissions.md).

## Notes and messages

`add_row(body, *, chat_id?, type?, color?, title?, markdown?, collapsible?, ref?)`
appends a visible transcript row without sending a prompt. It returns
`{chat_id, transcript_view_id, ordinal, duplicate}`. Use a nonblank body and
a single-line title of at most 120 Unicode code points.
Defaults are `notice`, plain text and expanded.
Choose `info` or `error` for other standard styles. For custom accents,
supply one six-digit hex color or a comma-separated light,dark pair.
The leading hash is optional. With color, omit type or use `custom`.

```python
return add_row("Review complete", color="#315e90,#91c3ff", ref="review-7")
```

A row reference identifies a note for the source and target chats.
An identical repeat can return `duplicate=True`. Changed content with the
same reference can fail with `IDEMPOTENCY_CONFLICT`. Row, child and watch refs
use 1–64 ASCII letters, digits, dots, underscores or hyphens, starting with
a letter or digit.

`send_message(recipients, body, *, hide_sender?)` takes another chat ID or
a list of 1–16 distinct IDs. The body limit is 60 KiB of UTF-8 text.
Sender information is shown by default.
Returns a list of `{chat_id, status}` in recipient order. Check each
`delivered` or `queued` receipt separately from any eventual reply.

## Find and manage chats

- `chat_id()` returns the emitting chat ID.
- `list_children(*, limit?, offset?)` lists direct children.
  Child items can also include the launch reference `ref` and initial
  `turn_id`. Use these to reconcile a start after a lost receipt.
  `list_chats(*, filter?, limit?, offset?)` lists workspace chats, for example
  with `list_chats(filter="title:review")`. Both default to 50 and return
  `{items, page}`. Items contain `chat_id, executor_id, title, agent_id,
  processing_phase?`. Page fields are `offset, limit, total, has_more, next_offset?`.
- `chat_status(*, chat_id?)` returns `{chat_id, executor_id, agent_id, phase,
  active_turn_id?, queue_count, queue_paused}`. Phase is `idle`, `running`,
  `stopping` or `reconnecting`.
- `rename_chat(title, *, chat_id?)` needs a nonblank title of at most 4,096 UTF-8
  bytes after trimming.
  `set_chat_tags(tags, *, chat_id?)` replaces all tags with a list of strings.
  Each tag must normalize to a nonempty slug. Use `[]` to clear all tags.
- `archive_chat(*, chat_id?)`, `unarchive_chat(*, chat_id?)`,
  `pin_chat(*, chat_id?)` and `unpin_chat(*, chat_id?)` change chat metadata.
  All six metadata operations return `{chat_id, success}`.

## Search and read

`search_transcripts(query, *, filter?, sort?, offset?, limit?, snippet_limit?)`
defaults to `relevance`, 20 chats and 3 snippets per chat. Other sorts are
`activity` and `created`. Maximum offset is 9,999. Use 1–3 snippets.
The result contains `query, results, page, index, removed_stale_result_count`.
Check index coverage and truncation before drawing conclusions from missing
hits. Each hit has `chat_id, transcript_view_id, score, matched_message_count,
snippets`. Snippets supply `ordinal, role, timestamp?, text`.

`read_chat(chat_id, *, limit?, ordinal?, before?, after?, transcript_view_id?, include?)`
returns `{chat_id, transcript_view_id, messages, truncated}`. Each entry
contains `ordinal` and a typed `message`. Fields inside `message` retain
their original wire casing. Read the latest 20 rows by default
or set `limit`. For a positive ordinal, omit `limit` and optionally request
0–100 rows on either side with `before` and `after` (both default to zero).
Pass the hit's view to reject stale ordinals.

```python
page = search_transcripts("review", limit=1, snippet_limit=1)
for hit in page["results"]:
    for snippet in hit["snippets"]:
        return read_chat(
            hit["chat_id"],
            transcript_view_id=hit["transcript_view_id"],
            ordinal=snippet["ordinal"],
            before=2,
            after=2,
            include=["tool-calls", "tool-results"],
        )
return page["index"]
```

The default window shows conversation, including condensed progress updates.
Optional categories are `tool-calls`, `tool-results`, `reasoning`,
`permissions`, `diagnostics` and `handoffs`.
For `include`, `tools` expands to both tool categories. Any nonempty list
requires both `read_chat` and `read_chat_details`.

## Documents and forks

- `export_chat(*, chat_id?, format?, exclude?, cursor?, limit_bytes?)` renders
  `markdown` (default) or `xml`. Exclusions default to empty. List distinct
  category names from above, spelling out both tool categories.
- `export_handoff(*, chat_id?, context_window_size?, cursor?, limit_bytes?)` renders
  handoff text for a context window of 1,024–10,000,000 tokens (default 500,000).

Both return `{chat_id, document, total_bytes, next_cursor?}`. Each document
fragment uses up to `limit_bytes` UTF-8 bytes (4–10,000, default 10,000).
Pass `next_cursor` unchanged as `cursor` with the same target and rendering
options until absent. The cursor retains the original transcript watermark,
so later appends stay outside the document across turns. If the view or
document changes and continuation fails, discard partial output and restart.

`fork_chat(chat_id, *, allow_handoff_fork?)` requires an explicit source and
returns the new `{chat_id}`. Set `allow_handoff_fork` to True only when a
handoff fallback is acceptable. Both `fork_chat` and `copy_history` must pass.

## Discover and delegate

`list_agents(*, limit?, offset?)` and
`list_models(agent_id, *, provider_id?, endpoint_id?, limit?, offset?)`
query the originating executor. Both return `{executor_id, items, next_offset?}`
with up to 25 items by default. Agent items contain `agent_id, label`.
Model items contain `model, label, provider_id?, endpoint_id?`.

- `start_chat(prompt, *, title?, copy_history?, agent_id?, executor_id?, provider_id?, model?, reasoning_effort?, permission_mode?, script_permissions?, preambles?, notify?, ref?)`
  starts a direct child with inherited settings by default. A single-line
  title can contain up to 120 Unicode code points. Start and resume prompts
  accept up to 48 KiB of UTF-8 text. Supply `model`
  when selecting an agent or provider. The `start_chat` rule alone decides
  whether a child may use another agent, model, effort, permission mode,
  provider or executor. Check the [delegation rules](script-permissions.md#delegation)
  before selecting a different integration.
  Supply ordered [preamble IDs and groups](garcon-script-preambles.md#select-and-share-roles)
  in `preambles` (default `[]`) for the first input.
  Child [permissions](script-permissions.md#launch-restrictions) may narrow
  authority. `script_permissions` takes `{"mode": "off"}` or
  `{"mode": "custom", "rules": {...}}` with Allow, Ask or Deny values.
  By default, the child starts with a fresh conversation. Set `copy_history=True`
  to copy the parent's conversation through the request that starts the child.
  This requires the `copy_history` rule. The snapshot excludes display-only
  rows such as `add_row()`. Later messages stay in their respective chats.
  The child starts work on `prompt` immediately. Use `fork_chat` to copy an
  explicit source chat and leave the new chat idle.
- `resume_chat(chat_id, prompt, *, notify?, ref?, allow_steer?)` requests another turn
  in a direct child. Start and resume return `{chat_id, turn_id}` on admission.
  With `allow_steer=True` (default False), resume also returns `delivery`
  as `started` or `steered`. Steering requires an eligible active turn.
  Do not assume a refused message was queued.
  Set `notify` to True for a separate `garcon-child-result`. Match request
  view, ordinal, call index, child and turn IDs. Garcon waits up to one hour
  for the child turn and then reports `result-unavailable`. A missing
  notification leaves completion uncertain.
- `stop_chat(chat_id)` stops work in a direct child and keeps the chat.
- `delete_chat(chat_id)` deletes a direct child, its transcript and queued
  work. Use it only on explicit instruction. It requires only the
  `delete_chat` rule and offers no session grant.

Stop and delete accept only the child ID and return only `{chat_id}`.

## Child turn results

- `reply_parent(body, *, type?, color?, title?, collapsible?)` sends a nonblank
  message to the current parent. Garcon derives both identities.
  Both chats must be unarchived and the child's launch binding must still
  match its parent. Fork lineage alone is insufficient.
  The receipt contains `{turn_id, delivery}` with delivery set to `started`
  or `steered`. Admission alone does not establish completion.
  Without options the report is a plain message that starts with
  `Reply from child chat <id>:`. `type`, `color` and `title` take the same
  values as `add_row` and style the whole message the way the CLI does,
  with `notice` as the default type. `collapsible=True` alone sends it
  collapsed without a style.

  ```python
  return reply_parent("Review complete", type="info", title="Review", collapsible=True)
  ```

- `watch_turns(turns, *, ref?, archive?, type?, color?, title?, collapsible?)`
  takes 1–16 distinct direct-child turn receipts and returns `{watch_id}`.
  The receipt confirms registration only. Collection runs outside the block.
  End the turn when independent work runs out and never sleep or poll to
  wait. Omit `ref` if unused. An empty string is invalid. The later
  aggregate contains `{watch_id, turns}` plus `ref` only when supplied. Each
  entry follows the `get_turn` shape in request order and adds `title`, the
  child's chat name when it has one, clipped to 120 characters. It carries
  the turn's complete final text. When the texts together exceed one script
  result (64 KiB), each gets the same share and `next_offset` says where to
  continue with `get_turn`. A text that could not be read in full is marked
  `best_effort` and keeps `next_offset`. Keep the IDs for
  recovery if delivery fails or the controller restarts. A watch waits up to
  one hour. After each turn ends, the watch waits up to 30 seconds for the
  child to have no queued or running script before delivering or archiving.
  Only the still-active, eligible originating run is steered once with the
  rendered aggregate. Otherwise, or after definitive non-delivery, Garcon
  queues one guarded follow-up. An uncertain submission is not retried
  automatically.
  With any of `type`, `color`, `title` or `collapsible`, Garcon also adds
  one Markdown row to the watching chat, styled like `add_row`. The row
  shows the text of the notice. One turn shows its text. Several get one
  `## <child title or chat ID>` section each, and a turn that did not
  complete says so. Without these options there is no row.
  With `archive` enabled (default False), the watch also requires
  `retire_child`. Only the latest settled turn of an idle child qualifies.
  The texts are read before the children are archived. Check each
  `archive_status` separately for `archived`, `skipped` or `unconfirmed`. If
  access to a child is lost, its entry can become `unknown` without title,
  text or archival status while other results remain available.
- `get_turn(chat_id, turn_id, *, offset?, limit_bytes?)` returns
  `{chat_id, turn_id, status, text?, next_offset?, best_effort}`.
  Status is `running`, `completed`, `failed`, `interrupted` or `unknown`.
  A completed turn may lack output. Check `best_effort` before relying on
  text. Start at byte zero and pass back `next_offset` while present.
  Use 1–10,000 bytes per page (default 10,000). Offsets must fall on UTF-8
  boundaries and the limit must fit the next character.
- `retire_child(chat_id)` requests archival of an idle direct child,
  revokes its reply route and returns `{chat_id}`. History is retained.
  Revocation precedes archival. On `CHILD_OUTCOME_UNKNOWN`, check both
  the child's archive status and its launch binding before taking action.
  Unarchiving alone cannot restore the reply route.

```python
return start_chat(
    prompt="Review the proposed changes",
    notify=True,
    script_permissions={"mode": "off"},
)
```

## Schedule prompts

Schedule calls require an interactive turn in an existing conversation. Reads
require `read_schedules`. Creating a schedule requires `schedule`. Changing an
existing schedule requires `manage_schedules`, and updating or enabling also
requires `schedule`.

- `create_schedule(*, after?, at?, every?, end_at?, busy?, body?, expected_revision?)`
  returns `{schedule_id, revision, next_run_at}`.
- `update_schedule(schedule_id, expected_revision, *, after?, at?, every?, end_at?, busy?, body?)`
  replaces the entire schedule. Omitted arguments take their defaults.
- `enable_schedule(schedule_id, expected_revision)`
- `disable_schedule(schedule_id, expected_revision)`
- `delete_schedule(schedule_id, expected_revision)`

All writes except create return `{schedule_id, revision}`. Pass the collection
revision as `expected_revision` to guard against concurrent changes. Only
create can omit this check. Read the revision again after a conflict.

For create and update, choose a delay (`after`, up to 365 days) or an absolute
time (`at`). For recurrence, set `every` and optionally `end_at`. With only
`every`, the first run follows one interval. Use whole-minute durations
such as `1h30m`. Busy behavior defaults to `queue` and also accepts `skip`.
For `at` and `end_at`, use minute-aligned times with zero seconds and
optional `.000`. Acceptable forms include `2030-01-01T09:00:00Z` and
`2030-01-01T10:00:00.000+01:00`.
The body defaults to an empty string.

Management covers unnamed Garcon schedule actions targeting this chat with
the current agent, ownership epoch and model. List and history limits default to 20.
The maximum `list_schedules` offset is 500.
`schedule_history` excludes workflow runs and lists recent outcomes
only for schedules that still exist and remain eligible in this chat.

| Call | Result |
| --- | --- |
| `list_schedules(*, limit?, offset?)` | `{revision, items, total}` with `{schedule_id, enabled, next_run_at}` items |
| `get_schedule(schedule_id)` | `{revision, schedule_id, enabled, body, busy, next_run_at, interval_minutes?, end_at?}` |
| `schedule_history(*, schedule_id?, limit?)` | `{items}` with `{schedule_id, at, outcome}` items |

To check the review queue every two hours, starting two hours from now,
use the current revision to guard creation.

```python
return create_schedule(
    every="2h",
    busy="skip",
    body="Check the review queue",
    expected_revision=list_schedules()["revision"],
)
```

## Tickets

Every `tickets` method accepts the optional keyword `ref`. Call `tickets.list()`
for the default page. Reads include `store_id` and `collection_revision`.
Page sizes default to 50 and cap at 100. Supply `expected_collection_revision`
from the previous page when continuing a list or comment page.

- `tickets.list(*, project?, status?, include_closed?, priority?, label?, assignee?, ready?, query?, before_number?, expected_collection_revision?, limit?, ref?)`
  returns summaries in `items` and optional `next_before_number`.
- `tickets.read(ticket_id, *, include_description?, comment_limit?, before_comment_sequence?, expected_collection_revision?, ref?)`
  returns `ticket, links, comments`. Set `comment_limit` to 0 to skip comments
  on the initial read. When passing `before_comment_sequence`, omit the limit
  or use 1–100. Continue with the comments page's `next_before_sequence`.
- `tickets.history(ticket_id, *, before_sequence?, limit?, ref?)` returns activity
  `items` and optional `next_before_sequence`.

Writes return `{store_id, ticket_id, revision, status, collection_revision,
comment?, related_ticket?}`. Use a unique explicit ref per write. If a retry
is necessary after inspection, preserve the original chat, ref and arguments.

- `tickets.create(title, *, description?, project?, priority?, labels?, assignee?, parent_id?, ref?)`
  accepts priority 0–3 and a list of labels.
- `tickets.update(ticket_id, expected_revision, patch, *, ref?)` accepts a nonempty
  subset of creation fields plus `status` (`open`, `in-progress`, `in-review`).
  Omission preserves values. Only `assignee` and `parent_id` accept `tickets.clear`.
- `tickets.claim(ticket_id, expected_revision, *, ref?)`,
  `tickets.release(ticket_id, expected_revision, *, ref?)` and
  `tickets.reopen(ticket_id, expected_revision, *, ref?)` use the ticket's revision.
- `tickets.close(ticket_id, expected_revision, resolution, *, comment?, ref?)`
  requires `done` or `canceled` as the resolution.
- `tickets.comment(ticket_id, body, *, ref?)` appends a comment.
  `tickets.edit_comment(ticket_id, expected_revision, comment_id, body, *, ref?)`
  and `tickets.delete_comment(ticket_id, expected_revision, comment_id, *, ref?)`
  use your comment's revision.
- `tickets.link(ticket_id, expected_revision, target_id, target_revision, kind, *, ref?)`
  and `tickets.unlink(ticket_id, expected_revision, target_id, target_revision, kind, *, ref?)`
  change a relationship. Choose `blocks` or `related`.

For example, given a verified `ticket_id` and a fresh `ref`, use the current
ticket revision to change labels and clear the assignee.

```python
ticket = tickets.read(ticket_id, comment_limit=0)["ticket"]
return tickets.update(
    ticket_id=ticket["id"],
    expected_revision=ticket["revision"],
    patch={"labels": ["review"], "assignee": tickets.clear},
    ref=ref,
)
```

## Limits and failure handling

Keep source and individual encoded values within 64 KiB, nesting within
32 levels and host calls within 16 per script. Aggregate limits also apply.
Store small checkpoints in `persist` only after checking the returned data.
The private dictionary commits on success. Prior effects survive later errors.

A correlated `garcon-script-result` reports `status` (`ok`, `error` or
`unknown`), `persistStatus` and `effects`. Inspect `error.phase`, `code`,
`message` and optional `line`, `function` and zero-based `callIndex`.
A failed host call stops evaluation. Workspace mutations record
`{kind: "workspace", callIndex, status, operation}` with the snake_case
function name and status `accepted`, `rejected` or `unknown`.

| Failure | Response |
| --- | --- |
| `INVALID_SCRIPT_FRAME`, `MIXED_SCRIPT_COMMANDS`, `SCRIPT_TOO_LARGE` | Use one complete block within 64 KiB at the end of the response. |
| `SYNTAX`, `INVALID_ARGUMENT`, `RUNTIME` | Check block placement, argument order, keyword names and types. |
| `WORKSPACE_READ_REFUSED`, `HOST_REFUSED`, `SCHEDULE_REFUSED`, `FORK_REFUSED` | Check policy, executor, current target, view and revision. |
| `INVALID_RESULT`, `RESULT_TOO_LARGE`, `INVALID_PERSIST` | Reduce the page or return fewer fields. Keep state representable. |
| `MEMORY_LIMIT`, `DEPTH_LIMIT`, `DEADLINE_EXCEEDED` | Bound loops and split work into smaller requests. |
| `CANCELLED`, `HISTORY_MISMATCH`, `UNSUPPORTED_VERSION` | Check the active turn and controller/executor versions. |
| `HOST_UNKNOWN`, unknown write or lost reply | Inspect receipts and current state before any retry. Never switch syntax to replay a write. |

The [CLI](cli.md) has separate authority and a wider command surface.
Scripts cannot drive a browser, decide permission requests, administer
executors or write exports to a filesystem path. The `emit_signal(signal, key, data)` directive
belongs to [subscribed turns](workflow-engine.md#execution-contract).
