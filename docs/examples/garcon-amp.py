def specialist(batch, role, task):
    return start_child_chat(role + ": " + task, title=role, ref=batch + "-" + role)


def consult(batch, task):
    design = specialist(batch, "design", task)
    testing = specialist(batch, "testing", task)
    turns = [design, testing]
    watch = watch_child_turns(turns, ref=batch, type="info", title="Amp results", collapsible=True)
    return {"turns": turns, "watch_id": watch["watch_id"]}


def read_answer(child_id, accepted_turn, *, offset=0):
    return get_child_turn(child_id, accepted_turn, offset=offset, limit_bytes=4096)


def cleanup(turns):
    removed = []
    for turn in turns:
        removed.append(delete_child_chat(turn["chat_id"])["chat_id"])
    return removed


preamble(
    name="Garcon Amp",
    description="Compare independent design and testing advice.",
    groups={
        "default": {
            "guidance": "Call consult(batch, task) with a fresh short reference. Save the receipts and wait for both results. The watch notice carries each child's title and complete answer and shows them in one row. When an answer is cut, its next_offset says where read_answer(child_id, accepted_turn, offset=...) continues. After reading both answers, call cleanup(turns) once with the two saved launch receipts to delete the two specialists. It refuses a child that still works. If interrupted, inspect list_children() before taking further action.",
            "exports": [consult, read_answer, cleanup],
        },
    },
)
