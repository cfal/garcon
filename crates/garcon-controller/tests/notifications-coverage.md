# Notification test disposition

One row per declaration of the notification test files that `garcon-controller`
owns. A scenario is a recorded case of `tests/cases/attention-tracker`: the
oracle of `tests/oracles/attention-tracker.ts` drives the real tracker with
transcript commits, idles, stops and failures and records the HTML it sends.

## attention-tracker.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| suppresses %s notifications for literal execution | Scenario 9 suppresses completion, dispatch failure, stop and permission; scenario 15 suppresses a failed ledger terminal. |
| sends HTML notification with user message and permission info | Scenario 8. |
| uses agentId from the chat registry in notification metadata | Scenario 1. |
| deduplicates permission notifications by occurrence | Scenario 16 commits the same occurrence twice and sends once. |
| tracks distinct permission occurrence UUIDs separately | Scenarios 17 and 22 distinguish two occurrences and leave the second pending after cancelling the first. |
| clears pending permission on control removal | Scenario 18 holds a dispatch failure behind a permission, cancels that occurrence, and reports the failure. |
| clears pending permissions on a control clear | Scenario 19 clears the permission on a ledger terminal, as the original fixture does, and reports completion. |
| ignores idle without a terminal outcome, including late output after consumption | Scenario 2. |
| coalesces queued turns and uses the last committed input, including steer | Scenario 2. |
| prefers the terminal final response and bounds retained excerpts | Scenario 3. |
| preserves exact excerpt limits and HTML for %s notifications | Scenario 3 and 4. |
| bounds input titles and committed assistant excerpts without a generated title or final response | Scenario 5. |
| bounds dispatch-failure details without a ledger terminal | Scenario 20 compares the exact truncation and HTML for a dispatch failure without a ledger terminal. |
| reports a dispatch failure without a ledger terminal | Scenario 6. |
| reports a later control-turn failure without requiring another user input | Scenario 6. |
| preserves a committed terminal when the same dispatch also reports failure | Scenario 6. |
| clears excerpts and outcomes on %s without affecting other chats | Scenarios 7 and 21 replace the view or remove c1 while still delivering c2 and never reusing the removed excerpts. |
| uses cached metadata when live input is unavailable | Scenario 6. |
| sends notification with user message as title and response | Scenario 5. |
| shows generated title with quoted user message when title exists | Scenario 1. |
| falls back to truncated chat ID when no live context or metadata exists | Scenario 13. |
| sends failed notification with detail instead of response | Scenario 4 and 14. |
| sends failed notification when turn finishes with non-zero exit code | Scenario 14. |
| sends one notification for repeated idle events from one settle | Scenario 2. |
| re-arms idle notification delivery when new messages arrive | Scenario 14. |
| does NOT send idle notification when permission is pending | Scenario 22 holds a pending failure behind the remaining permission despite an idle event. |
| clears pending permission state when a chat is removed | Scenario 8. |
| shortens home directory path in footer | Scenario 5. |
| reports a later reservation-only stop once without another input | Scenario 6. |
| sends stopped notification with user message as title | Scenario 14. |
| does not report %s as an acknowledged stop | Scenario 8. |
| sends nothing when telegram is disabled | Scenario 10. |
| sends nothing when recipient is not linked | Scenario 12. |
| sends nothing when telegram notifier is not configured | Scenario 11. |
| logs the Garcon chat id when Telegram delivery fails | `src/attention_tracker/tests.rs::logs_the_garcon_chat_id_when_telegram_delivery_fails` distinguishes the Garcon chat ID in the warning from the Telegram recipient. |

## late-permission-attention.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| [TLV5-PERM.11-NOTIFIER-UNIT-01] ignores late inert permission history without suppressing idle attention | Scenario 8. |
