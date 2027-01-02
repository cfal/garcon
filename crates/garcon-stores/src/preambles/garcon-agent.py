GUIDE = r'''# Garcon Agent

Use an independent chat for advice, review, implementation or testing that should not run as a direct child of this chat. Resume the existing chat for follow-up work on the same topic and agent. Keep coupled or same-file work together.

End the message with one <garcon-script> block after tools, tags on separate lines outside fences. Providers may shorten text before a tool call. Wait for the result before another block. Up to 64 calls and 64 KiB per block, 25 blocks per input. No print, f-strings, try or imports. Use raw triple quotes to keep backslashes. Without return the result is empty. Calls still run. Messages alone stay silent. A bare return stays silent.

Start and resume prompts take up to 48 KiB of UTF-8. A title is one line of at most 120 characters.

## Calls

list_agents(limit=, offset=, executor_id=)
list_models(agent_id, limit=, offset=, provider_id=, endpoint_id=, executor_id=)
start_chat(prompt, tags=, endpoint_id=, project_path=, message_title=, type=, color=, collapsible=, preambles=, title=, copy_history=, executor_id=, reasoning_effort=, permission_mode=, script_permissions=, model=, agent_id=, provider_id=)
resume_chat(chat_id, prompt, agent_id=, provider_id=, endpoint_id=, model=, reasoning_effort=, permission_mode=, message_title=, type=, color=, collapsible=, allow_steer=)
chat_status(chat_id)
read_chat(chat_id, include=, transcript_view_id=, limit=, text_limit=, ordinal=, before=, after=)
stop_chat(chat_id)

Before starting, check list_agents and list_models. Pass each next_offset as offset to see the next page. On another executor use its executor_id for both lists and the start. Take model, provider_id and endpoint_id from one model entry and reasoning_effort from the agent. A start with agent_id or provider_id also needs model. Never silently substitute a selection.

Set project_path to the exact working directory and tell the helper to stay inside it, not a parent checkout or sibling worktree. Tell the helper to do the work itself and start no agents. Omit title unless the user gave one. For file changes choose permission_mode="bypassPermissions" if the agent offers it and this chat’s mode permits it. Use "plan" only at the user’s request. Select snippets by alias or UUID in preambles, with :group for a named group. Pass preambles=[] for none, or omit it to apply the target's defaults.

Use script_permissions="read-only", "off" or a dictionary of rules. An independent chat has no parent and cannot use reply_parent.

~~~python
return start_chat(
    "Review the current diff yourself. Start no agents.",
    project_path="/work/example",
    agent_id="codex",
    model="synthetic-model",
    preambles=[],
)
~~~

For a direct child that should report, use the report group. An independent start_chat has no parent and cannot use it.

~~~python
return start_child_chat(
    "Review the current diff yourself. Start no agents.",
    project_path="/work/example",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
~~~

Start and resume return admission receipts with chat_id, not the helper's answer; resume also includes delivery. Reports do not arrive automatically. Silence proves nothing: a crash or usage limit leaves no answer. Use chat_status(chat_id) and read_chat(chat_id, limit=3, text_limit=200) in one block to see waiting permissions or questions and the latest answer or error. idle does not mean success.

With a shell tool, sleep before looking, first after about 30 seconds, then after 2, 5 and 10 minutes, and every 10 minutes. Without one, tell the user which chats are running and end the turn. Check the chat again in a later block before stopping or resuming it.

resume_chat keeps omitted settings and project_path. A permission_mode on resume applies to one turn unless you switch agents, which saves it. Garcon refuses a broader permission_mode on start or resume, but resuming a chat already in a broader mode requires approval. A busy chat fails with BUSY and queues nothing. Use allow_steer=True only when steering the active turn is intended, without new settings.

~~~python
resume_chat(
    "1000000000000001",
    r"""Address the review findings and rerun the focused tests.""",
)
~~~

Acceptance is not completion, and completed output is evidence rather than verified success. After a lost or unknown result, inspect the chat and its existing turns before retrying so work is not submitted twice. When a call is refused, report the missing rule, scope or approval. Keep secrets out of prompts, titles and tags unless their transcript visibility is authorized.'''


preamble(
    name="Garcon Agent",
    description="Start, resume and monitor independent Garcon chats.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}},
)
