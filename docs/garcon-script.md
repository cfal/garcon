# Chat Scripts

When scripts are enabled for the workspace and chat, a live assistant can ask
Garcon to perform a typed operation. For example, a complete block at the edge
of a message can return the ID of the chat that emitted it:

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

The executor evaluates the Lua. The controller checks the emitting chat, view,
turn, worker and permissions before resolving any host call. A reload or
import can display the historical request or result but cannot run it again.

The controller runs requests in committed order within each chat. A snippet
can return a value, explicitly return `nil`, or fall through without a value.
Falling through can still leave a transcript outcome; it does not wake a new
turn on its own. Real conversational input resets the follow-up limit; a
synthetic script result or child notification does not. Stop invalidates
pending work and approvals, not effects that already took place.

The `persist` table is private state for the current chat. A failed script
does not save its changes. It does not undo effects already admitted, either:
the result records known receipts and distinguishes a refusal from an unknown
outcome. Do not automatically retry an operation with an unknown outcome.
Child completion is a separate notification and follows the parent's receipt.

Interactive Ask rules display one approval for the resolved operation. A
session approval matches the approved arguments and target, not every use of
that function. Stopping and deleting a delegated child needs both permissions;
deletion never offers session approval. Unattended turns cannot open approval
cards or use interactive session approvals.

During the markup overlap, a Global chat keeps the previous category switches
only when the script rollout is off and workspace script defaults are
unconfigured. Otherwise live legacy markup uses the typed operation rules
and the same approval checks, while retaining its legacy result format. The
master agent-command switch always applies. A workflow's subscribed producer
uses only its signal profile, not the ordinary approval path.

The controller logs cumulative `agent-command-usage` samples at power-of-two
counts. They report queue wait, executor-step round-trip time, validated JSON
bytes (not link overhead), operation outcomes, state failures and suppressed
follow-ups. Typed legacy operations are counted separately from Lua. These
process-local logs contain no chat IDs, arguments, transcript text or state
values.
