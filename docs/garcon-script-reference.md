# Garcon Script interactive API

[Writing a block](garcon-script.md) · [Permission matrix](script-permissions.md#script-rules-and-defaults) · [Complete Python types](garcon_script.pyi)

The interactive API has 46 functions. Use direct positional calls.
In the signatures below, braces describe one dictionary with quoted keys. A trailing `?` marks an optional field. Omit
an all-optional options dictionary or pass `{}` except for `tickets.list`,
which requires a dictionary. Optional `chat_id` defaults
to the emitting chat. Use verified string IDs. Offsets start at zero and
page limits are 1–100 unless specified. Check for optional result keys
before indexing them.

Garcon supplies `args: dict[str, Value]` (empty in ordinary blocks) and,
only with permission, `persist: dict[str, Value]`. Values can be strings,
booleans, signed 64-bit integers, finite floats, lists or string-keyed
dictionaries of these values.

## Notes and messages

`add_row({body, chat_id?, type?, color?, title?, markdown?, collapsible?, ref?})`
appends a visible transcript row without sending a prompt. It returns
`{chat_id, transcript_view_id, ordinal, duplicate}`. Use a nonblank body and
a single-line title of at most 120 Unicode code points.
Defaults are `notice`, plain text and expanded.
Choose `info` or `error` for other standard styles. For custom accents,
supply one six-digit hex color or a comma-separated light,dark pair.
The leading hash is optional. With color, omit type or use `custom`.

```python
return add_row({"body": "Review complete", "color": "#315e90,#91c3ff", "ref": "review-7"})
```

A row reference identifies a note for the source and target chats.
An identical repeat can return `duplicate=True`. Changed content with the
same reference can fail with `IDEMPOTENCY_CONFLICT`. Row and child refs
use 1–64 ASCII letters, digits, dots, underscores or hyphens, starting with
a letter or digit.

`send_message(recipients, body, {hide_sender?})` takes another chat ID or
a list of 1–16 distinct IDs. The body limit is 60 KiB of UTF-8 text.
Sender information is shown by default.
Returns a list of `{chat_id, status}` in recipient order. Check each
`delivered` or `queued` receipt separately from any eventual reply.

## Find and manage chats

- `chat_id()` returns the emitting chat ID.
- `list_children({limit?, offset?})` lists direct children.
  `list_chats({filter?, limit?, offset?})` lists workspace chats, for example
  with `{"filter": "title:review"}`. Both default to 50 and return
  `{items, page}`. Items contain `chat_id, executor_id, title, agent_id,
  processing_phase?`. Page fields are `offset, limit, total, has_more, next_offset?`.
- `chat_status({chat_id?})` returns `{chat_id, executor_id, agent_id, phase,
  active_turn_id?, queue_count, queue_paused}`. Phase is `idle`, `running`,
  `stopping` or `reconnecting`.
- `rename_chat({title, chat_id?})` needs a nonblank title of at most 4,096 UTF-8
  bytes after trimming.
  `set_chat_tags({tags, chat_id?})` replaces all tags with a list of strings.
  Each tag must normalize to a nonempty slug. Use `[]` to clear all tags.
- `archive_chat({chat_id?})`, `unarchive_chat({chat_id?})`,
  `pin_chat({chat_id?})` and `unpin_chat({chat_id?})` change chat metadata.
  All six metadata operations return `{chat_id, success}`.

## Search and read

`search_transcripts(query, {filter?, sort?, offset?, limit?, snippet_limit?})`
defaults to `relevance`, 20 chats and 3 snippets per chat. Other sorts are
`activity` and `created`. Maximum offset is 9,999. Use 1–3 snippets.
The result contains `query, results, page, index, removed_stale_result_count`.
Check index coverage and truncation before drawing conclusions from missing
hits. Each hit has `chat_id, transcript_view_id, score, matched_message_count,
snippets`. Snippets supply `ordinal, role, timestamp?, text`.

`read_chat(chat_id, {limit?, ordinal?, before?, after?, transcript_view_id?, include?})`
returns `{chat_id, transcript_view_id, messages, truncated}`. Each entry
contains `ordinal` and a typed `message`. Fields inside `message` retain
their original wire casing. Read the latest 20 rows by default
or set `limit`. For a positive ordinal, omit `limit` and optionally request
0–100 rows on either side with `before` and `after` (both default to zero).
Pass the hit's view to reject stale ordinals.

```python
page = search_transcripts("review", {"limit": 1, "snippet_limit": 1})
for hit in page["results"]:
    for snippet in hit["snippets"]:
        return read_chat(hit["chat_id"], {
            "transcript_view_id": hit["transcript_view_id"],
            "ordinal": snippet["ordinal"],
            "before": 2,
            "after": 2,
            "include": ["tool-calls", "tool-results"]
        })
return page["index"]
```

The default window shows conversation. Optional categories are `tool-calls`,
`tool-results`, `reasoning`, `permissions`, `diagnostics` and `handoffs`.
For `include`, `tools` expands to both tool categories. Any nonempty list
requires both `read_chat` and `read_chat_details`.

## Documents and forks

- `export_chat({chat_id?, format?, exclude?, cursor?, limit_bytes?})` renders
  `markdown` (default) or `xml`. Exclusions default to empty. List distinct
  category names from above, spelling out both tool categories.
- `handoff({chat_id?, context_window_size?, cursor?, limit_bytes?})` renders
  handoff text for a context window of 1,024–10,000,000 tokens (default 500,000).

Both return `{chat_id, document, total_bytes, next_cursor?}`. Each document
fragment uses up to `limit_bytes` UTF-8 bytes (4–10,000, default 10,000).
Pass `next_cursor` unchanged as `cursor` with the same target and rendering
options until absent. The cursor retains the original transcript watermark,
so later appends stay outside the document across turns. If the view or
document changes and continuation fails, discard partial output and restart.

`fork_chat({chat_id, allow_handoff_fork?})` requires an explicit source and
returns the new `{chat_id}`. Set `allow_handoff_fork` to True only when a
handoff fallback is acceptable. Both `fork_chat` and `copy_history` must pass.

## Discover and delegate

`list_agents({limit?, offset?})` and
`list_models({agent_id, provider_id?, endpoint_id?, limit?, offset?})`
query the originating executor. Both return `{executor_id, items, next_offset?}`
with up to 25 items by default. Agent items contain `agent_id, label`.
Model items contain `model, label, provider_id?, endpoint_id?`.

- `start_chat({prompt, title?, fork?, agent_id?, executor_id?, provider_id?, model?, reasoning_effort?, permission_mode?, script_permissions?, notify?, ref?})`
  starts a direct child with inherited settings by default. A single-line
  title can contain up to 120 Unicode code points. Start and resume prompts
  accept up to 48 KiB of UTF-8 text. Supply `model`
  when selecting an agent or provider. Target changes require `change_target`.
  Child [permissions](script-permissions.md) may narrow authority.
  Set `fork` to True to copy history through this request with `copy_history`.
- `resume_chat(chat_id, prompt, {notify?, ref?})` requests another turn
  in a direct child. Start and resume return `{chat_id, turn_id}` on admission.
  Set `notify` to True for a separate `garcon-child-result`. Match request
  view, ordinal, call index, child and turn IDs. A missing notification
  leaves completion uncertain.
- `stop_chat(chat_id)` stops work in a direct child and keeps the chat.
- `delete_chat(chat_id)` deletes a direct child, its transcript and queued
  work. Use it only on explicit instruction. It requires only the
  `delete_chat` rule, which defaults to Ask and offers no session grant.

Both calls accept only the child ID and return only `{chat_id}`.
Passing an options dictionary, even `{}`, fails.

```python
child = start_chat({"prompt": "Review the proposed changes", "notify": True})
return child
```

## Schedule prompts

`schedule({after?, at?, every?, end_at?, busy?, body?})` saves a future
action in this chat. Choose a delay (`after`, up to 365 days) or an absolute
time (`at`). For recurrence, set `every` and optionally `end_at`. With only
`every`, the first run follows one interval. Use whole-minute durations
such as `1h30m`. Busy behavior defaults to `queue` and also accepts `skip`.
For `at` and `end_at`, use minute-aligned times with zero seconds and
optional `.000`. Acceptable forms include `2030-01-01T09:00:00Z` and
`2030-01-01T10:00:00.000+01:00`.
Returns `{schedule_id, next_run_at, interval_minutes?, end_at?, busy}`.

Management covers unnamed Garcon schedule actions targeting this chat with
the current agent, ownership epoch and model. Read the collection revision
again after conflicts. List and history limits default to 20.
The maximum `list_schedules` offset is 500. For recurring schedules,
`get_schedule` reports the next run in `first_run_at_utc`.
`schedule_history` excludes workflow runs and lists recent outcomes
only for schedules that still exist and remain eligible in this chat.

| Call | Result |
| --- | --- |
| `list_schedules({limit?, offset?})` | `{revision, items, total}` with `{schedule_id, enabled, next_run_at}` items |
| `get_schedule({schedule_id})` | `{revision, schedule_id, enabled, definition}` |
| `schedule_history({schedule_id?, limit?})` | `{items}` with `{schedule_id, at, outcome}` items |

These writes return `{revision, schedule_id}`. All require `manage_schedules`.
Create, update and enable additionally require `schedule`.

- `create_schedule({definition, expected_revision?})`
- `update_schedule({schedule_id, definition, expected_revision})` replaces the entire definition.
- `enable_schedule({schedule_id, expected_revision})`
- `disable_schedule({schedule_id, expected_revision})`
- `delete_schedule({schedule_id, expected_revision})`

Supply a future UTC time, explicit `busy` and body. Managed definitions
require the exact format `YYYY-MM-DDTHH:MM:00.000Z` for every timestamp.
An optional `end_at_utc` must be at or after `first_run_at_utc`.

```python
return create_schedule({"definition": {
    "schedule": {"type": "once", "run_at_utc": "2030-01-01T09:00:00.000Z"},
    "busy": "skip",
    "body": "Check the review queue"
}})
```

For recurrence use `{type, first_run_at_utc, interval_minutes, end_at_utc?}`
as the nested schedule, with type `recurring` and interval 1–5,256,000 minutes.

## Tickets

Each `tickets` method takes one options dictionary and accepts an optional
`ref`. Reads include `store_id` and `collection_revision`. Page sizes
default to 50 and cap at 100. Supply `expected_collection_revision` from the
previous page when continuing a list or comment page.

- `tickets.list({project?, status?, include_closed?, priority?, label?, assignee?, ready?, query?, before_number?, expected_collection_revision?, limit?})`
  returns summaries in `items` and optional `next_before_number`.
- `tickets.read({ticket_id, include_description?, comment_limit?, before_comment_sequence?, expected_collection_revision?})`
  returns `ticket, links, comments`. Set `comment_limit` to 0 to skip comments
  on the initial read. When passing `before_comment_sequence`, omit the limit
  or use 1–100. Continue with the comments page's `next_before_sequence`.
- `tickets.history({ticket_id, before_sequence?, limit?})` returns activity
  `items` and optional `next_before_sequence`.

Writes return `{store_id, ticket_id, revision, status, collection_revision,
comment?, related_ticket?}`. Use a unique explicit ref per write. If a retry
is necessary after inspection, preserve the original chat, ref and arguments.

- `tickets.create({title, description?, project?, priority?, labels?, assignee?, parent_id?})`
  accepts priority 0–3 and a list of labels.
- `tickets.update({ticket_id, expected_revision, patch})` accepts a nonempty
  subset of creation fields plus `status` (`open`, `in-progress`, `in-review`).
  Omission preserves values. Only `assignee` and `parent_id` accept `tickets.clear`.
- `tickets.claim`, `tickets.release` and `tickets.reopen` take
  `{ticket_id, expected_revision}`. `tickets.close` also requires `resolution`
  (`done` or `canceled`) and accepts `comment`.
- `tickets.comment({ticket_id, body})` appends a comment.
  `tickets.comment_edit({ticket_id, comment_id, expected_revision, body})`
  and `tickets.comment_delete({ticket_id, comment_id, expected_revision})`
  use your comment's revision.
- `tickets.link` and `tickets.unlink` take
  `{ticket_id, expected_revision, target_id, target_revision, kind}`.
  Choose `blocks` or `related`.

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
| `INVALID_SCRIPT_FRAME`, `MIXED_SCRIPT_COMMANDS`, `SCRIPT_TOO_LARGE` | Use one complete block within 64 KiB. |
| `SYNTAX`, `INVALID_ARGUMENT`, `RUNTIME` | Check block placement, positional arguments, types and keys. |
| `WORKSPACE_READ_REFUSED`, `HOST_REFUSED`, `SCHEDULE_REFUSED`, `FORK_REFUSED` | Check policy, executor, current target, view and revision. |
| `INVALID_RESULT`, `RESULT_TOO_LARGE`, `INVALID_PERSIST` | Reduce the page or return fewer fields. Keep state representable. |
| `MEMORY_LIMIT`, `DEPTH_LIMIT`, `DEADLINE_EXCEEDED` | Bound loops and split work into smaller requests. |
| `CANCELLED`, `HISTORY_MISMATCH`, `UNSUPPORTED_VERSION` | Check the active turn and controller/executor versions. |
| `HOST_UNKNOWN`, unknown write or lost reply | Inspect receipts and current state before any retry. Never switch syntax to replay a write. |

The [CLI](cli.md) has separate authority and a wider command surface.
Scripts cannot drive a browser, decide permission requests, administer
executors or write exports to a filesystem path. The `emit_signal(signal, key, data)` directive
belongs to [subscribed turns](workflow-engine.md#execution-contract).
