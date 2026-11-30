# Notification test disposition

One row per declaration of the notification test files that `garcon-controller`
owns. A scenario is a recorded case of `tests/cases/attention-tracker`: the
oracle of `tests/oracles/attention-tracker.ts` drives the real tracker with
transcript commits, idles, stops and failures and records the HTML it sends.

## attention-tracker.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| suppresses %s notifications for literal execution | `src/attention_tracker/tests/gaps.rs`: `suppresses_notifications_for_literal_execution` covers all five variants. Scenario 9 also covers four. |
| sends HTML notification with user message and permission info | Scenario 8. |
| uses agentId from the chat registry in notification metadata | Scenario 1. |
| deduplicates permission notifications by occurrence | `src/attention_tracker/tests/gaps.rs`: `deduplicates_permission_notifications_by_occurrence`. |
| tracks distinct permission occurrence UUIDs separately | `src/attention_tracker/tests/gaps.rs`: `tracks_distinct_permission_occurrence_uuids_separately`. |
| clears pending permission on control removal | `src/attention_tracker/tests/gaps.rs`: `clears_pending_permission_on_control_removal`. |
| clears pending permissions on a control clear | `src/attention_tracker/tests/gaps.rs`: `clears_pending_permissions_on_a_control_clear`. |
| ignores idle without a terminal outcome, including late output after consumption | Scenario 2. |
| coalesces queued turns and uses the last committed input, including steer | Scenario 2. |
| prefers the terminal final response and bounds retained excerpts | Scenario 3. |
| preserves exact excerpt limits and HTML for %s notifications | Scenario 3 and 4. |
| bounds input titles and committed assistant excerpts without a generated title or final response | Scenario 5. |
| bounds dispatch-failure details without a ledger terminal | `src/attention_tracker/tests/gaps.rs`: `bounds_dispatch_failure_details_without_a_ledger_terminal`. |
| reports a dispatch failure without a ledger terminal | Scenario 6. |
| reports a later control-turn failure without requiring another user input | Scenario 6. |
| preserves a committed terminal when the same dispatch also reports failure | Scenario 6. |
| clears excerpts and outcomes on %s without affecting other chats | `src/attention_tracker/tests/gaps.rs`: `clears_excerpts_and_outcomes_on_view_replacement_or_chat_removal_without_affecting_other_chats`. |
| uses cached metadata when live input is unavailable | Scenario 6. |
| sends notification with user message as title and response | Scenario 5. |
| shows generated title with quoted user message when title exists | Scenario 1. |
| falls back to truncated chat ID when no live context or metadata exists | Scenario 13. |
| sends failed notification with detail instead of response | Scenario 4 and 14. |
| sends failed notification when turn finishes with non-zero exit code | Scenario 14. |
| sends one notification for repeated idle events from one settle | Scenario 2. |
| re-arms idle notification delivery when new messages arrive | Scenario 14. |
| does NOT send idle notification when permission is pending | `src/attention_tracker/tests/gaps.rs`: `does_not_send_idle_notification_when_permission_is_pending`. |
| clears pending permission state when a chat is removed | Scenario 8. |
| shortens home directory path in footer | Scenario 5. |
| reports a later reservation-only stop once without another input | Scenario 6. |
| sends stopped notification with user message as title | Scenario 14. |
| does not report %s as an acknowledged stop | Scenario 8. |
| sends nothing when telegram is disabled | Scenario 10. |
| sends nothing when recipient is not linked | Scenario 12. |
| sends nothing when telegram notifier is not configured | Scenario 11. |
| logs the Garcon chat id when Telegram delivery fails | `src/attention_tracker/tests/gaps.rs`: `logs_the_garcon_chat_id_when_telegram_delivery_fails`. |

## late-permission-attention.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| [TLV5-PERM.11-NOTIFIER-UNIT-01] ignores late inert permission history without suppressing idle attention | Scenario 8. |
