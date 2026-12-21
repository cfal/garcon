def specialist(batch, role, task):
    return start_chat(role + ": " + task, ref=batch + "-" + role)


def consult(batch, task):
    design = specialist(batch, "design", task)
    testing = specialist(batch, "testing", task)
    turns = [design, testing]
    watch = watch_turns(turns, ref=batch)
    return {"turns": turns, "watch_id": watch["watch_id"]}


def read_answer(child_id, accepted_turn, *, offset=0):
    return get_turn(child_id, accepted_turn, offset=offset, limit_bytes=4096)


preamble(
    name="Garcon Amp",
    description="Compare independent design and testing advice.",
    groups={
        "default": {
            "guidance": "Call consult(batch, task) with a fresh short reference. Save the receipts and wait for both results. Use read_answer(child_id, accepted_turn) for longer answers, then pass offset=next_offset for each later page. If interrupted, inspect list_children() before taking further action.",
            "exports": [consult, read_answer],
        },
    },
)
