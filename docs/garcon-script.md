# Garcon Script

[Interactive API reference](garcon-script-reference.md) · [Operator permissions](script-permissions.md) · [Python editor stub](garcon_script.pyi)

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

## Add a visible note

With the chat's `add_row` rule set to Allow or approved on request, this
appends a collapsed Markdown note without starting a turn. Omit `return`
if the assistant does not need the receipt.

```xml
<garcon-script>
return add_row({
    "title": "Verification",
    "body": "**Passed** on the sample input.",
    "type": "info",
    "markdown": True,
    "collapsible": True,
    "ref": "sample-check-1"
})
</garcon-script>
```

Use a fresh reference for each distinct note. To inspect recent tool calls,
enable executor workspace reads and grant both `read_chat` and
`read_chat_details`. This example also uses `chat_id`.

```xml
<garcon-script>
window = read_chat(chat_id(), {"limit": 5, "include": ["tool-calls"]})
return window["messages"]
</garcon-script>
```

## Authoring and execution

Enable agent commands and Scripts in Settings. For permission-aware examples,
follow the [overlap preamble setup](garcon-script-overlap.md). Put the opening
and closing tags on separate lines at the beginning or end of the message.
Keep legacy command directives out of that message. Garcon ignores fenced
examples and assistant messages with structured questions. Multiple blocks
and mixed commands are rejected.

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

The controller runs requests in committed order within each chat. A snippet
can return a value, explicitly return `None`, or stay silent with a bare return, expression or fallthrough.
Falling through can still leave a transcript outcome. It does not wake a new
turn on its own. Real conversational input resets the follow-up limit. A
synthetic script result or child notification does not. Stop invalidates
pending work and approvals. Completed effects remain.

Garcon supplies `args: dict[str, Value]`, which is `{}` in ordinary blocks.
The chat-private `persist` dictionary is available only with the `persist`
permission. Mutate entries
without rebinding or deleting the root. Evaluation failure discards pending
changes. Check the result for persistence status and receipts for effects already admitted.
Do not automatically retry an operation with an unknown outcome.
Child completion is a separate notification and follows the parent's receipt.

Interactive Ask rules display one approval for the resolved operation. A
session approval matches the approved arguments and target.
Stopping and deleting a direct child have independent permissions.
Deletion never offers session approval. Unattended turns cannot open approval
cards or use interactive session approvals.

During the markup overlap, a Global chat keeps the previous category switches
only when the script rollout is off and workspace script defaults are
unconfigured. Otherwise live legacy markup uses the typed operation rules
and the same approval checks, while retaining its legacy result format. The
master agent-command switch always applies. A workflow's subscribed producer
uses only its signal profile with [emit_signal](workflow-engine.md#execution-contract).

The controller logs cumulative `agent-command-usage` samples at power-of-two
counts. They report queue wait, executor-step round-trip time, validated JSON
bytes, operation outcomes, state failures and suppressed
follow-ups. Typed legacy operations are counted separately from Python scripts. These
process-local logs contain no chat IDs, arguments, transcript text or state
values.

## Migrating chat calls

Replace `start_agent`, `resume_agent` and `stop_agent` with `start_chat`,
`resume_chat` and `stop_chat` in Python and rule dictionaries. Apply the
same renames to `wf` methods, keeping their workflow arguments. Agent
declarations, `agent_id` and `list_agents` stay the same.

In interactive scripts, replace `children` with `list_children` in calls
and rules. Replace `set_tags` with `set_chat_tags` under the existing
`manage_chats` rule. Use `stop_chat(chat_id)` to stop work. Replace
`stop_agent(chat_id, {"remove": True})` with `delete_chat(chat_id)`
and rename the `remove_agent` rule to `delete_chat`. Both calls return
only `chat_id` in a dictionary. Drop any checks for `removed`. Old Python
names and stop options are rejected. Update saved Python snippets and
workflow source before using them again.

Garcon migrates saved workspace and chat rules when it reads them. Previously,
deletion required both stopping and removal. The migration keeps the stricter
choice for deletion. If a custom chat set one of those rules to Ask and
inherited the other, deletion starts at Deny to preserve any inherited
denial. Review `delete_chat` in the chat’s script permissions to change it.
After migration, editing `stop_chat` has no effect on `delete_chat`.
