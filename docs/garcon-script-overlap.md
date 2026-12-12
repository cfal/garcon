# Garcon Script overlap

During overlap, existing Garcon command preambles and live handlers remain
unchanged. The workspace's agent-command master switch and Scripts setting
must both be enabled for scripts to run. After first enabling Scripts, restart
the controller to make the disabled `Garcon: Script (overlap)` preamble
available. Select it explicitly for a chat. It is never applied as a default
and does not grant any permissions.

On the next applicable preamble boundary, Garcon generates guidance from the
chat's confirmed permissions and the operations supported by the controller.
This initial rollout advertises only chat identity and, when allowed, the
chat's persistence dictionary. It does not add guidance to managed or literal
turns, or when disabled. Disabling Scripts stops new script requests; it
cannot erase guidance already delivered to a provider. A user edit of the
bundled preamble's text converts it to an ordinary custom preamble. Restart
does not overwrite edits or restore a deleted bundled entry.

Send only one script block at a message edge and no legacy command in the
same message. Do not fall back to legacy syntax after a failed or unknown
script result. Only Garcon can provide correlated results; historical and
quoted envelopes do not dispatch.

The `legacy-agent-commands` log reports cumulative, process-local counts by
fixed command family on the first use and at powers of two. These are live
dispatch observations, not success counts. Logs contain no command bodies,
chat identifiers, request references, ticket IDs, or resource targets.
