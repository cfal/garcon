# Suite parity at fc6f03f4a5d8b3b433fb47be9dae07a6b2ddac40

Suite selectors: ["tests/server/account-credentials.test.ts","tests/server/agent-cli-updates.test.ts","tests/server/agent-settings-migration.test.ts","tests/server/anthropic-chat-lifecycle.test.ts","tests/server/anthropic-provider-failures.test.ts","tests/server/antigravity-scripted-model.test.ts","tests/server/antigravity-scripted-steer.test.ts","tests/server/api-provider-assignments.test.ts","tests/server/async-question-admission-interleavings.test.ts","tests/server/auth-corrupt-state.test.ts","tests/server/auth-login-retry.test.ts","tests/server/auth-request-bounds.test.ts","tests/server/browser-logout.test.ts","tests/server/carryover-bootstrap-migration.test.ts","tests/server/carryover-compaction.test.ts","tests/server/chat-activity-paused-queue.test.ts","tests/server/chat-activity-status.test.ts","tests/server/chat-boards.test.ts","tests/server/chat-canvases-durability.test.ts","tests/server/chat-canvases.test.ts","tests/server/chat-clear.test.ts","tests/server/chat-lifecycle.test.ts","tests/server/chat-parent.test.ts","tests/server/chat-reorder.test.ts","tests/server/chat-settings-publication.test.ts","tests/server/chat-sort.test.ts","tests/server/chat-title-icon-history.test.ts","tests/server/claude-codex-handoff.test.ts","tests/server/claude-fork-while-running.test.ts","tests/server/claude-project-path-relocation.test.ts","tests/server/claude-scripted-background-settle.test.ts","tests/server/claude-scripted-chat-id-discovery.test.ts","tests/server/claude-scripted-conversation-reset.test.ts","tests/server/claude-scripted-file-attachments.test.ts","tests/server/claude-scripted-fork-matrix.test.ts","tests/server/claude-scripted-fork-while-running.test.ts","tests/server/claude-scripted-inter-agent-messaging.test.ts","tests/server/claude-scripted-interrupt.test.ts","tests/server/claude-scripted-model-context.test.ts","tests/server/claude-scripted-model.test.ts","tests/server/claude-scripted-monitor.test.ts","tests/server/claude-scripted-permissions.test.ts","tests/server/claude-scripted-persistence.test.ts","tests/server/claude-scripted-project-path.test.ts","tests/server/claude-scripted-queue.test.ts","tests/server/claude-scripted-steer-before-start.test.ts","tests/server/claude-scripted-steer.test.ts","tests/server/claude-scripted-steering-protocol.test.ts","tests/server/claude-turn-correlation.test.ts","tests/server/cli-runtime-startup.test.ts","tests/server/codex-compaction-retention-floor.test.ts","tests/server/codex-fixture.test.ts","tests/server/codex-fork-at-message.test.ts","tests/server/codex-fork-while-running.test.ts","tests/server/codex-history-api.test.ts","tests/server/codex-history-mode.test.ts","tests/server/codex-native-path-preservation.test.ts","tests/server/codex-native-shutdown.test.ts","tests/server/codex-optional-cli.test.ts","tests/server/codex-producer-routing.test.ts","tests/server/codex-schema-compatibility.test.ts","tests/server/codex-scripted-async-questions.test.ts","tests/server/codex-scripted-code-mode-steer.test.ts","tests/server/codex-scripted-code-mode-stop.test.ts","tests/server/codex-scripted-default-switch.test.ts","tests/server/codex-scripted-escalation.test.ts","tests/server/codex-scripted-file-attachments.test.ts","tests/server/codex-scripted-fork-matrix.test.ts","tests/server/codex-scripted-fork-while-running.test.ts","tests/server/codex-scripted-interrupt.test.ts","tests/server/codex-scripted-late-subagent.test.ts","tests/server/codex-scripted-legacy-goal.test.ts","tests/server/codex-scripted-model.test.ts","tests/server/codex-scripted-paginated-history.test.ts","tests/server/codex-scripted-partial-answer.test.ts","tests/server/codex-scripted-persistence.test.ts","tests/server/codex-scripted-provider-admission.test.ts","tests/server/codex-scripted-questions.test.ts","tests/server/codex-scripted-queue.test.ts","tests/server/codex-scripted-shutdown.test.ts","tests/server/codex-scripted-speed.test.ts","tests/server/codex-scripted-steer.test.ts","tests/server/codex-scripted-terminal-errors.test.ts","tests/server/combined-anchor-paging.test.ts","tests/server/cross-executor-handoff.test.ts","tests/server/cross-provider-fork.test.ts","tests/server/delegated-start-interleavings.test.ts","tests/server/direct-native-history.test.ts","tests/server/exact-project-paths.test.ts","tests/server/executor-admission.test.ts","tests/server/executor-app.test.ts","tests/server/executor-bulk-isolation.test.ts","tests/server/executor-bulk-reconnect.test.ts","tests/server/executor-cli-management.test.ts","tests/server/executor-cli-response-limits.test.ts","tests/server/executor-cli-targets.test.ts","tests/server/executor-cli.test.ts","tests/server/executor-config-updates.test.ts","tests/server/executor-files.test.ts","tests/server/executor-generation-settings.test.ts","tests/server/executor-gh.test.ts","tests/server/executor-git-admission.test.ts","tests/server/executor-git-cancellation.test.ts","tests/server/executor-git-concurrency.test.ts","tests/server/executor-git-generation.test.ts","tests/server/executor-git-normalization.test.ts","tests/server/executor-git-output-limits.test.ts","tests/server/executor-git-prefetch-cancellation.test.ts","tests/server/executor-git-symlinks.test.ts","tests/server/executor-git.test.ts","tests/server/executor-history-cancellation.test.ts","tests/server/executor-isolation.test.ts","tests/server/executor-launch-cancellation.test.ts","tests/server/executor-launch-reconnect.test.ts","tests/server/executor-path-preferences.test.ts","tests/server/executor-permission-reconnect.test.ts","tests/server/executor-project-base.test.ts","tests/server/executor-project-cancellation.test.ts","tests/server/executor-projects.test.ts","tests/server/executor-provider-discovery.test.ts","tests/server/executor-proxy-url.test.ts","tests/server/executor-queue-reconnect.test.ts","tests/server/executor-resource-retention.test.ts","tests/server/executor-retained-configuration.test.ts","tests/server/executor-rpc-continuity.test.ts","tests/server/executor-scheduler-isolation.test.ts","tests/server/executor-scripted-permission-reconnect.test.ts","tests/server/executor-scripted-steer-reconnect.test.ts","tests/server/executor-session-setup.test.ts","tests/server/executor-shutdown.test.ts","tests/server/executor-terminal-pressure.test.ts","tests/server/executor-terminals.test.ts","tests/server/executor-ticket-defaults.test.ts","tests/server/executor-unknown-agent.test.ts","tests/server/fake-chat-completions-model.test.ts","tests/server/fake-claude-model.test.ts","tests/server/file-attachment-support.test.ts","tests/server/files-cancellation.test.ts","tests/server/fixture-auth.test.ts","tests/server/fork-retry.test.ts","tests/server/fork-run.test.ts","tests/server/garcon-agent-command-reload.test.js","tests/server/garcon-agent-commands.test.ts","tests/server/garcon-child-results.test.ts","tests/server/garcon-cli-add-row.test.ts","tests/server/garcon-cli-export.test.ts","tests/server/garcon-cli-fork.test.ts","tests/server/garcon-cli-handoff.test.ts","tests/server/garcon-cli-schedules.test.ts","tests/server/garcon-cli-scripted-steer.test.ts","tests/server/garcon-cli-search.test.ts","tests/server/garcon-cli-tickets.test.ts","tests/server/garcon-cli.test.ts","tests/server/garcon-schedule-pipeline.test.js","tests/server/garcon-stop-agent.test.ts","tests/server/garcon-tickets.test.ts","tests/server/git-comparison.test.ts","tests/server/git-fixture.test.ts","tests/server/git-input-boundaries.test.ts","tests/server/git-name-generation.test.ts","tests/server/git-read-deadline.test.ts","tests/server/git-refs.test.ts","tests/server/git-worktrees.test.ts","tests/server/inter-agent-messaging.test.ts","tests/server/lazy-native-compaction.test.ts","tests/server/lazy-native-sessions.test.ts","tests/server/live-claude-protocol-probe.test.ts","tests/server/live-codex-credential-proxy.test.ts","tests/server/live-codex-protocol-probe.test.ts","tests/server/long-chat-responsiveness.test.ts","tests/server/multi-agent-routing.test.ts","tests/server/native-transcript-reload.test.ts","tests/server/on-demand-project-resolution.test.ts","tests/server/openai-responses-chat-lifecycle.test.ts","tests/server/opencode-event-stream.test.ts","tests/server/opencode-project-path-relocation.test.ts","tests/server/opencode-provider-failures.test.ts","tests/server/opencode-scripted-compaction.test.ts","tests/server/opencode-scripted-effort.test.ts","tests/server/opencode-scripted-fork-matrix.test.ts","tests/server/opencode-scripted-fork-timeout.test.ts","tests/server/opencode-scripted-fork-while-running.test.ts","tests/server/opencode-scripted-interrupt.test.ts","tests/server/opencode-scripted-model.test.ts","tests/server/opencode-scripted-permissions.test.ts","tests/server/opencode-scripted-persistence.test.ts","tests/server/opencode-scripted-provider-upgrade.test.ts","tests/server/opencode-scripted-queue.test.ts","tests/server/opencode-scripted-steer.test.ts","tests/server/opencode-scripted-timeouts.test.ts","tests/server/opencode-supervisor.test.ts","tests/server/per-chat-preambles.test.ts","tests/server/persisted-chat-support.test.ts","tests/server/pi-long-history.test.ts","tests/server/pi-model-discovery.test.ts","tests/server/pi-optional-cli.test.ts","tests/server/pi-provider-failures.test.ts","tests/server/pi-rpc-lifecycle.test.ts","tests/server/pi-scripted-deletion.test.ts","tests/server/pi-scripted-input-disposition.test.ts","tests/server/pi-scripted-interrupt.test.ts","tests/server/pi-scripted-model.test.ts","tests/server/pi-scripted-persistence.test.ts","tests/server/pi-scripted-prompt-disposition.test.ts","tests/server/pi-scripted-queue.test.ts","tests/server/pi-scripted-steer-stop.test.ts","tests/server/pi-scripted-steer.test.ts","tests/server/pi-scripted-tools.test.ts","tests/server/pi-session-projection.test.ts","tests/server/preamble-snippet-short-names.test.ts","tests/server/preambles-scripted-boundaries.test.ts","tests/server/preambles.test.ts","tests/server/project-path-publication.test.ts","tests/server/prompt-refinement.test.ts","tests/server/provider-assignment-startup.test.ts","tests/server/provider-failures.test.ts","tests/server/pull-request-reviews.test.ts","tests/server/queue-lifecycle.test.ts","tests/server/reconnect-transcript.test.ts","tests/server/reload-helper.test.ts","tests/server/runtime-base-path.test.ts","tests/server/scheduled-prompt-chat-id.test.ts","tests/server/scheduled-prompt-migration.test.ts","tests/server/scheduled-prompt-minute-recurrence.test.ts","tests/server/scheduled-prompt-toggles.test.ts","tests/server/scripted-agent-commands.test.ts","tests/server/scripted-final-response.test.ts","tests/server/scripted-steering-conformance.test.ts","tests/server/scripted-ticket-parse-feedback.test.ts","tests/server/search-result-navigation.test.ts","tests/server/self-handoff.test.ts","tests/server/server-suite-inventory.test.ts","tests/server/session-name.test.ts","tests/server/shell-agent.test.ts","tests/server/shell-authoring.test.ts","tests/server/shell-continuity.test.ts","tests/server/shell-notes.test.ts","tests/server/shell-offline-fork.test.ts","tests/server/shell-project-path.test.ts","tests/server/shell-review-regressions.test.ts","tests/server/shell-schedules.test.ts","tests/server/shell-search.test.ts","tests/server/snippet-default-arguments.test.ts","tests/server/startup-recents.test.ts","tests/server/support-contract.test.ts","tests/server/ticket-source-navigation.test.ts","tests/server/tickets.test.ts","tests/server/transcript-corruption-isolation.test.ts","tests/server/transcript-search-lazy-adoption.test.ts","tests/server/transcript-search-multi-agent.test.ts","tests/server/transcript-search-pagination.test.ts","tests/server/transcript-search-v9-availability.test.ts","tests/server/transcript-write-fence-isolation.test.ts","tests/server/usage.test.ts","tests/server/websocket-backpressure.test.ts","tests/server/websocket-payload-limit.test.ts","tests/server/websocket-request-validation.test.ts"].

Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun 1.4.3.
The projection leaves out the startup search status frame (startup timer versus socket attach); its publication is pinned by rust/garcon-controller/src/server/tests/search_status.rs: broadcasts_initial_disabled_transcript_search_status_to_browser_sockets and server/controller/__tests__/server-event-wiring.test.js: [TLV5-SEARCH.09-WS-03] broadcasts workspace transcript search status.

| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| local | 7 | 2 | 1 | 0 | 207 | 36 | 4 | 13 | 1 | 0 | 96 | 0 | 0 | 0 |

STACK EVIDENCE local integration-tests/tests/server/account-credentials.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/agent-cli-updates.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/agent-settings-migration.test.ts: paired=controller; missing changed=worker,cli
ORIGINAL ONLY local integration-tests/tests/server/agent-settings-migration.test.ts :: agent settings migration > boots a v6 workspace after refreshing stale Amp settings and model values: original=pass, native=fail. ADR-014: Rust refuses old workspaces instead of running the migration ladder. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/agent-settings-migration.test.ts :: agent settings migration > refreshes a pending Amp handoff and recent selection before recovery: original=pass, native=fail. ADR-014: Rust refuses old workspaces instead of running the migration ladder. Native: rust/garcon-controller/src/workspace_version.rs
ASSERTION local integration-tests/tests/server/agent-settings-migration.test.ts :: agent settings migration > boots a v6 workspace after refreshing stale Amp settings and model values (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 6 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
ASSERTION local integration-tests/tests/server/agent-settings-migration.test.ts :: agent settings migration > refreshes a pending Amp handoff and recent selection before recovery (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 6 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/agent-settings-pending-handoff-migration-1796006611485.json | Directories: {
RAW local integration-tests/tests/server/agent-settings-migration.test.ts: raw/server-local/local/tests/server/agent-settings-migration.test.ts
STACK EVIDENCE local integration-tests/tests/server/anthropic-chat-lifecycle.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/anthropic-provider-failures.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/antigravity-scripted-model.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/antigravity-scripted-steer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/api-provider-assignments.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/async-question-admission-interleavings.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/async-question-admission-interleavings.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/auth-corrupt-state.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/auth-login-retry.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/auth-request-bounds.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/browser-logout.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/carryover-bootstrap-migration.test.ts: paired=controller; missing changed=worker,cli
ORIGINAL ONLY local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > [TLV5-ADOPT.09-SERVER-MULTI-SEGMENT-01] boots a v3 workspace with its complete ordered ownership history: original=pass, native=fail. ADR-014: Rust refuses the pre-migration workspace. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > resumes a schema-%s checkpoint without closing the carryover rollback window (occurrence 1): original=pass, native=fail. ADR-014: Rust refuses pre-migration workspaces and does not port rollback. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > resumes a schema-%s checkpoint without closing the carryover rollback window (occurrence 2): original=pass, native=fail. ADR-014: Rust refuses pre-migration workspaces and does not port rollback. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > resumes an interrupted rollback before the version ladder: original=pass, native=fail. ADR-014: Rust refuses pre-migration workspaces and does not port rollback. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > refuses rollback between boots after the registry gains a chat: original=pass, native=fail. ADR-014: Rust refuses pre-migration workspaces and does not port rollback. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > boots after quarantining a chat whose linked manifest is missing: original=pass, native=fail. ADR-014: This quarantine is part of migration from a pre-migration workspace. Native: rust/garcon-controller/src/workspace_version.rs
ASSERTION local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > [TLV5-ADOPT.09-SERVER-MULTI-SEGMENT-01] boots a v3 workspace with its complete ordered ownership history (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 3 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
ASSERTION local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > resumes a schema-%s checkpoint without closing the carryover rollback window (occurrence 1) (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 3 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
ASSERTION local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > resumes a schema-%s checkpoint without closing the carryover rollback window (occurrence 2) (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 3 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
ASSERTION local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > resumes an interrupted rollback before the version ladder (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 3 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
ASSERTION local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > refuses rollback between boots after the registry gains a chat (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 3 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
ASSERTION local integration-tests/tests/server/carryover-bootstrap-migration.test.ts :: carryover bootstrap migration > boots after quarantining a chat whose linked manifest is missing (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 3 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
RAW local integration-tests/tests/server/carryover-bootstrap-migration.test.ts: raw/server-local/local/tests/server/carryover-bootstrap-migration.test.ts
STACK EVIDENCE local integration-tests/tests/server/carryover-compaction.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-activity-paused-queue.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-activity-status.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSIONS local integration-tests/tests/server/chat-boards.test.ts (left): 0 test(s), 0 path(s), 1 broadcast group(s)
TRACE EXCLUSIONS local integration-tests/tests/server/chat-boards.test.ts (right): 0 test(s), 0 path(s), 1 broadcast group(s)
TRACE EXCLUSION local integration-tests/tests/server/chat-boards.test.ts: startup search status frames left out, left 2, right 0.
STACK EVIDENCE local integration-tests/tests/server/chat-boards.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-canvases-durability.test.ts: paired=controller; missing changed=worker,cli
ORIGINAL ONLY local integration-tests/tests/server/chat-canvases-durability.test.ts :: POST retries keep reporting unconfirmed directory durability: original=pass, native=fail. The TypeScript directory sync fault is injected by a Bun preload. Native: rust/garcon-http/src/routes/chat_canvases/tests.rs
ORIGINAL ONLY local integration-tests/tests/server/chat-canvases-durability.test.ts :: PUT retries keep reporting unconfirmed directory durability: original=pass, native=fail. The TypeScript directory sync fault is injected by a Bun preload. Native: rust/garcon-http/src/routes/chat_canvases/tests.rs
ORIGINAL ONLY local integration-tests/tests/server/chat-canvases-durability.test.ts :: DELETE retries keep reporting unconfirmed directory durability: original=pass, native=fail. The TypeScript directory sync fault is injected by a Bun preload. Native: rust/garcon-http/src/routes/chat_canvases/tests.rs
ASSERTION local integration-tests/tests/server/chat-canvases-durability.test.ts :: POST retries keep reporting unconfirmed directory durability (right): Error: Expected the promise to reject, but it resolved. | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/canvas-durability-post-1796006818693.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-5S47JZ",
ASSERTION local integration-tests/tests/server/chat-canvases-durability.test.ts :: PUT retries keep reporting unconfirmed directory durability (right): Error: Expected the promise to reject, but it resolved. | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/canvas-durability-put-1796006818898.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-OJAGhy",
ASSERTION local integration-tests/tests/server/chat-canvases-durability.test.ts :: DELETE retries keep reporting unconfirmed directory durability (right): Error: Expected the promise to reject, but it resolved. | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/canvas-durability-delete-1796006819001.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-Hdf0ok",
RAW local integration-tests/tests/server/chat-canvases-durability.test.ts: raw/server-local/local/tests/server/chat-canvases-durability.test.ts
STACK EVIDENCE local integration-tests/tests/server/chat-canvases.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-clear.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSION local integration-tests/tests/server/chat-lifecycle.test.ts: startup search status frames left out, left 5, right 0.
STACK EVIDENCE local integration-tests/tests/server/chat-lifecycle.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-parent.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/chat-reorder.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-settings-publication.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-sort.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/chat-title-icon-history.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-codex-handoff.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-fork-while-running.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-project-path-relocation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-background-settle.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-chat-id-discovery.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-conversation-reset.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-file-attachments.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-fork-matrix.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-fork-while-running.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-inter-agent-messaging.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-interrupt.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-model-context.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-model.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-monitor.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSIONS local integration-tests/tests/server/claude-scripted-permissions.test.ts (left): 0 test(s), 2 path(s), 0 broadcast group(s)
TRACE EXCLUSIONS local integration-tests/tests/server/claude-scripted-permissions.test.ts (right): 0 test(s), 2 path(s), 0 broadcast group(s)
TRACE EXCLUSION local integration-tests/tests/server/claude-scripted-permissions.test.ts: startup search status frames left out, left 8, right 8.
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-permissions.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-persistence.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-project-path.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-queue.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-steer-before-start.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSION local integration-tests/tests/server/claude-scripted-steer.test.ts: startup search status frames left out, left 2, right 2.
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-steer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/claude-scripted-steering-protocol.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/claude-scripted-steering-protocol.test.ts: no paired launch of a compared component. Native: rust/garcon-agent-claude/src/cli_protocol/tests/scripted_steering.rs
STACK EVIDENCE local integration-tests/tests/server/claude-turn-correlation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/cli-runtime-startup.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/cli-runtime-startup.test.ts: no paired launch of a compared component. Native: rust/garcon-controller/tests/controller_only/cli_runtime_startup.rs
STACK EVIDENCE local integration-tests/tests/server/codex-compaction-retention-floor.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-fixture.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/codex-fixture.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/codex-fork-at-message.test.ts: paired=controller; missing changed=worker,cli
FAILED BOTH local integration-tests/tests/server/codex-fork-at-message.test.ts :: Codex fork at message > preserves resumable Code Mode prefixes across forks and reforks
ASSERTION local integration-tests/tests/server/codex-fork-at-message.test.ts :: Codex fork at message > preserves resumable Code Mode prefixes across forks and reforks (left): Error: Executable not found in $PATH: "codex" | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/codex-fork-at-message-1796007185364.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-U1rncP",
ASSERTION local integration-tests/tests/server/codex-fork-at-message.test.ts :: Codex fork at message > preserves resumable Code Mode prefixes across forks and reforks (right): Error: Executable not found in $PATH: "codex" | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/codex-fork-at-message-1796007185712.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-egyih2",
RAW local integration-tests/tests/server/codex-fork-at-message.test.ts: raw/server-local/local/tests/server/codex-fork-at-message.test.ts
STACK EVIDENCE local integration-tests/tests/server/codex-fork-while-running.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-history-api.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/codex-history-api.test.ts: no paired launch of a compared component. Native: rust/garcon-agent-codex/tests/app_server_client/pinned.rs
STACK EVIDENCE local integration-tests/tests/server/codex-history-mode.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-native-path-preservation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-native-shutdown.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/codex-native-shutdown.test.ts: no paired launch of a compared component. Native: rust/garcon-agent-codex/tests/app_server_client/pinned.rs
STACK EVIDENCE local integration-tests/tests/server/codex-optional-cli.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-producer-routing.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-schema-compatibility.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/codex-schema-compatibility.test.ts: no paired launch of a compared component. Native: rust/garcon-agent-codex/tests/app_server_protocol/schema_compatibility.rs
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-async-questions.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-code-mode-steer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-code-mode-stop.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-default-switch.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-escalation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-file-attachments.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-fork-matrix.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-fork-while-running.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-interrupt.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-late-subagent.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-legacy-goal.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-model.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-paginated-history.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-partial-answer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-persistence.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-provider-admission.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-questions.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-queue.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-shutdown.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-speed.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-steer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/codex-scripted-terminal-errors.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/combined-anchor-paging.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/cross-executor-handoff.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/cross-provider-fork.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/delegated-start-interleavings.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/delegated-start-interleavings.test.ts: no paired launch of a compared component. Native: rust/garcon-controller/src/server/tests/agent_command_faults.rs
STACK EVIDENCE local integration-tests/tests/server/direct-native-history.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/exact-project-paths.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/executor-admission.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-app.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-bulk-isolation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-bulk-reconnect.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-cli-management.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/executor-cli-response-limits.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-cli-response-limits.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/cli_response_limits.rs
STACK EVIDENCE local integration-tests/tests/server/executor-cli-targets.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/executor-cli.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/executor-config-updates.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-files.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-generation-settings.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/executor-gh.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-admission.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-cancellation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-concurrency.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-generation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-normalization.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-output-limits.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git-prefetch-cancellation.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-git-prefetch-cancellation.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/git_prefetch_cancellation.rs
STACK EVIDENCE local integration-tests/tests/server/executor-git-symlinks.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-git.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-history-cancellation.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-history-cancellation.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/history_cancellation.rs
STACK EVIDENCE local integration-tests/tests/server/executor-isolation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-launch-cancellation.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-launch-cancellation.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/launch_cancellation.rs
STACK EVIDENCE local integration-tests/tests/server/executor-launch-reconnect.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-launch-reconnect.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/launch_reconnect.rs
STACK EVIDENCE local integration-tests/tests/server/executor-path-preferences.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-permission-reconnect.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-permission-reconnect.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/permission_reconnect.rs
STACK EVIDENCE local integration-tests/tests/server/executor-project-base.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-project-cancellation.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-project-cancellation.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/project_cancellation.rs
STACK EVIDENCE local integration-tests/tests/server/executor-projects.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-provider-discovery.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-proxy-url.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-queue-reconnect.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-resource-retention.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-resource-retention.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/resource_retention.rs
STACK EVIDENCE local integration-tests/tests/server/executor-retained-configuration.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-rpc-continuity.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-scheduler-isolation.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-scheduler-isolation.test.ts: no paired launch of a compared component. Native: rust/garcon-server/tests/remote_client/scheduler_isolation.rs
STACK EVIDENCE local integration-tests/tests/server/executor-scripted-permission-reconnect.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/executor-scripted-steer-reconnect.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-session-setup.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-session-setup.test.ts: no paired launch of a compared component. Native: rust/garcon-link/src/websocket_link/tests/session_setup.rs
STACK EVIDENCE local integration-tests/tests/server/executor-shutdown.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-terminal-pressure.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/executor-terminal-pressure.test.ts: no paired launch of a compared component. Native: rust/garcon-executor/src/terminal_rpc_server/terminal_pressure.rs
STACK EVIDENCE local integration-tests/tests/server/executor-terminals.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-ticket-defaults.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-unknown-agent.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/fake-chat-completions-model.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/fake-chat-completions-model.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/fake-claude-model.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/fake-claude-model.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/file-attachment-support.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/files-cancellation.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/files-cancellation.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/fixture-auth.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/fork-retry.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSIONS local integration-tests/tests/server/fork-run.test.ts (left): 0 test(s), 1 path(s), 0 broadcast group(s)
TRACE EXCLUSIONS local integration-tests/tests/server/fork-run.test.ts (right): 0 test(s), 1 path(s), 0 broadcast group(s)
TRACE EXCLUSION local integration-tests/tests/server/fork-run.test.ts: startup search status frames left out, left 2, right 0.
STACK EVIDENCE local integration-tests/tests/server/fork-run.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/garcon-agent-command-reload.test.js: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/garcon-agent-command-reload.test.js: no paired launch of a compared component. Native: rust/garcon-controller/src/server/tests/agent_command_faults.rs
STACK EVIDENCE local integration-tests/tests/server/garcon-agent-commands.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/garcon-child-results.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-add-row.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-export.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-fork.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-handoff.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-schedules.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-scripted-steer.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-search.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli-tickets.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-cli.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-schedule-pipeline.test.js: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/garcon-schedule-pipeline.test.js: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/garcon-stop-agent.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/garcon-tickets.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/git-comparison.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/git-fixture.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/git-fixture.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/git-input-boundaries.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/git-name-generation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/git-read-deadline.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/git-refs.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/git-worktrees.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/inter-agent-messaging.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/lazy-native-compaction.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/lazy-native-compaction.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/lazy-native-sessions.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/live-claude-protocol-probe.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/live-claude-protocol-probe.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/live-codex-credential-proxy.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/live-codex-credential-proxy.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/live-codex-protocol-probe.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/live-codex-protocol-probe.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/long-chat-responsiveness.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/multi-agent-routing.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/native-transcript-reload.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/on-demand-project-resolution.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/openai-responses-chat-lifecycle.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-event-stream.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-project-path-relocation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-provider-failures.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-compaction.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-effort.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-fork-matrix.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-fork-timeout.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-fork-while-running.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-interrupt.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-model.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-permissions.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-persistence.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-provider-upgrade.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-queue.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-steer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-scripted-timeouts.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/opencode-supervisor.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/opencode-supervisor.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/per-chat-preambles.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/persisted-chat-support.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/persisted-chat-support.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/pi-long-history.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-model-discovery.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/pi-model-discovery.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/pi-optional-cli.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-provider-failures.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-rpc-lifecycle.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-deletion.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-input-disposition.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-interrupt.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-model.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-persistence.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-prompt-disposition.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-queue.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-steer-stop.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-steer.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-scripted-tools.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pi-session-projection.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/pi-session-projection.test.ts: no paired launch of a compared component. Native: rust/garcon-agent-pi/src/session_projection/tests.rs
STACK EVIDENCE local integration-tests/tests/server/preamble-snippet-short-names.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/preambles-scripted-boundaries.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/preambles.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/project-path-publication.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/project-path-publication.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/prompt-refinement.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/provider-assignment-startup.test.ts: paired=controller; missing changed=worker,cli
ORIGINAL ONLY local integration-tests/tests/server/provider-assignment-startup.test.ts :: an interrupted fresh workspace startup never receives legacy provider grants on restart (after-initialization): original=pass, native=pass. The interrupted startup always spawns TypeScript directly with a Bun preload fault. Native: rust/garcon-controller/src/workspace_version.rs
ORIGINAL ONLY local integration-tests/tests/server/provider-assignment-startup.test.ts :: an interrupted fresh workspace startup never receives legacy provider grants on restart (partial-assignment-file): original=pass, native=fail. The interrupted startup always spawns TypeScript directly. Rust tests its own seed repair and refusal of a quarantined unversioned workspace. Native: rust/garcon-controller/src/workspace_version.rs
ASSERTION local integration-tests/tests/server/provider-assignment-startup.test.ts :: an interrupted fresh workspace startup never receives legacy provider grants on restart (partial-assignment-file) (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 0 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | at support/garcon-process.ts:174:26
RAW local integration-tests/tests/server/provider-assignment-startup.test.ts: raw/server-local/local/tests/server/provider-assignment-startup.test.ts
STACK EVIDENCE local integration-tests/tests/server/provider-failures.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/pull-request-reviews.test.ts: paired=controller,worker; missing changed=cli
TRACE EXCLUSION local integration-tests/tests/server/queue-lifecycle.test.ts: startup search status frames left out, left 10, right 0.
STACK EVIDENCE local integration-tests/tests/server/queue-lifecycle.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSIONS local integration-tests/tests/server/reconnect-transcript.test.ts (left): 0 test(s), 1 path(s), 0 broadcast group(s)
TRACE EXCLUSIONS local integration-tests/tests/server/reconnect-transcript.test.ts (right): 0 test(s), 1 path(s), 0 broadcast group(s)
TRACE EXCLUSION local integration-tests/tests/server/reconnect-transcript.test.ts: startup search status frames left out, left 2, right 1.
STACK EVIDENCE local integration-tests/tests/server/reconnect-transcript.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/reload-helper.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/reload-helper.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/runtime-base-path.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/scheduled-prompt-chat-id.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/scheduled-prompt-migration.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/scheduled-prompt-minute-recurrence.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/scheduled-prompt-toggles.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/scripted-agent-commands.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/scripted-final-response.test.ts: paired=controller,cli; missing changed=worker
STACK EVIDENCE local integration-tests/tests/server/scripted-steering-conformance.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/scripted-ticket-parse-feedback.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/search-result-navigation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/self-handoff.test.ts: paired=controller; missing changed=worker,cli
DIFFERS local integration-tests/tests/server/self-handoff.test.ts :: self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: left=pass, right=fail
ASSERTION local integration-tests/tests/server/self-handoff.test.ts :: self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 7 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/self-handoff-names-1796010427993.json | Directories: {
RAW local integration-tests/tests/server/self-handoff.test.ts: raw/server-local/local/tests/server/self-handoff.test.ts
STACK EVIDENCE local integration-tests/tests/server/server-suite-inventory.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) local integration-tests/tests/server/server-suite-inventory.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/server/session-name.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/shell-agent.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE local integration-tests/tests/server/shell-authoring.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/shell-continuity.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/shell-notes.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/shell-offline-fork.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/shell-project-path.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/shell-review-regressions.test.ts: paired=controller; missing changed=worker,cli
DIFFERS local integration-tests/tests/server/shell-review-regressions.test.ts :: Shell source, cwd failure, and incomplete export regressions (in-process): left=pass, right=fail
ASSERTION local integration-tests/tests/server/shell-review-regressions.test.ts :: Shell source, cwd failure, and incomplete export regressions (in-process) (right): Error: Expected the promise to reject, but it resolved. | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/shell-review-in-process-1796010581502.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-RqVPYO",
RAW local integration-tests/tests/server/shell-review-regressions.test.ts: raw/server-local/local/tests/server/shell-review-regressions.test.ts
STACK EVIDENCE local integration-tests/tests/server/shell-schedules.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/shell-search.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/snippet-default-arguments.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/startup-recents.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/support-contract.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/ticket-source-navigation.test.ts: paired=controller; missing changed=worker,cli
TRACE EXCLUSION local integration-tests/tests/server/tickets.test.ts: startup search status frames left out, left 2, right 0.
STACK EVIDENCE local integration-tests/tests/server/tickets.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/transcript-corruption-isolation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/transcript-search-lazy-adoption.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/transcript-search-multi-agent.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/transcript-search-pagination.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/transcript-search-v9-availability.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/transcript-write-fence-isolation.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/usage.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/websocket-backpressure.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/websocket-payload-limit.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/websocket-request-validation.test.ts: paired=controller; missing changed=worker,cli
