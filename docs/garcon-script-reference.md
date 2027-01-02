# Garcon Script interactive API

[Writing a block](garcon-script.md) · [Rule matrix](script-permissions.md#presets) · [Complete Python types](garcon_script.pyi)

Interactive functions accept required arguments by position or name.
For example, `start_child_chat("Review this")` and
`start_child_chat(prompt="Review this")` request the same operation.
In the signatures below, `*` marks the start of keyword-only parameters.
A trailing `?` marks optional parameters and result fields. Some choices
require other keywords, as described under each function.

Omit unused arguments. Passing `None`, a positional options dictionary (even
`{}`), an unknown keyword or the same argument twice fails. To forward
computed keywords to an interactive function other than `fail`, unpack a string-keyed dictionary
with `**`. The same argument rules apply. A ticket `patch` is a dictionary.
`script_permissions` accepts a preset name or a dictionary.

An optional `chat_id` defaults to the emitting chat. Use verified string IDs.
Offsets start at zero and page limits are 1–100 unless specified. Lists with
`offset` return `{items, total, next_offset?}` plus the fields named for the call.
`next_offset` is present exactly when more entries exist; pass it as `offset` for
the next page. Check for optional result keys before indexing them.

The static [preamble declaration](garcon-script-preambles.md#declare-the-interface)
and installed exports are separate from the interactive functions.
Only preamble code can use [shared settings](garcon-script-preambles.md#share-settings-across-chats)
through `get_preamble_data`, `set_preamble_data` and `delete_preamble_data`.

Garcon supplies `args: dict[str, Value]` (empty in ordinary blocks) and
`chat_data: dict[str, Value]`. Values can be strings,
booleans, signed 64-bit integers, finite floats, lists or string-keyed
dictionaries of these values. A returned value may also contain `None` and
tuples at any depth: `None` becomes JSON `null` and a tuple becomes a list.
Arguments and `chat_data` accept neither, so leave an optional argument out
instead of passing `None`.

An assistant message carries one complete block on its own lines outside
Markdown fences. Put it at the end, after the last tool call. A complete block
runs with text before or after it. The chat shows those parts in written order
around the script row, and the turn's final text joins them with a blank line.
Only a multiline block allows text on the closing line. Some providers condense text written before a tool
call, and a block inside that text never reaches Garcon. Keep legacy commands
out of that response. Condensed progress updates never run commands.

Functions with a rule need Allow or approval. Calls without a rule
work whenever Script is on. Set the rules under **Settings > Server > Executors**. A rule that
targets another chat or executor also needs that target inside the executor's
Script scope. See
[Script permissions](script-permissions.md).

## Notes and messages

`add_row(body, *, type?, color?, title?, markdown?, collapsible?, idempotency_key?)` writes to the calling chat.
`add_chat_row(chat_id, body, *, type?, color?, title?, markdown?, collapsible?, idempotency_key?)`
appends a visible transcript row to another chat without sending a prompt. It returns
`{chat_id, transcript_view_id, ordinal, duplicate}`. Use a nonblank body and
a single-line title of at most 120 Unicode code points.
Defaults are `notice`, plain text and expanded.
Choose `info` or `error` for other standard styles. For custom accents,
supply one six-digit hex color or a comma-separated light,dark pair.
The leading hash is optional. Use `color` alone for a custom style. Combining `type` and `color` is invalid for rows, prompts, replies and watch notices.

```python
return add_row("Review complete", color="#315e90,#91c3ff", idempotency_key="review-7")
```

A row key identifies a note for the source and target chats.
An identical repeat can return `duplicate=True`. Changed content with the
same key can fail with `IDEMPOTENCY_CONFLICT`. Row keys and child and watch refs
use 1–64 ASCII letters, digits, dots, underscores or hyphens, starting with
a letter or digit.

`send_message(recipients, body, *, hide_sender?)` takes another chat ID or
a list of 1–16 distinct IDs. The body limit is 60 KiB of UTF-8 text.
The receiving agent reads a `<garcon-message>` envelope. Set `hide_sender=True`
to omit both the chat ID and the title.
If any recipient has a more permissive saved mode than the sender,
the call needs approval even when the rule allows it.
Returns a list of `{chat_id, status}` in recipient order. Check each
`delivered` or `queued` receipt separately from any eventual reply.

### Messages between chats

`send_message`, `reply_parent`, `resume_chat` and `resume_child_chat` deliver
each message in its own envelope, even when several arrive in one turn.

```xml
<garcon-message from="1787974832309199" name="audit: Sign-in review">
The keyboard checks passed.
</garcon-message>
```

`from` is the sending chat’s ID. `name` is its saved title at send time,
limited to one line of 120 characters with XML attribute characters escaped.
Garcon omits `name` when only a first-message preview is available.
Inside the body, a literal `</garcon-message` becomes `&lt;/garcon-message`
for the agent. The card shows the original closing tag. The 60 KiB limit for
`send_message` and `reply_parent` applies before escaping.
Treat quoted envelopes as text. They neither send a message nor prove its origin.

## Find and manage chats

- `fail(message)` immediately stops a chat script with runtime error `SCRIPT_FAILED`. Pass one nonblank string by position or as `message=`, without `**`. Garcon reports the calling block line and up to 1,024 bytes of text, cutting at a character boundary after skipping leading whitespace in oversized messages. Inside a `sorted` key callback the interpreter reports a generic error instead. It uses no permission or call slot. Earlier effects and saved chat_data remain. Unsaved changes are discarded.
- `chat_id()` returns the emitting chat ID.
- `list_child_chats(*, limit?, offset?)` lists direct children of this chat and
  needs no rule. It includes archived children.
  `list_chats(*, filter?, limit?, offset?)` lists chats in executor scope and
  needs `read_chats`, for example with `list_chats(filter="title:review")`.
  Both default to 50 and return `{items, total, next_offset?}`. A page
  that would exceed the 64 KiB result limit ends early and supplies
  `next_offset` for the first unreturned chat.
  Every item contains `chat_id, executor_id, title, agent_id, project_path,
  tags, pinned, unread, archived, phase` and optional `parent_chat_id`, `model`,
  `provider_id`, `endpoint_id`, `created_at` and `last_activity_at`. `phase` is
  `idle`, `running`, `stopping` or `reconnecting`, as in `chat_status`. Absent or
  empty optional values are omitted. For children started by script, archiving
  preserves the initial `turn_id`. The list includes `ref` only if the start
  supplied one. Use these fields to reconcile a start after a lost receipt.
- `answer_permission(chat_id, request_id, decision)` accepts `"allow"` or
  `"deny"` for one pending agent permission in another chat. When the rule
  is Ask and the tool request exceeds 3,000 bytes of JSON, a person must
  answer in that chat.
- `answer_question(chat_id, request_id, answers)` takes a list of
  `{question_id, option_ids, text?, notes?}`. Answer every question exactly once.
  When `free_text` is true, you can supply `text` with `option_ids=[]`.
  When `notes` is true, you can attach `notes` to one or more selected options.
  Use only one of these fields, with nonblank content up to 16 KiB.
  Both calls require
  `answer_requests` and return `{chat_id}`. A stale ID fails.
  An approval applies only to that request and answer.
- `chat_status(chat_id?)` returns `{chat_id, executor_id, agent_id, phase,
  active_turn_id?, queue_count, queue_paused, pending_requests}`. Each pending agent request has
  an opaque `request_id` scoped to the server, chat, run and request. A
  `permission` includes the tool, optional summary and serialized input.
  Input and summary previews mark truncation at 3,000 bytes. A `question`
  includes questions with `question_id`, `text`, boolean flags `multiple`,
  `free_text` and `notes`, and `options` with `option_id` and `label`.
  A question marked `secret: true` has its answer hidden on the approval card.
  Do not repeat secret values. Long question texts, option labels and approval
  previews are marked when truncated. Approval covers the exact answer.
  Script approval cards are excluded. Phase is `idle`, `running`,
  `stopping` or `reconnecting`.
- `rename_chat(title, *, chat_id?)` needs a nonblank title of at most 4,096 UTF-8
  bytes after trimming.
  `set_chat_tags(tags, *, chat_id?)` replaces all tags with a list of strings.
  Each tag must normalize to a nonempty slug. Use `[]` to clear all tags.
- `archive_chat(chat_id?)`, `unarchive_chat(chat_id?)`,
  `pin_chat(chat_id?)` and `unpin_chat(chat_id?)` change chat metadata.
  All six metadata operations return `{chat_id}`. Pinning an archived chat fails.

## Search and read

`search_transcripts(query, *, filter?, sort?, offset?, limit?, snippet_limit?, role?)`
defaults to `relevance`, 20 chats and 3 snippets per chat. Other sorts are
`activity` and `created`. Maximum offset is 9,999. Use 1–20 snippets. Set `role` to `user`, `assistant`, `tool` or `system` to filter messages before sampling matches.
The result contains `query, items, total, next_offset?, index,
removed_stale_result_count`. A page that exceeds the 64 KiB result limit fails
with `RESULT_TOO_LARGE`; narrow the filter or reduce `limit` or `snippet_limit`.
If one item is too large, skip it, or shorten long messages with `text_limit` in
`read_chat`. Check index coverage and truncation before drawing conclusions from
missing hits. `results_truncated` has two separate causes: a row limit or the
shared scan budget stopped a term, or the 4.5-second deadline ended while
snippets were collected. A missing hit proves nothing and `total` is a lower
bound. Snippets can be missing even when every term finished. Every returned
chat still
matches all terms. Use a rarer word or search single chats. When role filtering
falls back to scanning individual matches, the index reports
`results_truncated` after 12,000 candidates per term. Each hit has
`chat_id, transcript_view_id, score, matched_message_count, snippets`. Snippets
supply `ordinal, role, timestamp?, text`.

`filter` in `list_chats` and `search_transcripts` accepts the CLI metadata filter
operators (`title:`, `tag:`,
`agent:`, `model:`, `project:`, `id:`, `parent:`, `source:`, `created-before:`,
`created-after:`, `updated-before:`, `updated-after:`, `status:active|unread`,
and `is:pinned|normal|archived` with `!` negation, pipe alternatives and
repeated groups). Bare terms match title, project path, tags and first and last
message previews, because both calls already require `read_chats`.
For scripts only, `filter` also accepts `session:<native session ID>` (quote IDs
with spaces, such as `session:"my session"`): it finds chats whose current native
session has exactly this ID. Repeated `session:` words match any of the listed
IDs, like `agent:`, and combine with every other filter word, for example
`list_chats(filter="session:abc agent:codex")`. An unmatched filter returns an
empty `items` list with `total` 0. In the web search and the CLI, `session:` is
ordinary text.

An unquoted word whose prefix looks like an unknown operator fails with the
list of supported operators. Quote the whole word to search for colon text,
including `"role:user"` and `"session:abc"`. URLs with `//` and Windows drive
paths with `/` or `\` stay text without quotes. Quote other colon forms such as
`mailto:user@example.com` and `C:relative` to keep them as text.

Scripts skip chats whose ownership cannot be confirmed before paging or searching.
Executor-scoped lists and searches skip chats that change owners during
selection. If a hit or failed chat changes owners, Garcon retries the search
once without the moved chats. Off-page changes can leave totals slightly out
of date. If the retry returns `CLI_SERVICE_BUSY`, run the search again.
Creating an unrelated chat does not invalidate a session approval.

When transcript search is off, `search_transcripts` fails with code
`TRANSCRIPT_SEARCH_DISABLED`. A script cannot turn it on; enable the
**Transcript search** setting under **Settings > General**.

`read_chat(chat_id, *, limit?, ordinal?, before?, after?, transcript_view_id?, include?, text_limit?)`
returns `{chat_id, transcript_view_id, messages, truncated}`. Each entry
contains `ordinal` and a typed `message`. Read the latest 20 rows by default
or set `limit`. For a positive ordinal, omit `limit` and optionally request
0–100 rows on either side with `before` and `after` (both default to zero).
Pass the hit's view to reject stale ordinals.
For an outline, use `limit=100, text_limit=120`. A positive `text_limit`
limits each message to that many Unicode code points, including compaction
summaries and tool output in `raw` or text items. Text items share one budget
per message. Only shortened entries have `text_truncated: True`. Other
structured fields and attachments still count toward the 56 KiB window.
To request a complete message, pass its `ordinal` and the window's
`transcript_view_id` without `text_limit`, keeping the same `include`.
If the message exceeds the window, use `text_limit` for a preview or page
through `export_chat` for the full text when permitted.

```python
page = search_transcripts("review", limit=1, snippet_limit=1)
for hit in page["items"]:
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

Garcon fields use snake_case. Raw agent and tool data keep their own keys.
Null fields and null list items are omitted throughout. Check `message["type"]`
to identify each [message](garcon_script.pyi).

| Category | Message types |
| --- | --- |
| Default | `user-message`, `assistant-message`, `assistant-progress`, `command-output`, `command-result`, `compaction`, history import and quarantine notices (`transcript-notice`) |
| `tool-calls` | `tool-use` |
| `tool-results` | `tool-result`, `garcon-script-update` |
| `reasoning` | `thinking` |
| `permissions` | `permission-request`, `permission-resolved`, `permission-cancelled`, `permission-expired` |
| `diagnostics` | `error`, `cli-row`, other `transcript-notice` messages |
| `handoffs` | `agent-switch` |

For `include`, `tools` selects both tool categories. All categories use `read_chats`.
Each tool call, including a permission request's `requested_tool`, has
`type`, `timestamp`, `tool_id`, `tool` and an `input` dictionary. Match results by
`tool_id`. To display the agent's recent shell commands one per line,
return them as text.

```python
commands = []
for row in read_chat(chat_id(), include=["tool-calls"])["messages"]:
    message = row["message"]
    if message["type"] == "tool-use" and message["tool"] == "bash":
        commands.append(message["input"]["command"])
return "\n".join(commands)
```

## Documents and forks

- `export_chat(chat_id?, *, format?, exclude?, cursor?, limit_bytes?, to_file?)` renders
  `markdown` (default) or `xml`. Exclusions default to empty. List distinct
  category names from above, spelling out both tool categories.
- `export_handoff(chat_id?, *, context_window_size?, cursor?, limit_bytes?, to_file?)` renders
  handoff text for a context window of 1,024–10,000,000 tokens (default 500,000).

By default both return `{chat_id, document, total_bytes, next_cursor?}`. Each document
fragment uses up to `limit_bytes` UTF-8 bytes (4–10,000, default 10,000).
Pass `next_cursor` unchanged as `cursor` with the same target and rendering
options until absent. The cursor retains the original transcript watermark,
so later appends stay outside the document across turns. If the view or
document changes and continuation fails, discard partial output and restart.

Pass `to_file=True` to write the complete document (up to 64 MiB) on the
calling chat’s executor, even when the source chat runs elsewhere. Omit
`cursor` and `limit_bytes`. The result contains `{chat_id, path, total_bytes,
expires_at}`. The expiry is a UTC string such as `2030-01-01T12:34:56.789Z`.
Copy the private file if you need it after 24 hours or an executor restart.
`EXPORT_TOO_LARGE` reports both sizes. `EXPORT_FILE_UNKNOWN` means the final write may have succeeded.

`fork_chat(chat_id, *, allow_handoff_fork?)` requires an explicit source and
returns the new `{chat_id}`. The source can use any agent and permission mode.
The fork keeps these settings, is not archived and starts no turn. Set `allow_handoff_fork` to
True only when a handoff fallback is acceptable. If a native fork is not
possible, the message of `FORK_REFUSED` says so. On `FORK_UNKNOWN`, `error.message` includes
the generated ID of the new chat. Inspect that ID before retrying to avoid
creating a duplicate fork. The `fork_chat` rule also covers copying history on start.

## Discover and delegate

These three catalog calls need no rule.

- `list_agents(*, limit?, offset?, executor_id?)` returns
  `{items, total, next_offset?, executor_id}` with up to 25 items by default. Each item
  has `agent_id, label, permission_modes, reasoning_efforts, default_model,
  supports_steering, supports_fork`. If the catalog fails to load or takes more
  than five seconds, the agent stays in the list with an empty `default_model`.
  Pass `executor_id` for another executor in
  Script scope. Choose `permission_mode` from `permission_modes` and
  `reasoning_effort` from `reasoning_efforts`.
- `list_models(agent_id, *, provider_id?, endpoint_id?, limit?, offset?, executor_id?)`
  returns `{items, total, next_offset?, executor_id, unavailable?}` with up to 25 items by default.
  If the agent cannot load its model catalog, the call returns an empty
  `items` list and a short `unavailable` reason so a loop can continue.
  A readable empty catalog omits `unavailable`. Unknown agents and denied
  access still fail the call.
  Model items contain `model, label, provider_id?, provider_name?,
  endpoint_id?`. Choose `model`, `provider_id` and `endpoint_id` from the same
  item.
- `list_preambles(*, limit?, offset?)` returns `{items, total, next_offset?}` with up
  to 25 items by default (maximum 100 per page). It lists snippets from all
  projects. Each item has `id, title, kind, alias?, scope, is_default`. The
  kind is `text` or `script`. Scripts can also include `description` and
  `groups` (group names). Snippet text, script source and group guidance
  are never returned. `scope` is `{"type":"global"}` or
  `{"type":"project-paths","rules":[{"project_path":"/p","include_nested":true}]}`
  Only rules for the caller’s executor appear, with `executor_id` for a remote executor.
  `is_default` controls automatic use. Matching new
  chats include it by default, while manual selection works even when
  `is_default` is False. Pass an alias or ID for a text snippet or default group, or
  append `:group` for a named group, in `start_chat(..., preambles=[...])`.

- `start_child_chat(prompt, *, title?, project_path?, tags?, copy_history?, agent_id?, executor_id?, provider_id?, endpoint_id?, model?, reasoning_effort?, permission_mode?, script_permissions?, preambles?, ref?, message_title?, type?, color?, collapsible?)`
  starts a direct child with inherited settings by default. A single-line
  title can contain up to 120 Unicode code points. Start and resume prompts
  accept up to 48 KiB of UTF-8 text. Supply `model`
  when selecting an agent or provider. Starting a child needs
  `run_child_chats`. Copying history also needs `fork_chat`.
  Check the [delegation rules](script-permissions.md#delegation)
  before selecting a different integration.
  Supply ordered [preamble IDs and groups](garcon-script-preambles.md#select-and-share-roles)
  in `preambles` (default `[]`) for the first input.
  Child [permissions](script-permissions.md#launch-restrictions) may narrow
  authority. `script_permissions` takes a preset name or a dictionary of rules.
  Missing keys mean Deny. The caller’s limits always apply.
  By default, the child starts with a fresh conversation. Set `copy_history=True`
  to copy the parent's conversation through the request that starts the child.
  This also requires the `fork_chat` rule. The snapshot excludes display-only
  rows such as `add_row()`. Later messages stay in their respective chats.
  The child starts work on `prompt` immediately. Use `fork_chat` to copy an
  explicit source chat and leave the new chat idle.
- `resume_child_chat(chat_id, prompt, *, allow_steer?, agent_id?, provider_id?, endpoint_id?, model?, reasoning_effort?, permission_mode?, message_title?, type?, color?, collapsible?)` requests another turn
  in a direct child. Start and resume return `{chat_id, turn_id}` on admission.
  Resume also returns `delivery` as `started` or `steered`. Steering requires
  `allow_steer=True` and an eligible active turn.
  Do not assume a refused message was queued.

- `stop_child_chat(chat_id)` stops work in a direct child and keeps the chat.
- `delete_child_chat(chat_id)` deletes a direct child, its transcript and queued
  work. It refuses a working child. Call `stop_child_chat` first.
  A block can read a child, delete it and still return what it read.
  Use deletion only on explicit instruction. It requires only the
  `delete_child_chat` rule and offers no session grant.

Stop and delete accept only the child ID and return only `{chat_id}`.

## Work with any chat in scope

`start_chat(prompt, *, title?, project_path?, tags?, copy_history?, agent_id?, executor_id?, provider_id?, endpoint_id?, model?, reasoning_effort?, permission_mode?, script_permissions?, preambles?, message_title?, type?, color?, collapsible?)` creates an independent chat. Starting, resuming and stopping any chat require `run_chats`, even for a direct child. An independent chat has no parent,
launch record or `ref`. Omit `preambles` to apply the defaults for its project,
agent and tags. Pass `[]` for none. A child gets none by default.

`resume_chat(chat_id, prompt, *, allow_steer?, agent_id?, provider_id?, endpoint_id?, model?, reasoning_effort?, permission_mode?, message_title?, type?, color?, collapsible?)` starts another turn in an existing
chat. It refuses the calling chat. On an agent change, omitted permission mode and
reasoning effort settings carry over when supported. For each unsupported
setting, the new agent's default applies. The resolved permission mode
cannot exceed the caller's, even when inherited or chosen by default.
Both resume calls use the [message envelope](#messages-between-chats).
The browser shows the sender and prompt together.

Both resume calls return `{chat_id, turn_id, delivery}`. Delivery is
`started` or `steered`. Both calls accept `agent_id`, `provider_id`, `endpoint_id`, `model`,
`reasoning_effort` and `permission_mode`. Omitted settings stay in effect.
A `permission_mode` supplied with either resume call applies to that turn only,
unless the call switches agents. In that case Garcon saves the mode for later turns.
Use `allow_steer=True` without settings to steer a running turn.
Without steering, both resume calls return
`BUSY` if the chat is working or has waiting input. Nothing is queued.
Wait for the chat to become idle or steer an eligible active turn.

Both start calls accept `project_path`, `tags` and `endpoint_id`. Style a start
or resume prompt with `message_title`, `type`, `color` and `collapsible`.
Presentation affects only the transcript. A start or a change of settings
outside the caller's project needs one approval per call. Another executor
counts as another project. Switching agents or raising the permission mode of
a chat with an incomparable agent also needs one approval. Direct API agents
in Default mode can switch among themselves under the normal rule. Only a
caller running tools in bypass mode on the same executor can skip the extra
approval. An explicit `permission_mode` broader than the caller's is refused.

`resume_chat` and `resume_child_chat` need approval when the selected agent
and mode give the target more permissions than the caller. This also
applies to forks and steering. For resumes and `send_message`, direct API agents count
as `default` on both sides because they have no tools. The comparison
excludes `reply_parent`.

Use `watch_turns(turns, *, ref?, type?, color?, title?, collapsible?)` and
`get_turn(turn, *, offset?, limit_bytes?)` to read exact turns
in any chat in executor scope. Both require `read_chats`, even for your own
children. They return the same results as the child calls.

`stop_chat(chat_id)` stops only the turn running
when the call began. It refuses the calling chat and all its ancestors.
Waiting messages are paused.

## Child turn results

Both turn reads take a dictionary with `chat_id` and `turn_id`. Both watches
take a list of these dictionaries. Extra fields are ignored, so you can
pass a start or resume receipt, a watch entry or a child list item with a
`turn_id` directly.

- `reply_parent(body, *, type?, color?, title?, collapsible?, hide_chat_id?, hide_name?)` sends a nonblank
  message to the current parent. Garcon derives both identities.
  Both chats must be unarchived and the child's launch binding must still
  match its parent. Fork lineage alone is insufficient.
  The receipt contains `{turn_id, delivery}` with delivery set to `started`
  or `steered`. Admission alone does not establish completion.
  The parent agent receives a [message envelope](#messages-between-chats).
  `hide_chat_id=True` omits `from` and `hide_name=True` omits `name`.
  Both default to `False`. Set both to `True` for a bare `<garcon-message>`.
  These options affect only the agent’s input. People still see the sender
  in the reply card.
  `type`, `color` and `title` take the same values as `add_row`, with
  `notice` as the default type. `collapsible=True` alone sends the reply
  collapsed without a style.

  ```python
  return reply_parent("Review complete", type="info", title="Review", collapsible=True)
  ```

- `watch_child_turns(turns, *, ref?, type?, color?, title?, collapsible?)`
  takes 1–16 distinct direct-child turn receipts and returns `{watch_id}`.
  The receipt confirms registration only. Collection runs outside the block.
  End the turn when independent work runs out and never sleep or poll to
  wait for an ordinary completion notice. A watch stays silent while a helper
  waits for a permission or an answer. If any helper can ask, sleep with your
  own shell tool, then call `chat_status` for the running helpers in one block:
  first after about 30 seconds, then after 2, 5 and 10 minutes, and then every
  10 minutes. Do not check without sleeping first; each check uses a script
  block. Without a shell tool, or when no helper can ask, end your turn and
  wait for the notice. Omit `ref` if unused. An empty string is invalid. The later
  aggregate contains `{watch_id, turns}` plus `ref` only when supplied. Each
  entry follows the `get_child_turn` shape in request order and adds `title`, the
  child's chat name when it has one, clipped to 120 characters. It carries
  the turn's complete final text. When the texts together exceed one script
  result (64 KiB), each gets the same share and `next_offset` says where to
  continue with `get_child_turn`. A text that could not be read in full is marked
  `incomplete` and keeps `next_offset`. Keep the IDs for
  recovery if delivery fails or the controller restarts. A watch waits up to
  one hour. After each turn ends, the watch waits up to 30 seconds for the
  child to have no queued or running script before delivering the notice.
  Only the still-active, eligible originating run is steered once with the
  rendered aggregate. Otherwise, or after definitive non-delivery, Garcon
  queues one guarded follow-up. An uncertain submission is not retried
  automatically.
  With any of `type`, `color`, `title` or `collapsible`, Garcon also adds
  one Markdown row to the watching chat, styled like `add_row`. The row
  shows the text of the notice. One turn shows its text. Several get one
  `## <child title or chat ID>` section each, and a turn that did not
  complete says so. Without these options there is no row.
- `get_child_turn(turn, *, offset?, limit_bytes?)` returns
  `{chat_id, turn_id, status, text?, next_offset?, incomplete}`.
  Status is `running`, `completed`, `failed`, `interrupted` or `unknown`.
  A completed turn may lack output. Check `incomplete` before relying on
  text. Start at byte zero and pass back `next_offset` while present.
  Use 1–10,000 bytes per page (default 10,000). Offsets must fall on UTF-8
  boundaries and the limit must fit the next character.
- `archive_child_chat(chat_id)` archives an idle direct child and returns `{chat_id}`.
  The launch binding survives. Stop working children before archiving or deleting them.
  Queued messages do not block either operation. Watches never archive children.

```python
return start_child_chat(
    prompt="Review the proposed changes",
    script_permissions="off",
)
```

## Snippets

Use [list_preambles](#discover-and-delegate) to find aliases and UUIDs.
Pass either as `ref`.

- `get_snippet(ref)` returns `id`, `title`, `alias`, `kind` (`text` or `script`),
  `content`, `default_arguments`, `groups`, `automatic`, `built_in`, `revision`
  and `error`. Content is the text or Python source. Each script group maps to
  a list of function signatures. Text snippets have empty groups. `get_snippet` never
  returns stored data. The script’s own functions can. The error is `None` for a healthy snippet.
- `check_script(source)` checks a complete file without running or saving it.
  Success returns `{ok: True, bytes, name, groups}`. Invalid source returns
  `{ok: False, error, line}` without stopping the block. The line can be `None`.

Text snippets can contain up to 32,000 UTF-16 code units. An emoji such as 😀 counts as two.
Choose a unique alias matching `^[a-z0-9][a-z0-9_-]{0,63}$`. UUIDs are reserved.

Each save returns `{id, title, alias, revision}`.

- `create_text_snippet(title, text, *, alias?, default_arguments?)`
- `create_script_snippet(source, *, title?, alias?)` uses the declared name if you omit the title.
- `update_snippet(ref, content, *, expected_revision)` replaces the entire text
  or Python file and preserves the kind.

New snippets follow your other snippets with Automatic off. Updates preserve
the title, alias, default arguments, automatic settings, order and stored data.
Pass the opaque revision string from the snippet you read. A change to that
snippet, even to its settings, requires a fresh read and review. Changes to
other snippets do not invalidate the revision. Garcon keeps no previous version.
Repair missing or unreadable content in the browser before using `update_snippet`.
To adapt a built-in snippet, create a copy. It starts without stored data.

The [snippets rule](script-permissions.md#rules-and-operations) controls reads
and saves. The library holds 200 snippets. Use **Snippets** in the browser to
delete a snippet or edit one too large for a 64 KiB block or response.

## Saved workflows

With scripts enabled, use `list_saved_workflows()` to find an ID and `get_saved_workflow(workflow_id)` to read the name, input types, revision and complete source. Neither call needs a permission rule. Use the browser for workflows with helper files or whose encoded source and metadata exceed the script result limit.

```python
saved = get_saved_workflow(workflow_id)
return update_saved_workflow(workflow_id, new_source, expected_revision=saved["revision"])
```

`create_saved_workflow(source)` takes the name from the registration and refuses an existing name. Use `update_saved_workflow(workflow_id, source, expected_revision=...)` to publish another version. Updates keep the saved name even when the source registers a different one. The receipt lists removed or retyped inputs that lost saved defaults in `dropped_defaults`. A save rejected by validation leaves the catalog unchanged. If a previously saved workflow no longer validates, `get_saved_workflow` returns its source and an `error` so you can repair it. `delete_saved_workflow(workflow_id, expected_revision=...)` keeps runs and requires all schedules to be paused. Each write returns the saved workflow ID, name, revision and input types. Omit `expected_revision` to use the version current when the call starts. If another save wins, read the new version before deciding what to change.

The `workflows` rule controls all three writes. Ask shows the source, changes or deletion for a single decision. Scheduled runs retain the approved version. Saving never starts a run.

## Child workflows

Workflow steps take records for `model=` and `project=`. Use a typed input or a constructor such as `model=create_model_spec(executor_id="local", agent_id="claude", model="haiku")` or `project=create_project_spec(executor_id="local", project_path="/work")`. Put `reasoning_effort` on the model and `project_path` on the project. Both constructors require a literal executor ID. Get the current ID from `list_agents()["executor_id"]` in the outer block. Garcon checks literal settings before the run starts and computed values when the step runs.

The [workflow calls](workflow-engine.md#turn-calls) run within the starting chat's permissions. A chat-started workflow can resume, steer, stop or checkpoint only chats it started. It cannot write tickets or schedule work. [Workspace reads](workflow-engine.md#workspace-operations) require the corresponding read permission. Commands must be written literally. An approval can cover prompts written during the run and data from earlier steps. If a step needs approval, its model and folder must match a choice shown on the card. Without that requirement, a person can choose a different permitted model or folder during the run.

Use `list_saved_workflows(limit=50, offset=0)` to find saved names, IDs, revisions and input types. An unreadable workflow has an `error` field. When supplying `agent_id` or `provider_id`, include `model`. Give `start_child_workflow` either a saved ID or exact name as `workflow=`, or a complete Python workflow as `source=`. An ambiguous name needs an ID. Inline source stays with this run. It does not create a saved workflow.

```python
return start_child_workflow(workflow="Release notes", inputs={"version": "1.2"}, ref="release")
```

The outer script runs synchronously. The workflow inside the string has its own async entry point and registration. A raw triple-quoted string preserves backslashes in the Python source. Single and double quotes work inside. If the source contains three consecutive double quotes, use three single quotes as the outer delimiter instead. In an ordinary string, double each backslash that should reach the workflow. The entire script block must fit in 64 KiB.

```python
source = r"""async def run(wf, inputs):
    return {"branch": inputs["branch"], "path": "docs\\\\review"}

workflow(name="Review", inputs={"branch": "text"}, run=run)
"""
return start_child_workflow(source=source, inputs={"branch": "main"}, max_launches=10)
```

The receipt contains `run_id`. Use `list_child_workflows(limit=50, offset=0)` for this chat’s runs, including archived ones. Both lists return `items`, `total` and a `next_offset` when more remain. Pass that value as `offset`. Use `stop_child_workflow(run_id)` to stop one. Stopping the calling chat leaves the run active.

When a run ends, its report arrives automatically in the starting chat. Do not poll for completion. A failed step, unknown outcome or launch limit sends one notice when nothing else is running. A question waits silently.

`get_child_workflow(run_id)` lists up to 16 open `questions` with `question_id`, `text` and `choices`. Each choice has an `id` and a `fields` map of names to types. For a question with fields only, omit the choice. Call `answer_child_workflow(run_id, question_id, choice="yes", fields={"branch": "main"})` with the chosen ID and required fields. The first answer wins. A person must approve bypass or choose a new model or project.

The same call lists up to 16 `steps` needing attention with `step_id`, `status`, `attempt`, source `line`, `error` and `can_retry`. Only retry when `can_retry` is true. If a command failed before its destination was recorded, ask a person to review it in the run view. Call `retry_child_workflow(run_id, step_id, attempt)` with the current attempt. A chat can retry a step twice. Each command retry needs its own approval unless the starting chat has Bypass Permissions on the same executor. The card shows the command input, including any results from earlier steps. If the details are too large to show in full, ask a person to act in the run view. Each retry may repeat side effects. A person must review an unknown outcome or raise a launch limit in the run view. Answer and retry return `run_id`.

`get_child_workflow(run_id, offset=0, limit_bytes=32768)` returns the status, launch counts and up to 100 `chat_ids` with `total_chats`. While the chat retains ownership, its executor and script access, this includes pending questions, an error or a result. Otherwise the call returns only the name and status. If the JSON result comes as `text`, concatenate the pages in order, passing each `next_offset` as `offset` until absent. Do not pass run IDs to chat functions.

`title` names a run and `ref` labels it for later lookup. The default `max_launches` is 100. Starts, resumes, forks and commands each count. A person can raise the limit in the run view. Use the same setting names as `start_child_chat` for the executor, project, agent, provider, endpoint, model, effort, permission mode and script permissions. A setting in a step takes precedence. In the outer block, use `inputs={"folder": {"project_path": "/repo"}, "reviewer": {"agent_id": "codex", "model": "..."}}`. Each project or model input uses its own `executor_id` if supplied, then the call’s `executor_id`, then the saved project’s executor, the saved model’s executor and finally the starting chat’s executor.

## Schedule prompts

Reading schedules needs only Script access. All writes use `schedules`.

- `create_schedule(*, after?, at?, every?, end_at?, busy?, body?, expected_revision?)`
  returns `{schedule_id, revision, next_run_at}`.
- `update_schedule(schedule_id, *, expected_revision?, after?, at?, every?, end_at?, busy?, body?)`
  replaces the entire schedule. Omitted arguments take their defaults.
- `enable_schedule(schedule_id, *, expected_revision?)`
- `disable_schedule(schedule_id, *, expected_revision?)`
- `delete_schedule(schedule_id, *, expected_revision?)`

All writes except create return `{schedule_id, revision}`. Pass the collection
revision as `expected_revision` to refuse the write if any schedule, including
one of another chat, has changed since you read it. Read the schedules again
after a conflict. Without it, the write applies to the current schedules.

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
| `list_schedules(*, limit?, offset?)` | `{items, total, next_offset?, revision}` with `{schedule_id, enabled, next_run_at}` items |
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

Ticket writes accept `idempotency_key`. History uses `parent_id`. Call `tickets.list()`
for the default page. Reads include `store_id` and `collection_revision`.
Page sizes default to 50 and cap at 100. Supply `expected_collection_revision`
from the previous page when continuing a list or comment page.

- `tickets.list(*, project?, status?, include_closed?, priority?, label?, assignee?, ready?, query?, before_number?, expected_collection_revision?, limit?)`
  returns summaries in `items` and optional `next_before_number`.
- `tickets.read(ticket_id, *, include_description?, comment_limit?, before_comment_sequence?, expected_collection_revision?)`
  returns `ticket, links, comments`. Set `comment_limit` to 0 to skip comments
  on the initial read. When passing `before_comment_sequence`, omit the limit
  or use 1–100. Continue with the comments page's `next_before_sequence`.
- `tickets.history(ticket_id, *, before_sequence?, limit?)` returns activity
  `items` and optional `next_before_sequence`.

Writes return `{store_id, ticket_id, revision, status, collection_revision,
comment?, related_ticket?}`. Use a unique explicit idempotency_key per write. If a retry
is necessary after inspection, preserve the original chat, idempotency_key and arguments.

- `tickets.create(title, *, description?, project?, priority?, labels?, assignee?, parent_id?, idempotency_key?)`
  accepts priority 0–3 and a list of labels.
- `tickets.update(ticket_id, expected_revision, patch, *, idempotency_key?)` accepts a nonempty
  subset of creation fields plus `status` (`open`, `in-progress`, `in-review`).
  Omission preserves values. Only `assignee` and `parent_id` accept `tickets.clear`.
- `tickets.claim(ticket_id, expected_revision, *, idempotency_key?)`,
  `tickets.release(ticket_id, expected_revision, *, idempotency_key?)` and
  `tickets.reopen(ticket_id, expected_revision, *, idempotency_key?)` use the ticket's revision.
- `tickets.close(ticket_id, expected_revision, resolution, *, comment?, idempotency_key?)`
  requires `done` or `canceled` as the resolution.
- `tickets.comment(ticket_id, body, *, idempotency_key?)` appends a comment.
  `tickets.edit_comment(ticket_id, expected_revision, comment_id, body, *, idempotency_key?)`
  and `tickets.delete_comment(ticket_id, expected_revision, comment_id, *, idempotency_key?)`
  use your comment's revision.
- `tickets.link(ticket_id, expected_revision, target_id, target_revision, kind, *, idempotency_key?)`
  and `tickets.unlink(ticket_id, expected_revision, target_id, target_revision, kind, *, idempotency_key?)`
  change a relationship. Choose `blocks` or `related`.

For example, given a verified `ticket_id` and a fresh `idempotency_key`, use the current
ticket revision to change labels and clear the assignee.

```python
ticket = tickets.read(ticket_id, comment_limit=0)["ticket"]
return tickets.update(
    ticket_id=ticket["id"],
    expected_revision=ticket["revision"],
    patch={"labels": ["review"], "assignee": tickets.clear},
    idempotency_key=idempotency_key,
)
```

## Limits and failure handling

Keep source and individual encoded values within 64 KiB, nesting within
32 levels and host calls within 64 per script. Encoded call answers together may use up to 1 MiB, including replay metadata.
Each step sends all prior answers to the executor again. With 64 calls,
answers of 10 KiB each add about 20 MiB of traffic before escaping. A slow connection may
exhaust the 20-second script deadline. Reduce page sizes or use fewer calls.
Store small checkpoints in `chat_data` only after checking the returned data.
Prior effects survive later errors.

Between new input a chat can run 25 script blocks, including reading calls.
One script block counts as one command regardless of how many host calls it
makes. The next script block is not run: Garcon adds one chat notice and, with
Script on, answers the agent once with a `limit`-phase `COMMAND_LIMIT_REACHED`
error: "Not run: 25 commands used since the last message. Sum up what is done,
name open helper chats, and wait for a new message. Further blocks get no
answer. Watch notices and workflow reports still arrive, but allow no further
blocks." Later blocks add no notice and get no result. Watch notices, workflow
reports and script results bring no new commands and neither count toward nor
reset this budget; only new input restores it. If the refused command is an
old XML command, only the notice appears. Turning Script off, stopping the
chat or revoking its rights suppresses the answer.

A correlated `garcon-script-result` reports `status` (`ok`, `error` or
`unknown`), `chatDataStatus` and `effects`. Inspect `error.phase`, `code`,
`message` and optional `line`, `function` and zero-based `callIndex`.
A `chatDataStatus` of `partlySaved` means an earlier save succeeded before
the failure. Inspect the saved values and effects before retrying.
The message says what is wrong and what to do instead. When a value cannot be
passed, returned or saved, it names the Python type. For calls and returns,
`line` points at the call or `return`; chat_data and encoded-size failures omit
`line` because no reliable source location is available. When the
arguments of a call are refused, `function` and `callIndex` name that call.
A failed host call stops evaluation. Workspace mutations record
`{kind: "workspace", callIndex, status, operation}` with the snake_case
function name and status `accepted`, `rejected` or `unknown`.

| Failure | Response |
| --- | --- |
| `INVALID_SCRIPT_FRAME`, `MIXED_SCRIPT_COMMANDS`, `SCRIPT_TOO_LARGE` | Use one complete block within 64 KiB at the end of the response. |
| `SYNTAX`, `INVALID_ARGUMENT`, `RUNTIME` | Check block placement, argument order, keyword names and types. |
| `WORKSPACE_READ_REFUSED`, `HOST_REFUSED`, `SCHEDULE_REFUSED`, `FORK_REFUSED` | Check policy, executor, current target, view and revision. |
| `INVALID_RESULT`, `RESULT_TOO_LARGE`, `INVALID_CHAT_DATA` | Reduce the page or return fewer fields. Keep state representable. |
| `MEMORY_LIMIT`, `DEPTH_LIMIT`, `DEADLINE_EXCEEDED` | Bound loops and split work into smaller requests. |
| `BUSY` | Without a function name, wait for the earlier script’s result before sending another script. For a call such as `resume_chat`, the recipient is busy. |
| `COMMAND_LIMIT_REACHED` | Sum up what is done, name open helper chats and wait for a new message. Watch notices and workflow reports still arrive, but allow no further blocks. |
| `CANCELLED`, `HISTORY_MISMATCH`, `UNSUPPORTED_VERSION` | Check the active turn and controller/executor versions. |
| `HOST_UNKNOWN`, unknown write or lost reply | Inspect receipts and current state before any retry. Never switch syntax to replay a write. |

The [CLI](cli.md) has separate authority and a wider command surface.
Scripts can answer pending agent requests in other chats with `answer_requests`
and write exports to private files on the caller’s executor with `to_file=True`.
They cannot choose the output path, drive a browser or administer executors. The `emit_signal(signal, key, data)` directive
belongs to [subscribed turns](workflow-engine.md#execution-contract).
