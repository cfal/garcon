ROSTER = "garcon_manager_roster"


def garcon_manager_init():
    children = list_child_chats(limit=100)
    if "next_offset" in children:
        return {"error": "Inspect all child pages before managing this team"}
    roster = {}
    for child in children["items"]:
        label = child.get("ref", "")
        if label.startswith("team-") and not child["archived"]:
            if label in roster:
                return {"error": "Ambiguous child reference", "ref": label}
            roster[label] = child["chat_id"]
    for label, previous in chat_data.get(ROSTER, {}).items():
        if roster.get(label) != previous:
            return {"error": "Check missing or changed child", "ref": label}
    chat_data[ROSTER] = roster
    return {"members": roster}


def add_agent(label, task):
    team = garcon_manager_init()
    if "error" in team:
        return team
    key = "team-" + label
    if key in team["members"]:
        return {"error": "Already assigned", "chat_id": team["members"][key]}
    child = start_child_chat(task, ref=key, preambles=["self:member"])
    chat_data[ROSTER][key] = child["chat_id"]
    return child


def message_team(label, body):
    target = chat_data[ROSTER]["team-" + label]
    return resume_child_chat(target, body, allow_steer=True)


def remove_agent(label):
    key = "team-" + label
    receipt = archive_child_chat(chat_data[ROSTER][key])
    chat_data[ROSTER].pop(key)
    return receipt


def message_manager(body):
    return reply_parent(body)


preamble(
    name="Garcon Manager",
    version="1.0",
    description="Coordinate direct children by label.",
    groups={
        "default": {
            "guidance": "Run garcon_manager_init() first. Use add_agent(label, task) once per new label, message_team(label, body) for follow-ups and remove_agent(label) only for idle members. Archiving keeps the child in list_child_chats() with archived set to True, so the roster skips it. Investigate uncertain delivery before retrying.",
            "exports": [garcon_manager_init, add_agent, message_team, remove_agent],
        },
        "member": {
            "guidance": "Use message_manager(body) once to report findings and blockers. Do not acknowledge acknowledgments.",
            "exports": [message_manager],
        },
    },
)
