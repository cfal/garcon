# Suite parity at 669db7685f94515a64294bfbf1c74ac3719db4e4

Suite selectors: ["tests/chromium"].

Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun 1.4.3.

| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions | Files classified unstable-original | Unstable original trace titles | Files with stale goldens | Stale golden titles |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| local | 150 | 0 | 0 | 0 | 0 | 12 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

STACK EVIDENCE local integration-tests/tests/chromium/account-credentials.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/agent-cli-updates.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/api-key-setup.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/archive-undo.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/auth-storage-events.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/auth-storage-fence.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/browser-errors.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/browser-logout-storage.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/browser-logout.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/browser-notifications.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/bundled-fonts.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-board-interactions.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvas-provider.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/chat-canvas-provider.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvas-reconnect.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/chat-canvas-reconnect.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvas-recovery.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvas-retention.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-abort.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-click-connect.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-close.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-dialogs.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-forms.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-gestures.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-save-reconciliation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases-selection.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-canvases.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-clear.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-list-autohide-layering.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-map-retention.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-max-width-layout.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-parent.test.ts: paired=controller,cli; missing changed=none; required changed=controller,cli; left=cli:original,controller:original; right=cli:rust,controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-row-visibility.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-scrollbar-autohide.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/chat-view-lifetime.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/code-highlight-responsiveness.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/codex-async-questions.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/codex-question-notes.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/codex-question-switching.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/codex-speed.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/combined-anchor-paging.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/combined-tab-append.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-content-sizing.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-file-drop.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-markdown.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-notice-placement.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-status-bar-git.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-status-bar-layering.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-status-bar-path.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-status-bar-settings.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/composer-toolbar-width.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/content-sized-textareas.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/directory-browser.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-chat-selection.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-deletion.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-files.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-git-failures.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-git-layout.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-git-selection.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-project-base.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-provider-revocation.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/executor-terminals.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/file-command-feedback.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/file-command-placement.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/file-conflict-polling.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/file-draft-recovery.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/file-draft-storage.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/file-draft-storage.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/file-editor-polish.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/file-vim-clipboard.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/fixture-lifecycle.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/fork-consent.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/fullscreen-chat-retention.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/fullscreen-reconnect-freshness.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/fullscreen-sidebar-setting.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/git-comparison-header.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/git-diff-loading.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/git-history-breakpoints.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/git-large-diff.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/git-pinned-file-header.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/image-cache.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/image-retry.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/inline-queue.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/lazy-language-chunks.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/markdown-file-links.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/markdown-images.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/markdown-media-spacing.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/markdown-table-padding.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/mermaid-thumbnails.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/message-selection-quote.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/mobile-resume-failures.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/mobile-resume-reconnect.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/mobile-sidebar-search.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/mobile-workspace-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/native-launcher-focus.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/native-launcher-focus.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/native-readiness.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/new-chat-composer-layout.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/new-chat-focus.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/new-chat-markdown.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/new-chat-pinned-paths.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/new-chat-prompt-draft.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/onboarding-wizard.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/preambles.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/project-path-field.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/prompt-recall.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/provider-settings.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/pull-request-inbox-access.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/pull-request-reviews.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/queue-attachments.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/queued-composer-steer.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/recent-chat-switcher.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/reconnect-transcript-replay.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/runtime-base-path.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-executor-visibility.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-prompt-actions.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-prompt-existing-chat.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-prompt-runs.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-prompt-snippets.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-prompt-toggles.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/scheduled-task-titles.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/scoped-typography.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/search-result-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/search-status-ownership.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/service-worker-cache.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/service-worker-cache.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/settings-layout.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/settings-offline.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/settings-search.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/shared-new-chat-path-validation.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/shell-agent.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/shell-slash-commands.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/sidebar-chat-layout.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/sidebar-chat-reorder.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/sidebar-executor-hierarchy.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/sidebar-project-new-chat.test.ts: paired=controller,worker; missing changed=none; required changed=controller,worker; left=controller:original,worker:original; right=controller:rust,worker:rust
STACK EVIDENCE local integration-tests/tests/chromium/snippet-default-arguments-layout.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/snippet-expansion-fast-path.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/snippet-management-search.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/snippet-palette-pointer.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/split-chat-endurance.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/theme-ansi.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/theme-bootstrap.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-bootstrap.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-css-contract.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-css-contract.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-editor-contrast.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-editor-contrast.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-editor-font.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-editor-font.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-fonts.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/theme-input-spacing.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-input-spacing.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-mermaid-contrast.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-mermaid-contrast.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-switching.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/theme-terminal-contrast.test.ts: paired=none; missing changed=none; required changed=none; left=none; right=none
IN-PROCESS (TypeScript only) local integration-tests/tests/chromium/theme-terminal-contrast.test.ts: no paired launch of a compared component. Native: none
STACK EVIDENCE local integration-tests/tests/chromium/theme-terminal-controls.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/ticket-command-notices.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/ticket-source-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/tickets-ux.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/tickets.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/transcript-virtualization.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/typography-dialog.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-active-window-border.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-capacity.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-chat-tiling.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-fullscreen-shortcut.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-popup-interaction.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-public-navigation.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-transcript-retention.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-view-groups.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
STACK EVIDENCE local integration-tests/tests/chromium/workspace-windows.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
