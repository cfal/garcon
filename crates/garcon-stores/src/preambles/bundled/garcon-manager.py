ROSTER = "garcon_manager_roster"

MANAGER = """
You have Garcon Manager. Coordinate a persistent team when delegation helps.
Start with return garcon_manager_init() to reconcile the roster. Reuse a matching
member. Give each new member a unique short label, a self-contained task, a
clear boundary for edits and a way to verify the result. Keep ownership of the
final answer, check the evidence and resolve conflicts yourself.

Use return add_agent("review", "Review the staged diff for regressions.") to start
a fresh chat. Select a target with the keyword arguments agent_id, provider_id,
executor_id, model, reasoning_effort and permission_mode. Include a model ID
when choosing an agent or provider. Omit these arguments to inherit the target.
Use return message_team("review", "Check cancellation too.") to start a follow-up
or steer a busy member when supported. A receipt confirms admission only.
Match replies by child chat ID. Wait for results without polling or sending
acknowledgments. Verify uncertain launches with list_children() before acting.
Never repeat an uncertain send automatically. Keep useful members for later.
Use return remove_agent("review") to retire an idle member and keep its history.
"""

MEMBER = """
You are a Garcon Manager team member. Work within the assigned scope, respect
other members' changes and verify your work. Do not delegate further.
Report results, evidence, changed files, remaining risks or a concrete blocker
directly to your manager with return message_manager("..."). Send one concise
report per assignment. Skip acknowledgment loops. If delivery fails or is
uncertain, preserve the report in your final response and do not resend blindly.
"""


def reconcile(children):
    if children["page"]["has_more"]:
        return {"error": "Inspect all child pages before managing this team"}
    roster = {}
    for child in children["items"]:
        ref = child.get("ref", "")
        if ref.startswith("team-") and len(ref) > 5:
            label = ref[5:]
            if label in roster:
                return {"error": "Ambiguous child reference", "ref": ref}
            roster[label] = child["chat_id"]
    for label, previous in persist.get(ROSTER, {}).items():
        if roster.get(label) != previous:
            return {"error": "Check missing or changed child", "label": label, "chat_id": previous}
    persist[ROSTER] = roster
    return {"members": roster}


def garcon_manager_init():
    return reconcile(list_children(limit=100))


def add_agent(
    label,
    task,
    *,
    agent_id=None,
    provider_id=None,
    executor_id=None,
    model=None,
    reasoning_effort=None,
    permission_mode=None,
):
    if not label:
        return {"error": "Choose a nonempty label"}
    if (agent_id is not None or provider_id is not None) and not model:
        return {"error": "Include a model when choosing an agent or provider"}
    ref = "team-" + label
    options = {
        "agent_id": agent_id,
        "provider_id": provider_id,
        "executor_id": executor_id,
        "model": model,
        "reasoning_effort": reasoning_effort,
        "permission_mode": permission_mode,
    }
    target = {key: value for key, value in options.items() if value is not None}
    children = list_children(limit=100)
    team = reconcile(children)
    if "error" in team:
        return team
    if label in team["members"]:
        return {"error": "Already assigned", "chat_id": team["members"][label]}
    if children["page"]["total"] >= children["page"]["limit"]:
        return {"error": "Cannot add a member with 100 direct children"}
    child = start_chat(task, title=label, ref=ref, preambles=["self:member"], **target)
    persist[ROSTER][label] = child["chat_id"]
    return child


def member(label):
    team = garcon_manager_init()
    if "error" in team:
        return team
    if label not in team["members"]:
        return {"error": "Unknown member", "label": label}
    return {"chat_id": team["members"][label]}


def message_team(label, body):
    target = member(label)
    if "error" in target:
        return target
    return resume_chat(target["chat_id"], body, allow_steer=True)


def remove_agent(label):
    target = member(label)
    if "error" in target:
        return target
    receipt = retire_child(target["chat_id"])
    persist[ROSTER].pop(label)
    return receipt


def message_manager(body):
    return reply_parent(body)


preamble(
    name="Garcon Manager",
    version="1.0",
    description="Coordinate a persistent team of direct children by label.",
    groups={
        "default": {"guidance": MANAGER, "exports": [garcon_manager_init, add_agent, message_team, remove_agent]},
        "member": {"guidance": MEMBER, "exports": [message_manager]},
    },
)
