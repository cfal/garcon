def specialist(batch, role, task):
    return start_chat(role + ": " + task, title=role, ref=batch + "-" + role)


def consult(batch, task):
    design = specialist(batch, "design", task)
    testing = specialist(batch, "testing", task)
    turns = [design, testing]
    watch = watch_turns(turns, ref=batch, type="info", title="Amp results", collapsible=True)
    return {"turns": turns, "watch_id": watch["watch_id"]}


def read_answer(child_id, accepted_turn, *, offset=0):
    return get_turn(child_id, accepted_turn, offset=offset, limit_bytes=4096)


preamble(
    name="Garcon Amp",
    description="Compare independent design and testing advice.",
    groups={
        "default": {
            "guidance": "Call consult(batch, task) with a fresh short reference. Save the receipts and wait for both results. The watch notice carries each child's title and complete answer and shows them in one row. When an answer is cut, its next_offset says where read_answer(child_id, accepted_turn, offset=...) continues. If interrupted, inspect list_children() before taking further action.",
            "exports": [consult, read_answer],
        },
    },
)
