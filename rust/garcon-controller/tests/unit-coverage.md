# Unit coverage dispositions

One row per original unit test file owned by `garcon-controller`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions". Rust paths are relative to this
crate unless they name another crate. A Rust test that ports an original title
carries that title in snake case, with a parameterized title's placeholder
removed. `Missing` lists the original titles that have no Rust test of that name;
a file named with its test count stands for the original file without carrying
every title by name.

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/__tests__/architecture-budgets.test.js | 4 | unreviewed |  |
| server/controller/__tests__/config.test.js | 21 | unreviewed |  |
| server/controller/__tests__/error-codes.test.js | 3 | unreviewed |  |
| server/controller/__tests__/execution-control-plane.test.js | 2 | unreviewed |  |
| server/controller/__tests__/required-safety-dependencies.test.ts | 1 | unreviewed |  |
| server/controller/__tests__/server-event-wiring.test.js | 63 | tests | [Title inventory](../../garcon-http/tests/server-event-wiring-coverage.md) names Rust counterparts for 37 declarations and flags the other 26 as missing or partial. All six warden callouts have counterparts. |
| server/controller/__tests__/startup-migration-progress.test.js | 3 | unreviewed |  |
| server/controller/attachments/__tests__/support.test.js | 5 | unreviewed |  |
| server/controller/attachments/__tests__/validation.test.js | 11 | unreviewed |  |
| server/controller/cli-updates/__tests__/cli-update-service.test.ts | 5 | unreviewed |  |
| server/controller/git/__tests__/commit-generation-boundary.test.ts | 2 | unreviewed |  |
| server/controller/git/__tests__/commit-generation-repository.test.js | 6 | unreviewed |  |
| server/controller/git/__tests__/commit-prefix.test.js | 22 | unreviewed |  |
| server/controller/git/__tests__/http-error-mapping.test.js | 9 | unreviewed |  |
| server/controller/git/__tests__/http-error.test.ts | 3 | unreviewed |  |
| server/controller/lib/__tests__/command-http-error.test.js | 1 | tests | `commandHttpError` is `command_error_response` in `garcon-http/src/routes/chat_commands/` (`fork_handoff.rs` and the other command modules); no Rust test asserts its envelope. Missing: `keeps command validation and domain errors in the same HTTP envelope`. |
| server/controller/lib/__tests__/command-project-path.test.js | 3 | tests | `garcon-execution/src/command_project_path/tests.rs` (1 test) stand for the file. Missing: `preserves nonblank paths before inspection`, `returns the canonical path from a successful inspection`, `preserves caller-specific errors for every unavailable reason`. |
| server/controller/lib/__tests__/command-provider-errors.test.ts | 1 | tests | `commandHttpError` is `command_error_response` in `garcon-http/src/routes/chat_commands/` (`fork_handoff.rs` and the other command modules); no Rust test asserts its envelope. Missing: `preserves command failure and retry policy: %s`. |
| server/controller/lib/__tests__/compose-routes.test.js | 2 | unreviewed |  |
| server/controller/lib/__tests__/http-compression.test.js | 45 | unreviewed |  |
| server/controller/lib/__tests__/http-request.test.js | 5 | unreviewed |  |
| server/controller/lib/__tests__/http-route.test.js | 25 | unreviewed |  |
| server/controller/lib/__tests__/rate-limit.test.js | 8 | unreviewed |  |
| server/controller/lib/__tests__/shutdown.test.js | 10 | unreviewed |  |
| server/controller/lib/__tests__/task-worker.test.js | 2 | unreviewed |  |
| server/controller/lib/__tests__/websocket-auth.test.js | 3 | unreviewed |  |
| server/controller/migrations/__tests__/chat-id-migration.test.js | 3 | unreviewed |  |
| server/controller/migrations/__tests__/chat-relationships-split.test.js | 6 | unreviewed |  |
| server/controller/migrations/__tests__/core-record-migration.test.js | 10 | unreviewed |  |
| server/controller/migrations/__tests__/fork-ordinal-migration.test.js | 4 | unreviewed |  |
| server/controller/migrations/__tests__/workspace-migrations.test.js | 8 | unreviewed |  |
| server/controller/migrations/carryover/__tests__/carryover-migration-budget.test.js | 6 | unreviewed |  |
| server/controller/migrations/carryover/__tests__/chat-carryover-migration.test.js | 28 | unreviewed |  |
| server/controller/notifications/__tests__/attention-tracker.test.js | 35 | recording | tests/cases/attention-tracker (14 scenarios through `tests/oracles/attention-tracker.ts`, each driving the real tracker with transcript commits, idles, stops and failures and comparing the HTML it sends), replayed by `src/attention_tracker/tests.rs`: `original_attention_tracker_cases_match`. 26 titles have a scenario; the [title inventory](notifications-coverage.md) maps each. Missing: `suppresses %s notifications for literal execution` (the failed variant), `deduplicates permission notifications by occurrence`, `tracks distinct permission occurrence UUIDs separately`, `clears pending permission on control removal`, `clears pending permissions on a control clear`, `bounds dispatch-failure details without a ledger terminal`, `clears excerpts and outcomes on %s without affecting other chats` (`emitChatRemoved` and the other chats), `does NOT send idle notification when permission is pending`, `logs the Garcon chat id when Telegram delivery fails`. |
| server/controller/notifications/__tests__/late-permission-attention.test.js | 1 | recording | tests/cases/attention-tracker, scenario 8 (an inert permission arriving after its chat was removed, then an idle that still notifies), replayed by `src/attention_tracker/tests.rs`: `original_attention_tracker_cases_match`. |
| server/controller/notifications/__tests__/telegram-settings-store.test.js | 7 | tests | garcon-stores `src/telegram_settings_store/tests.rs`: `quarantines_corrupt_settings_without_overwriting_the_bot_token` (same name); `creates_and_completes_a_one_time_recipient_link_and_clears_all_settings_with_token` carries `persists the bot token without exposing it through remote settings`, `clears all Telegram settings with the bot token` and `creates and completes a one-time recipient link`; `applies_offsets_monotonically_and_only_publishes_after_durability` carries `does not publish Telegram mutations that fail to persist`, `applies offsets monotonically and publishes a recipient and offset in one durable write` and `rejects results after link expiry without changing persisted state`. No title is missing; the six carried under another name still need the original's name. |
| server/controller/notifications/__tests__/telegram.test.js | 10 | recording | tests/cases/telegram (19 cases through `tests/oracles/telegram.ts`: a configured state, five sends, eight identities and five link resolutions, each with its reply), replayed by `src/telegram/tests.rs`: `original_telegram_cases_match`. Every title has a case. |
| server/controller/projects/__tests__/project-admission.test.js | 4 | unreviewed |  |
| server/controller/projects/__tests__/working-directory-settlement.test.js | 7 | unreviewed |  |
| server/controller/prompt-refinement/__tests__/refine-prompt.test.js | 16 | unreviewed |  |
| server/controller/terminals/__tests__/controller.test.js | 2 | unreviewed |  |
| server/controller/usage/__tests__/usage-service.test.ts | 6 | unreviewed |  |
