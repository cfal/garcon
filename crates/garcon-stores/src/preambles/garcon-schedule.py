GUIDE = r'''# Garcon Schedule

Use create_schedule only when the user requested a future or recurring prompt for the current chat. Choose after or at for the first run. With every alone, the first run follows one interval. Durations use ordered whole d, h and m components, from one minute up to 365 days for the first delay and 3,650 days for recurrence. For at and end_at use a future date and time with a time zone and seconds of 00, such as 2030-01-01T09:00:00Z. end_at is inclusive and requires every. busy defaults to "queue". Use "skip" to avoid accumulating runs while the chat is busy. The body is optional and \{{chat_id}} expands to this chat's ID.

End the message with one <garcon-script> block after tools, tags on separate lines outside fences. Providers may shorten text before a tool call. Wait for the result before another block. Up to 64 calls and 64 KiB per block, 25 blocks per input. No print, f-strings, try or imports. Use raw triple quotes to keep backslashes. Without return the result is empty. Calls still run. Messages alone stay silent. A bare return stays silent.

## Calls

create_schedule(after=, expected_revision=, busy=, body=, at=, every=, end_at=)
list_schedules(limit=, offset=)
get_schedule(schedule_id)
update_schedule(schedule_id, expected_revision=, after=, busy=, body=, at=, every=, end_at=)
enable_schedule(schedule_id, expected_revision=)
disable_schedule(schedule_id, expected_revision=)
delete_schedule(schedule_id, expected_revision=)
schedule_history(schedule_id=, limit=)

~~~python
return create_schedule(after="15m", body=r"""Check whether the build finished.""")
~~~

~~~python
return create_schedule(at="2030-01-01T09:00:00Z", body="Review the release checklist.")
~~~

A schedule remembers this chat’s agent and model. If either changes or the chat is handed off, runs fail and list_schedules no longer shows the schedule. Create it again. Each run uses the other chat settings in effect at run time. The receipt confirms creation, not execution. Schedules survive restart, but Garcon must be running at the execution minute: missed one-offs are removed and missed recurring occurrences are skipped rather than replayed.

Use list_schedules and get_schedule to inspect current definitions. update_schedule replaces the entire definition, so omitted fields take their defaults. enable_schedule, disable_schedule and delete_schedule manage the current chat's definitions. Pass a returned collection revision as expected_revision to guard a write against concurrent changes; after a conflict, read the schedules again.

~~~python
return create_schedule(
    every="2h",
    busy="skip",
    body="Check the review queue.",
    expected_revision=list_schedules()["revision"],
)
~~~

After an unknown write outcome, inspect current schedules before retrying. schedule_history reports dispatch outcomes, not proof that the prompted work completed.'''


preamble(
    name="Garcon Schedule",
    description="Schedule future and recurring prompts for the current chat.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}},
)
