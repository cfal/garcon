# Suite parity at 669db7685f94515a64294bfbf1c74ac3719db4e4

Suite selectors: ["tests/e2e"].

Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun 1.4.3.

| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions | Files classified unstable-original | Unstable original trace titles | Files with stale goldens | Stale golden titles |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| local | 75 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

STACK EVIDENCE local integration-tests/tests/e2e/agent-command-scheduling.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/agent-command-settings.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/api-provider-assignments.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/app-startup.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/archive-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/auth-login-retry.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/auth-network-reconnect.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/automatic-start-recovery.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/bash-command-filter-settings.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/browser-errors.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-board.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-canvases.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-links.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-list-dock.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-map.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-reload-capability.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/chat-slash-ordering.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/delegated-start-progress.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/direct-chat.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-bulk-outage.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-catalog.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-chat-reconciliation.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-cli-grant.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-deletion.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-directory-pickers.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-folder-recovery.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-gh.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-git.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-immediate-handoff.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-offline-chat-actions.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-panel-files.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-provider-discovery.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-reconnect-indicator.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-selector-visibility.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-startup-recents.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executor-terminals.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/executors.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/file-tree-parent-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/file-viewer-scrolling.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/fork-delete.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/fork-split-window.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/fullscreen-sidebar-setting.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/git-changes-comment-draft.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/git-comparison.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/git-multi-repo-chat-switch.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/git-view-surfaces.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
DIFFERS local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts :: Lightpanda Git virtual demand lifecycle > continues loading far visible rows after the retained Git surface is hidden and restored: left=pass, right=fail
ASSERTION local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts :: Lightpanda Git virtual demand lifecycle > continues loading far visible rows after the retained Git surface is hidden and restored (right): AssertionError: expect(received).toBe(expected) | Expected: 62 | Received: 63 | E2E diagnostics: /work/garcon/foundation/src/integration-tests/artifacts/e2e/git-virtual-demand-lifecycle-1796136401135.json
RAW local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts: raw/lightpanda-e2e-all-rust/run-X0y9Ue/local/tests/e2e/git-virtual-demand-lifecycle.test.ts
STACK EVIDENCE local integration-tests/tests/e2e/interrupt-and-send.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/mermaid-settings.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/multi-chat.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/on-demand-project-resolution.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/per-chat-preambles.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/preambles.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/processing-indicator.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/prompt-refinement.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/queue-steer-workflow.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/queue-workflow.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/reconnect-transcript.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/runtime-base-path.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/scheduled-prompt-toggles.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/search-result-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/self-handoff-focus.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/settings-navigation.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/e2e/sidebar-delegation-collapse.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/sidebar-driver.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/sidebar-rename.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/snippet-new-chat-id.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/snippet-palette-focus.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/terminal-window-lifecycle.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/ticket-source-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/tickets.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/transcript-scrolling.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/transcript-search-multi-agent.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/user-message-navigator.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/workspace-window-fullscreen.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/e2e/workspace-windows.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
