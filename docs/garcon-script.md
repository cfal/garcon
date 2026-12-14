# Chat Scripts

When scripts are enabled for the workspace and chat, a live assistant can ask
Garcon to perform a typed operation. For example, a complete block at the edge
of a message can return the ID of the chat that emitted it:

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

Send exactly one block outside Markdown fences. The executor uses the
[Python evaluator](cli.md#python-evaluator) for version 2 scripts. Write
synchronous functions, comprehensions and bounded loops. Imports, await,
task creation, arbitrary system access and names beginning with an underscore
are unavailable. Use direct positional calls and snake_case option keys.
An example with workspace read and persistence permissions follows.

```xml
<garcon-script>
page = list_chats({"limit": 10, "offset": 0})
persist["checked"] = True
return page
</garcon-script>
```

| Surface | Required access |
| --- | --- |
| `chat_id`, `children` | Corresponding chat or child lookup |
| `start_agent`, `resume_agent`, `stop_agent` | Matching agent operation and target |
| `send_message`, `schedule` | Messaging or scheduling permission |
| `list_chats`, `search_transcripts`, `read_chat` | Matching rule and executor workspace reads |
| `tickets.list`, `tickets.read`, `tickets.history` | Matching ticket read |
| `tickets.create`, `update`, `claim`, `release`, `close`, `reopen`, `comment`, `comment_edit`, `comment_delete`, `link`, `unlink` | Matching ticket mutation, all under `tickets` |
| `persist` | Chat state permission |
| `emit_signal(signal, key, data)` | Only a [subscribed workflow turn](workflow-engine.md#execution-contract) |

Ticket calls take one options dictionary. Supply explicit references and
the current revision where required. Only an update patch's `assignee` and
`parent_id` accept `tickets.clear`. Omission preserves the field.

Pass booleans, UTF-8 strings, signed 64-bit integers, finite numbers, lists
and dictionaries with string keys. Empty lists and dictionaries stay distinct.
Nested nulls, cycles, handles and oversized values are rejected. Each step
starts fresh and checks prior calls against recorded answers. No evaluator
stays alive waiting for [approval](script-permissions.md).

The controller checks the emitting chat, view,
turn, worker and permissions before resolving any host call. A reload or
import can display the historical request or result but cannot run it again.

The controller runs requests in committed order within each chat. A snippet
can return a value, explicitly return `None`, or stay silent with a bare return, expression or fallthrough.
Falling through can still leave a transcript outcome; it does not wake a new
turn on its own. Real conversational input resets the follow-up limit; a
synthetic script result or child notification does not. Stop invalidates
pending work and approvals, not effects that already took place.

The `persist` dictionary is private to the current chat. Mutate entries
without rebinding or deleting the root. A failed script
does not save its changes. It does not undo effects already admitted, either:
the result records known receipts and distinguishes a refusal from an unknown
outcome. Do not automatically retry an operation with an unknown outcome.
Child completion is a separate notification and follows the parent's receipt.

Interactive Ask rules display one approval for the resolved operation. A
session approval matches the approved arguments and target, not every use of
that function. Stopping and deleting a delegated child needs both permissions;
deletion never offers session approval. Unattended turns cannot open approval
cards or use interactive session approvals.

During the markup overlap, a Global chat keeps the previous category switches
only when the script rollout is off and workspace script defaults are
unconfigured. Otherwise live legacy markup uses the typed operation rules
and the same approval checks, while retaining its legacy result format. The
master agent-command switch always applies. A workflow's subscribed producer
uses only its signal profile, not the ordinary approval path.

The controller logs cumulative `agent-command-usage` samples at power-of-two
counts. They report queue wait, executor-step round-trip time, validated JSON
bytes (not link overhead), operation outcomes, state failures and suppressed
follow-ups. Typed legacy operations are counted separately from Python scripts. These
process-local logs contain no chat IDs, arguments, transcript text or state
values.
