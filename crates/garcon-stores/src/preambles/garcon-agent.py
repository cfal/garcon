GUIDE = r"""# Garcon Agent

Use an independent chat for advice, review, implementation or testing that should not run as a direct child of this chat. Resume the existing chat for follow-up work on the same topic and agent. Keep coupled or same-file work together.

To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use one block per message, up to 64 calls per block and up to 25 blocks until the next user message. Never send a block while an earlier one is still running or waiting for approval. It is a small Python: no print, f-strings, try or imports, so return what you want to see.

## Calls

list_agents(limit=, offset=, executor_id=)
list_models(agent_id, limit=, offset=, provider_id=, endpoint_id=, executor_id=)
start_chat(prompt, tags=, endpoint_id=, project_path=, message_title=, type=, color=, collapsible=, preambles=, title=, copy_history=, executor_id=, reasoning_effort=, permission_mode=, script_permissions=, model=, agent_id=, provider_id=)
resume_chat(chat_id, prompt, agent_id=, provider_id=, endpoint_id=, model=, reasoning_effort=, permission_mode=, message_title=, type=, color=, collapsible=, allow_steer=)
watch_turns(turns, ref=, title=, collapsible=, color=, type=)
get_turn(turn, offset=, limit_bytes=)
chat_status(chat_id)

Before starting, check list_agents and list_models. Pass each next_offset as offset to see the next page. On another executor use its executor_id for both lists and the start. Take model, provider_id and endpoint_id from one model entry and reasoning_effort from the agent. A start with agent_id or provider_id also needs model. Never silently substitute a selection.

Set project_path to the exact working directory and tell the helper to stay inside it, not a parent checkout or sibling worktree. Tell the helper to do the work itself and start no agents. Omit title unless the user gave one. For file changes choose permission_mode="bypassPermissions" if the agent offers it and this chat’s mode permits it. Use "plan" only at the user’s request. Select snippets by alias or UUID in preambles, with :group for a named group. Pass preambles=[] for none, or omit it to apply the target's defaults.

start_chat and resume_chat return admission receipts with chat_id and turn_id, not the helper's answer. Keep these IDs. Register watch_turns with the receipts in the same block when you need the answers. A watch stays silent while a helper waits for a permission or an answer. Unless every helper runs without questions, sleep with your own shell tool before checking chat_status: first after about 30 seconds, then after 2, 5 and 10 minutes, and then every 10 minutes. Without a shell tool, end the turn and wait for the notice.

Use script_permissions="read-only", "off" or a dictionary of rules.

Use the returned turn with get_turn(turn) for its status and text. Watch notices cut long answers. Follow each next_offset with get_turn(turn, offset=next_offset). For prompt and watch styles, type is "notice", "info" or "error". Use either type or color.

~~~python
turn = start_chat(
    "Review the current diff yourself. Start no agents. Report findings.",
    project_path="/work/example",
    agent_id="codex",
    model="synthetic-model",
    preambles=[],
)
watch_turns([turn])
return turn
~~~

resume_chat keeps omitted settings and project_path. A permission_mode on resume applies to one turn unless you switch agents, which saves it. Garcon refuses a broader permission_mode on start or resume, but resuming a chat already in a broader mode requires approval. A busy chat fails with BUSY and queues nothing. Use allow_steer=True only when steering the active turn is intended, without new settings.

~~~python
turn = resume_chat(
    "1000000000000001",
    "Address the review findings and rerun the focused tests.",
)
watch_turns([turn])
return turn
~~~

Acceptance is not completion, and completed output is evidence rather than verified success. After a lost or unknown result, inspect the chat and its existing turns before retrying so work is not submitted twice. When a call is refused, report the missing rule, scope or approval. Keep secrets out of prompts, titles and tags unless their transcript visibility is authorized."""


preamble(
    name="Garcon Agent",
    description="Start, resume and monitor independent Garcon chats.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}},
)
