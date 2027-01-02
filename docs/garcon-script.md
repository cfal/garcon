# Garcon Script

[Scripts and examples](garcon-script-preambles.md) · [Interactive API reference](garcon-script-reference.md) · [Operator permissions](script-permissions.md) · [Python editor stub](garcon_script.pyi)

When the chat's executor allows a Script operation, a live assistant can ask
Garcon to perform it. For example, a complete block at the end of a message
can return the ID of the chat that emitted it:

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

Send exactly one block outside Markdown fences. The executor uses the
[Python evaluator](cli.md#python-evaluator) for version 2 scripts. Write
synchronous functions, comprehensions and bounded loops. Imports, await,
task creation, arbitrary system access and names beginning with an underscore
are unavailable. Call functions directly. Required arguments can be positional
or named. A leading `chat_id` can be positional. Pass other optional arguments by keyword, using snake_case names.
With `read_chats` allowed, this block lists ten chats
and records that the check ran.

```xml
<garcon-script>
page = list_chats(limit=10, offset=0)
chat_data["checked"] = True
return page
</garcon-script>
```

To save reusable text or Python functions, select
[garcon-snippets](garcon-script-preambles.md#write-a-snippet-with-an-agent).
A chat can [check a script](garcon-script-reference.md#snippets) before saving it.

## Add a visible note

When Script is on, this appends a collapsed Markdown note without starting a turn. Omit `return`
if the assistant does not need the receipt.

```xml
<garcon-script>
return add_row(
    body="**Passed** on the sample input.",
    title="Verification",
    type="info",
    markdown=True,
    collapsible=True,
    idempotency_key="sample-check-1",
)
</garcon-script>
```

Use a fresh idempotency key for each distinct note. To inspect recent tool calls,
set `read_chats` to Allow or Ask on the executor.

```xml
<garcon-script>
window = read_chat(chat_id(), limit=5, include=["tool-calls"])
return window["messages"]
</garcon-script>
```

## Messages between chats

Messages, replies and resumed prompts arrive in a
[`<garcon-message>` envelope](garcon-script-reference.md#messages-between-chats).
You can quote one inside a Python string. Only a sending function delivers it.
Keep other commands outside the script in separate responses.

## Update existing scripts

Interactive calls no longer accept an options dictionary. Move its fields
into the call as keyword arguments, for example `list_chats(limit=10)`.
Drop empty options dictionaries entirely, as in `list_chats()`. Keep nested
data such as `script_permissions="off"` and ticket patches intact.
Update installed [scripts](garcon-script-preambles.md) and their
guidance as well. [Workflows](workflow-engine.md) use the same names and
keyword arguments after `await`, as in `await wf.list_chats(limit=10)`. A
subscribed producer keeps the positional `emit_signal(signal, key, data)`
directive.

## Authoring and execution

Each executor owns the Script rules for code that originates there. Set them
from **Settings > Server > Executors**. Local starts with the Privileged preset
and so does a new remote executor. For permission-aware
examples, select `All calls` as described in the
[script guide](garcon-script-preambles.md#choose-a-text-or-script-snippet-for-a-chat). Put the opening
and closing tags on separate lines outside Markdown fences.
Put the block at the end of the response, after the last tool call.
A complete block runs with text before or after it. The chat shows the text in
written order: before the block, the script, then after it. The final text of
the turn joins the two parts with a blank line. Only a multiline block allows
text on the closing line. Some providers condense text written before a tool call, and a
block inside that text never reaches Garcon. Keep legacy command directives
out of that message. Garcon ignores fenced examples and assistant messages
with structured questions. Multiple blocks and mixed commands are rejected.
Condensed progress updates never run commands.

For editor completion, put the directory containing [garcon_script.pyi](garcon_script.pyi)
on your Python language server's search path. In a scratch Python file, import
the names you need from `garcon_script` and draft the body inside a function.
Copy only the dedented function body into the block. Garcon supplies the names
at runtime. The stub provides types only. Imports are invalid in the block.

Pass booleans, UTF-8 strings, signed 64-bit integers, finite numbers, lists
and dictionaries with string keys. Empty lists and dictionaries stay distinct.
A returned value may also hold `None` and tuples, which become `null` and lists.
In arguments and `chat_data`, nested nulls, cycles, handles and oversized values are rejected. Each step
starts fresh and checks prior calls against recorded answers. No evaluator
stays alive waiting for [approval](script-permissions.md).

The controller checks the emitting chat, view,
turn, worker and permissions before resolving any host call. A reload or
import can display the historical request or result but cannot run it again.
Only interactive browser history reveals the validated source; shared,
exported, CLI and read-window views redact the source and omit the originating
executor ID.

Wait for the result of one script before sending the next. While a script runs
or waits for approval, Garcon immediately refuses other scripts in the same
chat with `BUSY`. Each refused block counts toward the 25 commands.

Use `return value` to send the agent a JSON value. Without a return statement,
the result is empty and the calls still take effect. A block with no calls or
only `send_message` and `reply_parent` calls stays silent on fallthrough.
A bare `return` or `return None` also stays silent. A computed `None` returns JSON `null`. If another block got
`BUSY` while this script was open, even a silent script sends an empty result
when it finishes.

An agent can run 25 commands before the chat receives new
input. One script block is one command, however many functions it calls, and
reading calls count. Garcon does not run further ones and shows one notice in
the chat. With Script on, a first refused script block also gets one
`COMMAND_LIMIT_REACHED` script error telling the agent to sum up, name open
helper chats and wait for a new message. Later blocks get no notice and no
answer. Messages from other chats and workflow reports still arrive. Workflow
reports, script results and legacy child notifications do not count toward or
reset the limit. A message from another chat or new user input restores the 25
commands. Stop invalidates pending work and approvals. Completed effects remain.

Garcon supplies `args: dict[str, Value]`, which is `{}` in ordinary blocks.
The chat-private `chat_data` dictionary is available whenever Script is on. Mutate entries
without rebinding or deleting the root. Garcon saves changes before each approved call that changes something and at
the end of a successful block. Reads neither check nor save temporary values.
An export saves changes only when it writes a file with `to_file=True`.
A refusal or error discards
changes since the last save. If the block already saved changes, the result
reports `chat-data-status="partlySaved"` and keeps those changes even if the
approved operation failed.
Do not automatically retry an operation with an unknown outcome.
A child report is new input in the parent and may steer its active turn, as
described in the [API reference](garcon-script-reference.md#child-reports).

Ask rules display one approval for the resolved operation. A
session approval matches the approved arguments and target.
Stopping and deleting a direct child have independent permissions.
Deletion never offers session approval. Session approvals apply in every turn of the chat.

Live legacy markup uses the same
[executor Script rules](script-permissions.md) and approval checks as Python
scripts, while keeping its legacy result format. Legacy commands belong at
the end of the assistant's response on their own lines outside code fences,
with no tool calls after them, and never inside condensed progress updates.
Both `garcon-get-chat-id` and `chat_id()` work whenever Script is on.
A workflow's subscribed producer uses only its signal profile with
[emit_signal](workflow-engine.md#execution-contract).

The controller logs cumulative `agent-command-usage` samples at power-of-two
counts. They report queue wait, executor-step round-trip time, validated JSON
bytes, operation outcomes, state failures and suppressed
follow-ups. Typed legacy operations are counted separately from Python scripts. These
process-local logs contain no chat IDs, arguments, transcript text or state
values.
