# Workflow Journal V1 Fixture

`workflow-journal-v1.sql` is an export of a synthetic workspace written by
Garcon at `16746899bfad851728c36038dbe400cdda6bace1`. It uses the controller's
workflow driver test harness at that revision: start the draft with two
launch credits, wake it, acknowledge one managed launch, deliver the fake
agent's successful terminal evidence, and wait for the review decision.
Then drain the driver and close the journal before exporting it.

The Lua source, bundle and operation digests, Start receipt, native attempt,
checkpoint, and pending decision came from that old code. The SQL recreates
the original schema and rows with `user_version = 1`; it does not derive
either from the current store. No real chats, credentials, or workspace
paths were used. `/synthetic/project` is the original fake admission target.
The only normalized row value is the store's randomly generated instance ID,
replaced with a fixed synthetic UUID. Nothing in the run refers to that ID.

The regression opens an independent copy for each decision. Approval
returns the retained agent result. Choosing `fork` is still disallowed:
the V1 destination declared a different source. Neither choice can dispatch
the settled agent again.
