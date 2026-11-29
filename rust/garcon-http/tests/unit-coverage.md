# Unit coverage dispositions

One row per original unit test file owned by `garcon-http`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/routes/__tests__/agent-cli-updates.test.ts | 3 | unreviewed |  |
| server/controller/routes/__tests__/agent-turn-receipt.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/auth.test.js | 7 | unreviewed |  |
| server/controller/routes/__tests__/chat-boards.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/chat-clear.test.js | 2 | unreviewed |  |
| server/controller/routes/__tests__/chat-export.test.js | 4 | unreviewed |  |
| server/controller/routes/__tests__/chat-handoff-artifact.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/chat-parent.test.js | 2 | unreviewed |  |
| server/controller/routes/__tests__/chat-preambles.test.js | 7 | unreviewed |  |
| server/controller/routes/__tests__/chat-rows.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/chat-snapshot.test.js | 8 | unreviewed |  |
| server/controller/routes/__tests__/chat-tags.test.js | 5 | unreviewed |  |
| server/controller/routes/__tests__/chat-ticket-source.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/chats-archive.test.js | 11 | unreviewed |  |
| server/controller/routes/__tests__/chats-command-routes.test.js | 50 | unreviewed |  |
| server/controller/routes/__tests__/chats-fork.test.js | 11 | unreviewed |  |
| server/controller/routes/__tests__/chats-last-selected.test.js | 6 | unreviewed |  |
| server/controller/routes/__tests__/chats-messages.test.js | 13 | unreviewed |  |
| server/controller/routes/__tests__/chats-read.test.js | 18 | unreviewed |  |
| server/controller/routes/__tests__/chats-reorder.test.js | 16 | unreviewed |  |
| server/controller/routes/__tests__/chats-search.test.js | 30 | unreviewed |  |
| server/controller/routes/__tests__/chats-start.test.js | 12 | unreviewed |  |
| server/controller/routes/__tests__/chats-title.test.js | 13 | unreviewed |  |
| server/controller/routes/__tests__/chats-validate-start.test.js | 11 | unreviewed |  |
| server/controller/routes/__tests__/combined-messages.test.js | 11 | unreviewed |  |
| server/controller/routes/__tests__/executor-public-url.test.ts | 7 | unreviewed |  |
| server/controller/routes/__tests__/executor-target.test.ts | 2 | unreviewed |  |
| server/controller/routes/__tests__/files-identity.test.js | 10 | unreviewed |  |
| server/controller/routes/__tests__/files.test.js | 45 | unreviewed |  |
| server/controller/routes/__tests__/folders.test.js | 8 | unreviewed |  |
| server/controller/routes/__tests__/gh.test.js | 6 | unreviewed |  |
| server/controller/routes/__tests__/git-commit-message-settings.test.js | 13 | unreviewed |  |
| server/controller/routes/__tests__/git-comparisons.test.js | 6 | unreviewed |  |
| server/controller/routes/__tests__/git-input-boundaries.test.js | 11 | unreviewed |  |
| server/controller/routes/__tests__/git-name.test.ts | 5 | unreviewed |  |
| server/controller/routes/__tests__/git-route-response.test.js | 1 | unreviewed |  |
| server/controller/routes/__tests__/git-routing-safety.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/git-workbench.test.js | 45 | unreviewed |  |
| server/controller/routes/__tests__/http-compression-integration.test.js | 9 | unreviewed |  |
| server/controller/routes/__tests__/models-discovery.test.ts | 13 | unreviewed |  |
| server/controller/routes/__tests__/models.test.js | 13 | unreviewed |  |
| server/controller/routes/__tests__/native-session-lookup.test.js | 6 | unreviewed |  |
| server/controller/routes/__tests__/preambles.test.js | 4 | unreviewed |  |
| server/controller/routes/__tests__/project-path-resolver.test.js | 5 | unreviewed |  |
| server/controller/routes/__tests__/project-resolution.test.js | 6 | unreviewed |  |
| server/controller/routes/__tests__/prompt-refinement.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/providers.test.js | 30 | unreviewed |  |
| server/controller/routes/__tests__/runtime.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/saved-searches.test.js | 12 | unreviewed |  |
| server/controller/routes/__tests__/scheduled-prompts.test.js | 9 | tests | `src/routes/scheduled_prompts.rs`, one test per title against a real scheduler where the original used a mock. Not pinned: the Los Angeles local date of the render test, because a Rust test cannot change the process zone safely; the parity scenario `scheduled-prompts` runs under TZ=UTC. |
| server/controller/routes/__tests__/shares.test.js | 28 | unreviewed |  |
| server/controller/routes/__tests__/snippets.test.js | 4 | unreviewed |  |
| server/controller/routes/__tests__/static.test.js | 16 | unreviewed |  |
| server/controller/routes/__tests__/tag-normalization.test.js | 1 | unreviewed |  |
| server/controller/routes/__tests__/telegram.test.js | 10 | tests | `parity/scenarios/telegram.json`, `telegram-seeded.json` and `telegram-token-test.json` (52 recorded answers), replayed by `src/routes/telegram/tests.rs`: `unconfigured_telegram_routes_match_the_original_server`, `seeded_telegram_routes_match_the_original_server`, `token_tests_without_a_saved_token_match_the_original_server`; `configured_routes_save_the_token_link_the_recipient_and_send_the_test_message` covers the configured route sequence. No title is ported by name; every request of the file has a recorded answer. |
| server/controller/routes/__tests__/terminals.test.js | 3 | unreviewed |  |
| server/controller/routes/__tests__/tickets.test.js | 14 | unreviewed |  |
| server/controller/routes/__tests__/usage.test.ts | 3 | unreviewed |  |
| server/controller/routes/__tests__/workspace.test.js | 52 | unreviewed |  |
| server/controller/ws/__tests__/architecture.test.js | 1 | unreviewed |  |
| server/controller/ws/__tests__/auth-revocation.test.js | 1 | unreviewed |  |
| server/controller/ws/__tests__/auth-storage-fence.test.js | 1 | unreviewed |  |
| server/controller/ws/__tests__/chat-contracts.test.js | 29 | unreviewed |  |
| server/controller/ws/__tests__/primary-delivery.test.ts | 7 | unreviewed |  |
| server/controller/ws/__tests__/primary.test.js | 9 | unreviewed |  |
| server/controller/ws/__tests__/server-sockets.test.ts | 3 | unreviewed |  |
| server/controller/ws/__tests__/terminal-output-queue.test.js | 3 | unreviewed |  |
| server/controller/ws/__tests__/terminal-stream.test.js | 7 | unreviewed |  |
| server/controller/ws/__tests__/transport.test.js | 3 | unreviewed |  |
| server/controller/ws/__tests__/upgrade.test.js | 7 | unreviewed |  |
