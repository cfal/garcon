# Suite parity at fc6f03f4a5d8b3b433fb47be9dae07a6b2ddac40

Suite selectors: ["tests/server/agent-cli-updates.test.ts","tests/server/anthropic-chat-lifecycle.test.ts","tests/server/anthropic-provider-failures.test.ts","tests/server/antigravity-scripted-model.test.ts","tests/server/antigravity-scripted-steer.test.ts","tests/server/async-question-admission-interleavings.test.ts","tests/server/auth-login-retry.test.ts","tests/server/carryover-compaction.test.ts","tests/server/chat-activity-paused-queue.test.ts","tests/server/chat-activity-status.test.ts","tests/server/chat-clear.test.ts","tests/server/chat-lifecycle.test.ts","tests/server/chat-parent.test.ts","tests/server/chat-settings-publication.test.ts","tests/server/chat-title-icon-history.test.ts","tests/server/claude-codex-handoff.test.ts","tests/server/claude-fork-while-running.test.ts","tests/server/claude-project-path-relocation.test.ts","tests/server/claude-scripted-background-settle.test.ts","tests/server/claude-scripted-chat-id-discovery.test.ts","tests/server/claude-scripted-conversation-reset.test.ts","tests/server/claude-scripted-file-attachments.test.ts","tests/server/claude-scripted-fork-matrix.test.ts","tests/server/claude-scripted-fork-while-running.test.ts","tests/server/claude-scripted-inter-agent-messaging.test.ts","tests/server/claude-scripted-interrupt.test.ts","tests/server/claude-scripted-model-context.test.ts","tests/server/claude-scripted-model.test.ts","tests/server/claude-scripted-monitor.test.ts","tests/server/claude-scripted-permissions.test.ts","tests/server/claude-scripted-persistence.test.ts","tests/server/claude-scripted-project-path.test.ts","tests/server/claude-scripted-queue.test.ts","tests/server/claude-scripted-steer-before-start.test.ts","tests/server/claude-scripted-steer.test.ts","tests/server/claude-turn-correlation.test.ts","tests/server/codex-compaction-retention-floor.test.ts","tests/server/codex-fork-at-message.test.ts","tests/server/codex-fork-while-running.test.ts","tests/server/codex-history-mode.test.ts","tests/server/codex-native-path-preservation.test.ts","tests/server/codex-optional-cli.test.ts","tests/server/codex-producer-routing.test.ts","tests/server/codex-scripted-async-questions.test.ts","tests/server/codex-scripted-code-mode-steer.test.ts","tests/server/codex-scripted-code-mode-stop.test.ts","tests/server/codex-scripted-default-switch.test.ts","tests/server/codex-scripted-escalation.test.ts","tests/server/codex-scripted-file-attachments.test.ts","tests/server/codex-scripted-fork-matrix.test.ts","tests/server/codex-scripted-fork-while-running.test.ts","tests/server/codex-scripted-interrupt.test.ts","tests/server/codex-scripted-late-subagent.test.ts","tests/server/codex-scripted-legacy-goal.test.ts","tests/server/codex-scripted-model.test.ts","tests/server/codex-scripted-paginated-history.test.ts","tests/server/codex-scripted-partial-answer.test.ts","tests/server/codex-scripted-persistence.test.ts","tests/server/codex-scripted-provider-admission.test.ts","tests/server/codex-scripted-questions.test.ts","tests/server/codex-scripted-queue.test.ts","tests/server/codex-scripted-shutdown.test.ts","tests/server/codex-scripted-speed.test.ts","tests/server/codex-scripted-steer.test.ts","tests/server/codex-scripted-terminal-errors.test.ts","tests/server/combined-anchor-paging.test.ts","tests/server/cross-provider-fork.test.ts","tests/server/direct-native-history.test.ts","tests/server/exact-project-paths.test.ts","tests/server/file-attachment-support.test.ts","tests/server/fork-retry.test.ts","tests/server/fork-run.test.ts","tests/server/garcon-agent-commands.test.ts","tests/server/garcon-child-results.test.ts","tests/server/garcon-cli-add-row.test.ts","tests/server/garcon-cli-export.test.ts","tests/server/garcon-cli-fork.test.ts","tests/server/garcon-cli-handoff.test.ts","tests/server/garcon-cli-scripted-steer.test.ts","tests/server/garcon-cli-search.test.ts","tests/server/garcon-cli-tickets.test.ts","tests/server/garcon-cli.test.ts","tests/server/garcon-stop-agent.test.ts","tests/server/garcon-tickets.test.ts","tests/server/git-comparison.test.ts","tests/server/git-name-generation.test.ts","tests/server/git-read-deadline.test.ts","tests/server/git-refs.test.ts","tests/server/git-worktrees.test.ts","tests/server/inter-agent-messaging.test.ts","tests/server/long-chat-responsiveness.test.ts","tests/server/multi-agent-routing.test.ts","tests/server/native-transcript-reload.test.ts","tests/server/on-demand-project-resolution.test.ts","tests/server/openai-responses-chat-lifecycle.test.ts","tests/server/opencode-event-stream.test.ts","tests/server/opencode-project-path-relocation.test.ts","tests/server/opencode-provider-failures.test.ts","tests/server/opencode-scripted-compaction.test.ts","tests/server/opencode-scripted-effort.test.ts","tests/server/opencode-scripted-fork-matrix.test.ts","tests/server/opencode-scripted-fork-timeout.test.ts","tests/server/opencode-scripted-fork-while-running.test.ts","tests/server/opencode-scripted-interrupt.test.ts","tests/server/opencode-scripted-model.test.ts","tests/server/opencode-scripted-permissions.test.ts","tests/server/opencode-scripted-persistence.test.ts","tests/server/opencode-scripted-provider-upgrade.test.ts","tests/server/opencode-scripted-queue.test.ts","tests/server/opencode-scripted-steer.test.ts","tests/server/opencode-scripted-timeouts.test.ts","tests/server/per-chat-preambles.test.ts","tests/server/pi-long-history.test.ts","tests/server/pi-optional-cli.test.ts","tests/server/pi-provider-failures.test.ts","tests/server/pi-rpc-lifecycle.test.ts","tests/server/pi-scripted-deletion.test.ts","tests/server/pi-scripted-input-disposition.test.ts","tests/server/pi-scripted-interrupt.test.ts","tests/server/pi-scripted-model.test.ts","tests/server/pi-scripted-persistence.test.ts","tests/server/pi-scripted-prompt-disposition.test.ts","tests/server/pi-scripted-queue.test.ts","tests/server/pi-scripted-steer-stop.test.ts","tests/server/pi-scripted-steer.test.ts","tests/server/pi-scripted-tools.test.ts","tests/server/preamble-snippet-short-names.test.ts","tests/server/preambles-scripted-boundaries.test.ts","tests/server/preambles.test.ts","tests/server/prompt-refinement.test.ts","tests/server/provider-failures.test.ts","tests/server/queue-lifecycle.test.ts","tests/server/reconnect-transcript.test.ts","tests/server/scheduled-prompt-chat-id.test.ts","tests/server/scheduled-prompt-minute-recurrence.test.ts","tests/server/scripted-agent-commands.test.ts","tests/server/scripted-final-response.test.ts","tests/server/scripted-steering-conformance.test.ts","tests/server/scripted-ticket-parse-feedback.test.ts","tests/server/search-result-navigation.test.ts","tests/server/self-handoff.test.ts","tests/server/session-name.test.ts","tests/server/shell-authoring.test.ts","tests/server/shell-continuity.test.ts","tests/server/shell-project-path.test.ts","tests/server/shell-review-regressions.test.ts","tests/server/snippet-default-arguments.test.ts","tests/server/startup-recents.test.ts","tests/server/ticket-source-navigation.test.ts","tests/server/transcript-corruption-isolation.test.ts","tests/server/transcript-search-lazy-adoption.test.ts","tests/server/transcript-search-multi-agent.test.ts","tests/server/transcript-search-pagination.test.ts","tests/server/transcript-search-v9-availability.test.ts","tests/server/transcript-write-fence-isolation.test.ts","tests/server/usage.test.ts"].

Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun 1.4.3.

| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| controller-dials | 15 | 2 | 1 | 0 | 137 | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 |

STACK EVIDENCE controller-dials integration-tests/tests/server/agent-cli-updates.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/anthropic-chat-lifecycle.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/anthropic-provider-failures.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/antigravity-scripted-model.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/antigravity-scripted-steer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/async-question-admission-interleavings.test.ts: paired=none; missing changed=controller,worker,cli
IN-PROCESS (TypeScript only) controller-dials integration-tests/tests/server/async-question-admission-interleavings.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE controller-dials integration-tests/tests/server/auth-login-retry.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/carryover-compaction.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-activity-paused-queue.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-activity-status.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-clear.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-lifecycle.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-parent.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-settings-publication.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/chat-title-icon-history.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-codex-handoff.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-fork-while-running.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-project-path-relocation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-background-settle.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-chat-id-discovery.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-conversation-reset.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-file-attachments.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-fork-matrix.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-fork-while-running.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-inter-agent-messaging.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-interrupt.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-model-context.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-model.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-monitor.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-permissions.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-persistence.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-project-path.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-queue.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-steer-before-start.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-scripted-steer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/claude-turn-correlation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-compaction-retention-floor.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-fork-at-message.test.ts: paired=controller,worker; missing changed=cli
FAILED BOTH controller-dials integration-tests/tests/server/codex-fork-at-message.test.ts :: Codex fork at message > preserves resumable Code Mode prefixes across forks and reforks
ASSERTION controller-dials integration-tests/tests/server/codex-fork-at-message.test.ts :: Codex fork at message > preserves resumable Code Mode prefixes across forks and reforks (left): Error: Executable not found in $PATH: "codex" | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/codex-fork-at-message-1796011753529.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-hYmzBA",
ASSERTION controller-dials integration-tests/tests/server/codex-fork-at-message.test.ts :: Codex fork at message > preserves resumable Code Mode prefixes across forks and reforks (right): Error: Executable not found in $PATH: "codex" | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/codex-fork-at-message-1796011759036.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-Cl2uov",
RAW controller-dials integration-tests/tests/server/codex-fork-at-message.test.ts: raw/server-controller-dials/controller-dials/tests/server/codex-fork-at-message.test.ts
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-fork-while-running.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-history-mode.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-native-path-preservation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-optional-cli.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-producer-routing.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-async-questions.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-code-mode-steer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-code-mode-stop.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-default-switch.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-escalation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-file-attachments.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-fork-matrix.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-fork-while-running.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-interrupt.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-late-subagent.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-legacy-goal.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-model.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-paginated-history.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-partial-answer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-persistence.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-provider-admission.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-questions.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-queue.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-shutdown.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-speed.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-steer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/codex-scripted-terminal-errors.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/combined-anchor-paging.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/cross-provider-fork.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/direct-native-history.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/exact-project-paths.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/file-attachment-support.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/fork-retry.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/fork-run.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-agent-commands.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-child-results.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-add-row.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-export.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-fork.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-handoff.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-scripted-steer.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-search.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli-tickets.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-cli.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-stop-agent.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/garcon-tickets.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/git-comparison.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/git-name-generation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/git-read-deadline.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/git-refs.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/git-worktrees.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/inter-agent-messaging.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/long-chat-responsiveness.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/multi-agent-routing.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/native-transcript-reload.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/on-demand-project-resolution.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/openai-responses-chat-lifecycle.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-event-stream.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-project-path-relocation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-provider-failures.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-compaction.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-effort.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-fork-matrix.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-fork-timeout.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-fork-while-running.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-interrupt.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-model.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-permissions.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-persistence.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-provider-upgrade.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-queue.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-steer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/opencode-scripted-timeouts.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/per-chat-preambles.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-long-history.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-optional-cli.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-provider-failures.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-rpc-lifecycle.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-deletion.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-input-disposition.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-interrupt.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-model.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-persistence.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-prompt-disposition.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-queue.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-steer-stop.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-steer.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/pi-scripted-tools.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/preamble-snippet-short-names.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/preambles-scripted-boundaries.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/preambles.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/prompt-refinement.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/provider-failures.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/queue-lifecycle.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/reconnect-transcript.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/scheduled-prompt-chat-id.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/scheduled-prompt-minute-recurrence.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/scripted-agent-commands.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/scripted-final-response.test.ts: paired=controller,worker,cli; missing changed=none
STACK EVIDENCE controller-dials integration-tests/tests/server/scripted-steering-conformance.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/scripted-ticket-parse-feedback.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/search-result-navigation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/self-handoff.test.ts: paired=controller,worker; missing changed=cli
DIFFERS controller-dials integration-tests/tests/server/self-handoff.test.ts :: self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: left=pass, right=fail
ASSERTION controller-dials integration-tests/tests/server/self-handoff.test.ts :: self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters (right): Error: Garcon exited unexpectedly with code 1 | [stderr] [server] Failed to start or stop server: Workspace version 7 is older than supported version 10; open it with Garcon 0.4.2 to upgrade it first | Worker logs: | {"type":"executor-listening","url":"ws://0.0.0.0:24812/executor"}
RAW controller-dials integration-tests/tests/server/self-handoff.test.ts: raw/server-controller-dials/controller-dials/tests/server/self-handoff.test.ts
STACK EVIDENCE controller-dials integration-tests/tests/server/session-name.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE controller-dials integration-tests/tests/server/shell-authoring.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/shell-continuity.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/shell-project-path.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/shell-review-regressions.test.ts: paired=controller,worker; missing changed=cli
DIFFERS controller-dials integration-tests/tests/server/shell-review-regressions.test.ts :: Shell source, cwd failure, and incomplete export regressions (remote-controller-dials): left=pass, right=fail
ASSERTION controller-dials integration-tests/tests/server/shell-review-regressions.test.ts :: Shell source, cwd failure, and incomplete export regressions (remote-controller-dials) (right): Error: Expected the promise to reject, but it resolved. | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/shell-review-remote-controller-dials-1796016110545.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-gIHfGe",
RAW controller-dials integration-tests/tests/server/shell-review-regressions.test.ts: raw/server-controller-dials/controller-dials/tests/server/shell-review-regressions.test.ts
STACK EVIDENCE controller-dials integration-tests/tests/server/snippet-default-arguments.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/startup-recents.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/ticket-source-navigation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/transcript-corruption-isolation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/transcript-search-lazy-adoption.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/transcript-search-multi-agent.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/transcript-search-pagination.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/transcript-search-v9-availability.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/transcript-write-fence-isolation.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE controller-dials integration-tests/tests/server/usage.test.ts: paired=controller,worker; missing changed=cli
