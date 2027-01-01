export type AcceptanceBackend = 'local' | 'remote-controller-dials' | 'remote-executor-dials';

export interface AcceptanceViewport {
  readonly width: number;
  readonly height: number;
}

export interface AcceptanceScenario {
  readonly id: string;
  readonly title: string;
  readonly expectation: string;
  readonly viewport: AcceptanceViewport;
  readonly backend?: AcceptanceBackend;
  readonly paths: readonly string[];
}

export interface ScenarioSelection {
  scenarios: { id: string; reasons: string[] }[];
  gaps: string[];
}

export const baselineScenarioId = 'chat-send';

const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };

export const scenarios: readonly AcceptanceScenario[] = [
  {
    id: 'chat-send',
    title: 'Send a chat message',
    expectation:
      'Sending with the button and with Enter each commits exactly one turn: the message appears once and its reply renders below it.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/chat/composer/**',
      'web/src/lib/chat/composer/**',
      'web/src/lib/chat/conversation/accepted-input-submission-service.ts',
      'web/src/lib/chat/conversation/conversation-submission-*.ts',
      'web/src/lib/chat/conversation/conversation-turn-replies.ts',
      'web/src/lib/components/chat/transcript/ConversationMessage.svelte',
      'web/src/lib/components/chat/transcript/UserMessageAttachments.svelte',
      'web/src/lib/api/chats.ts',
      'crates/garcon-http/src/routes/chat_commands/start.rs',
      'crates/garcon-http/src/routes/chat_messages.rs',
      'crates/garcon-http/src/routes/chat_messages/**',
      'crates/garcon-http/src/routes/chat_rows.rs',
      'crates/garcon-http/src/routes/chat_rows/**',
      'crates/garcon-execution/src/start_commands.rs',
      'crates/garcon-execution/src/start_commands/**',
    ],
  },
  {
    id: 'queue-edit',
    title: 'Edit the message queue',
    expectation:
      'While a reply is still running, a queued message can be edited and another removed; the queue settles and the remaining message is delivered once.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/chat/queue/**',
      'web/src/lib/chat/conversation/conversation-queue-controller.svelte.ts',
      'web/src/lib/chat/conversation/queued-input-editor-state.svelte.ts',
      'web/src/lib/chat/conversation/submission-routes.ts',
      'web/src/lib/api/chats.ts',
      'contract/chat-execution-control.ts',
      'crates/garcon-execution/src/queue_commands.rs',
      'crates/garcon-execution/src/queue_drainer.rs',
      'crates/garcon-execution/src/queue_drainer/**',
      'crates/garcon-http/src/routes/chat_commands.rs',
      'crates/garcon-http/src/routes/chat_commands/control.rs',
    ],
  },
  {
    id: 'steer-and-stop',
    title: 'Steer and stop a running turn',
    expectation:
      'Steering reaches the running turn and Stop ends it: the chat returns to idle and the transcript keeps every committed row.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/chat/composer/composer-shortcuts.ts',
      'web/src/lib/chat/composer/preference-definitions.ts',
      'web/src/lib/chat/conversation/conversation-turn-stop.ts',
      'web/src/lib/chat/conversation/conversation-lifecycle-state.svelte.ts',
      'web/src/lib/components/chat/composer/ComposerStatusBar.svelte',
      'web/src/lib/components/chat/queue/QueuedInputTrayRow.svelte',
      'web/src/lib/api/chats.ts',
      'contract/chat-stop.ts',
      'crates/garcon-execution/src/steer*.rs',
      'crates/garcon-execution/src/steer_commands/**',
      'crates/garcon-execution/src/steer_file_context/**',
      'crates/garcon-execution/src/queued_steer_delivery.rs',
      'crates/garcon-http/src/routes/chat_commands/steer.rs',
      'crates/garcon-http/src/routes/chat_commands/control.rs',
    ],
  },
  {
    id: 'chat-switching',
    title: 'Switch between chats',
    expectation:
      'Rapid A/B/A switching keeps each chat draft and leaves the composer and the dock in place.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/layout/AppShell.svelte',
      'web/src/lib/components/layout/app-shell-chat-navigation.ts',
      'web/src/lib/components/layout/app-shell-chat-navigation-controller.svelte.ts',
      'web/src/lib/components/layout/app-shell-route-sync.svelte.ts',
      'web/src/lib/chat/actions/chat-navigation.ts',
      'web/src/lib/chat/composer/chat-draft-store.svelte.ts',
      'web/src/lib/chat/sync/handlers/sidebar.ts',
      'web/src/lib/components/sidebar/*',
      'web/src/lib/components/workspace/composer-switch-bridge.svelte.ts',
      'web/src/lib/components/workspace/retained-chat-surfaces.ts',
      'web/src/lib/components/workspace/WorkspaceConversationHost.svelte',
    ],
  },
  {
    id: 'reconnect',
    title: 'Reconnect and reload',
    expectation:
      'After a lost connection recovers, the rows missed while offline appear once, and a reload shows the same transcript without lost or duplicated rows.',
    viewport: DESKTOP,
    paths: [
      'web/src/routes/+layout.svelte',
      'web/src/lib/ws/**',
      'web/src/lib/chat/sync/reconnect-coordinator.svelte.ts',
      'web/src/lib/chat/sync/router.svelte.ts',
      'web/src/lib/chat/conversation/conversation-snapshot-load.ts',
      'web/src/lib/app/foreground-recovery-coordinator.ts',
      'web/src/lib/components/auth/ReauthenticationOverlay.svelte',
    ],
  },
  {
    id: 'mobile-sidebar',
    title: 'Open the sidebar on a phone',
    expectation:
      'On a phone viewport the sidebar drawer opens, the chat list scrolls, and picking a chat opens it.',
    viewport: PHONE,
    paths: [
      'web/src/lib/components/layout/app-shell-mobile-drawer.ts',
      'web/src/lib/components/layout/mobile-viewport.ts',
      'web/src/lib/components/layout/mobile-viewport-binding.ts',
      'web/src/lib/components/workspace/BottomTabBar.svelte',
      'web/src/lib/components/workspace/mobile-workspace-tabs.ts',
      'web/src/lib/workspace/mobile-presentation-planner.ts',
      'web/src/lib/components/sidebar/*',
      'web/src/lib/sidebar/display/**',
      'web/src/lib/sidebar/projects/**',
    ],
  },
];

export const coverage = {
  representativeScenarios: ['chat-send', 'chat-switching', 'mobile-sidebar'],
  foundationPaths: [
    'web/src/app.html',
    'web/src/app.css',
    'web/src/hooks.client.ts',
    'web/vite.config.ts',
    'web/src/routes/**',
    'web/src/lib/components/layout/**',
    'web/src/lib/components/ui/**',
    'web/src/lib/components/shared/**',
    'web/src/lib/app/**',
    'web/src/lib/stores/**',
    'web/src/lib/api/client.ts',
    'web/src/lib/api/request-error-message.ts',
    'web/src/lib/ws/**',
    'web/src/lib/events/**',
    'web/src/lib/context/**',
    'web/src/lib/utils/**',
    'web/src/lib/theme/**',
    'web/src/lib/i18n/**',
    'web/src/lib/virt/**',
    'contract/**',
    'crates/garcon-controller/**',
    'integration-tests/acceptance/**',
    'integration-tests/support/**',
  ],
  productRoots: ['web/', 'contract/', 'crates/'],
  nonProductPaths: [
    '**/__tests__/**',
    '**/*.test.*',
    '**/*.spec.*',
    '**/tests/**',
    '**/tests.rs',
    '**/*_tests.rs',
    'web/src/test/**',
    'crates/garcon-bench/**',
    'crates/garcon-cases/**',
    'crates/garcon-composition-tests/**',
    'crates/garcon-test-doubles/**',
    'crates/garcon-xtask/**',
  ],
} as const;

const compile = (globs: readonly string[]) => globs.map(pattern => new Bun.Glob(pattern));

const matchesAny = (matchers: readonly Bun.Glob[], path: string): boolean =>
  matchers.some(matcher => matcher.match(path));

const compiledScenarios = scenarios.map(scenario => ({ id: scenario.id, matchers: compile(scenario.paths) }));
const foundation = compile(coverage.foundationPaths);
const nonProduct = compile(coverage.nonProductPaths);

function uncoveredProductFile(path: string): boolean {
  return coverage.productRoots.some(root => path.startsWith(root));
}

export function selectScenarios(paths: readonly string[]): ScenarioSelection {
  const reasons = new Map<string, string[]>();
  const gaps: string[] = [];
  const select = (ids: readonly string[], reason: string): void => {
    for (const id of ids) reasons.set(id, [...(reasons.get(id) ?? []), reason]);
  };
  for (const path of new Set(paths)) {
    const implementation = scenarios.find(({ id }) => path === `integration-tests/tests/acceptance/${id}.test.ts`);
    if (implementation) {
      select([implementation.id], path);
      continue;
    }
    if (matchesAny(nonProduct, path)) continue;
    const owners = compiledScenarios
      .filter(({ matchers }) => matchesAny(matchers, path))
      .map(({ id }) => id);
    const isFoundation = matchesAny(foundation, path);
    if (owners.length > 0) select(owners, path);
    if (isFoundation) select(coverage.representativeScenarios, `${path} (shared foundation)`);
    if (owners.length === 0 && !isFoundation && uncoveredProductFile(path)) {
      select([baselineScenarioId], `${path} (no scenario covers it)`);
      gaps.push(`${path} has no acceptance scenario; the baseline scenario "${baselineScenarioId}" runs instead.`);
    }
  }
  return {
    scenarios: scenarios
      .filter(({ id }) => reasons.has(id))
      .map(({ id }) => ({ id, reasons: [...new Set(reasons.get(id)!)] })),
    gaps,
  };
}
