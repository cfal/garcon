# Garcon Script

[Script preambles and examples](garcon-script-preambles.md) · [Interactive API reference](garcon-script-reference.md) · [Operator permissions](script-permissions.md) · [Python editor stub](garcon_script.pyi)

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
or named. Pass optional arguments by keyword, using snake_case names.
With the `list_chats` and `persist` rules allowed, this block lists ten chats
and records that the check ran.

```xml
<garcon-script>
page = list_chats(limit=10, offset=0)
persist["checked"] = True
return page
</garcon-script>
```

## Add a visible note

With the chat's `add_row` rule set to Allow or approved on request, this
appends a collapsed Markdown note without starting a turn. Omit `return`
if the assistant does not need the receipt.

```xml
<garcon-script>
return add_row(
    body="**Passed** on the sample input.",
    title="Verification",
    type="info",
    markdown=True,
    collapsible=True,
    ref="sample-check-1",
)
</garcon-script>
```

Use a fresh reference for each distinct note. To inspect recent tool calls,
set both `read_chat` and `read_chat_details` to Allow or Ask on the executor.
This example also uses `chat_id`.

```xml
<garcon-script>
window = read_chat(chat_id(), limit=5, include=["tool-calls"])
return window["messages"]
</garcon-script>
```

## Update existing scripts

Interactive calls no longer accept an options dictionary. Move its fields
into the call as keyword arguments, for example `list_chats(limit=10)`.
Drop empty options dictionaries entirely, as in `list_chats()`. Keep nested
data such as `script_permissions={"mode": "off"}` and ticket patches intact.
Update installed [script preambles](garcon-script-preambles.md) and their
guidance as well. [Workflows](workflow-engine.md) use the same names and
keyword arguments after `await`, as in `await wf.list_chats(limit=10)`. A
subscribed producer keeps the positional `emit_signal(signal, key, data)`
directive.

## Authoring and execution

Each executor owns the Script rules for code that originates there. Set them
from **Settings > Server > Executors**. Local starts with the Privileged preset
and so does a new remote executor. For permission-aware
examples, follow the
[overlap preamble setup](garcon-script-overlap.md). Put the opening
and closing tags on separate lines outside Markdown fences.
The block must be the last thing in the assistant's response, with no tool
call after it. Some providers condense text written before a tool call, and a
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
Nested nulls, cycles, handles and oversized values are rejected. Each step
starts fresh and checks prior calls against recorded answers. No evaluator
stays alive waiting for [approval](script-permissions.md).

The controller checks the emitting chat, view,
turn, worker and permissions before resolving any host call. A reload or
import can display the historical request or result but cannot run it again.
Only interactive browser history reveals the validated source; shared,
exported, CLI and read-window views redact the source and omit the originating
executor ID.

The controller runs requests in committed order within each chat. A snippet
can return a value, explicitly return `None`, or stay silent with a bare return, expression or fallthrough.
Falling through can still leave a transcript outcome. It does not wake a new
turn on its own. An agent can run 25 commands before the chat receives new
input. One script block is one command, however many functions it calls.
Garcon does not run further ones and shows one notice in the chat. A script
result or a child notification is not new input. Stop invalidates pending work
and approvals. Completed effects remain.

Garcon supplies `args: dict[str, Value]`, which is `{}` in ordinary blocks.
The chat-private `persist` dictionary is available only with the `persist`
permission. Mutate entries
without rebinding or deleting the root. Evaluation failure discards pending
changes. Check the result for persistence status and receipts for effects already admitted.
Do not automatically retry an operation with an unknown outcome.
Child and watch completions are separate transcript updates attached to the
command, never another completion, and follow the parent's outcome. A watch
aggregate may steer the still-active originating turn as described in the
[API reference](garcon-script-reference.md#child-turn-results).

Interactive Ask rules display one approval for the resolved operation. A
session approval matches the approved arguments and target.
Stopping and deleting a direct child have independent permissions.
Deletion never offers session approval. Unattended turns cannot open approval
cards or use interactive session approvals.

Live legacy markup uses the same
[executor Script rules](script-permissions.md) and approval checks as Python
scripts, while keeping its legacy result format. Legacy commands belong at
the end of the assistant's response on their own lines outside code fences,
with no tool calls after them, and never inside condensed progress updates.
Each typed operation maps to one rule, so `garcon-get-chat-id` shares the
`chat_id` rule with `chat_id()`.
A workflow's subscribed producer uses only its signal profile with
[emit_signal](workflow-engine.md#execution-contract).

The controller logs cumulative `agent-command-usage` samples at power-of-two
counts. They report queue wait, executor-step round-trip time, validated JSON
bytes, operation outcomes, state failures and suppressed
follow-ups. Typed legacy operations are counted separately from Python scripts. These
process-local logs contain no chat IDs, arguments, transcript text or state
values.
