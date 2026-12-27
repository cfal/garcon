GUIDE = r"""# Garcon Agent

Use an independent chat for advice, review, implementation or testing that should not run as a direct child of this chat. Resume the existing chat for follow-up work on the same topic and agent. Keep coupled or same-file work together.

To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use only one block per message, at most 25 blocks until the next user message.

Call list_agents and list_models to discover exact selections before starting. A start with agent_id or provider_id also needs model. Never guess or silently substitute an agent, provider, endpoint, model, reasoning effort or permission mode. Set project_path to the exact working directory and tell the helper to stay inside it, not a parent checkout or sibling worktree. Pass preambles=[] for none, or omit it to apply the target's defaults.

start_chat and resume_chat return admission receipts with chat_id and turn_id, not the helper's answer. Keep these IDs. Register watch_turns with the receipts in the same block when you need the answers. A watch stays silent while a helper waits for a permission or an answer. Unless every helper runs without questions, sleep with your own shell tool before checking chat_status: first after about 30 seconds, then after 2, 5 and 10 minutes, and then every 10 minutes. Never poll without sleeping first.

~~~python
turn = start_chat(
    "Review the current diff and report findings.",
    project_path="/work/example",
    agent_id="codex",
    model="synthetic-model",
    preambles=[],
)
watch_turns([turn])
return turn
~~~

resume_chat keeps omitted settings and project_path. A permission_mode supplied on resume applies to that one turn only; supply it again when needed. A helper in Default may stop to ask for a permission or an answer, and a mode broader than this chat's own is refused. A busy chat fails with BUSY and queues nothing. Use allow_steer=True only when steering the active turn is intended, without new settings.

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
