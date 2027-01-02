import { expect, test } from 'bun:test';
import { acceptancePlan, classifyPath } from '../ci-plan.js';
import { missingPrerequisite } from '../acceptance-binaries.js';
import { resolve } from 'node:path';
import {
  baselineScenarioId,
  coverage,
  scenarios,
  selectScenarios,
} from '../../integration-tests/acceptance/catalog.ts';

const root = resolve(import.meta.dir, '../..');
const REPRESENTATIVE = [...coverage.representativeScenarios];

function trackedFiles(): string[] {
  const result = Bun.spawnSync(['git', 'ls-files', '-z'], { cwd: root });
  expect(result.exitCode).toBe(0);
  return result.stdout.toString().split('\0').filter(Boolean);
}

const selectedIds = (paths: readonly string[]) => selectScenarios(paths).scenarios.map(({ id }) => id);

test('acceptance scenarios are unique, well-formed and select their representative set', () => {
  const ids = scenarios.map(({ id }) => id);
  expect(new Set(ids).size).toBe(ids.length);
  expect(ids).toContain(baselineScenarioId);
  expect(new Set(coverage.representativeScenarios).size).toBe(coverage.representativeScenarios.length);
  for (const id of coverage.representativeScenarios) expect(ids, id).toContain(id);
  for (const scenario of scenarios) {
    expect(scenario.id).toMatch(/^[a-z0-9]+(?:-[a-z0-9]+)*$/);
    expect(scenario.title.trim()).toBe(scenario.title);
    expect(scenario.title.length).toBeGreaterThan(0);
    expect(scenario.expectation.trim().endsWith('.')).toBe(true);
    expect(scenario.viewport.width).toBeGreaterThan(0);
    expect(scenario.viewport.height).toBeGreaterThan(0);
    expect(scenario.paths.length).toBeGreaterThan(0);
  }
});

test('every scenario and foundation glob matches a tracked file', () => {
  const files = trackedFiles();
  const globs = [...scenarios.flatMap(({ paths }) => paths), ...coverage.foundationPaths,
    ...scenarios.flatMap(entry => entry.gaps?.flatMap(gap => gap.paths) ?? [])];
  for (const { paths, id } of scenarios) expect(new Set(paths).size, id).toBe(paths.length);
  const stale = globs.filter(glob => !files.some(file => new Bun.Glob(glob).match(file)));
  expect(stale).toEqual([]);
});

test('a file owned by scenarios selects exactly those scenarios with the path as the reason', () => {
  expect(selectScenarios(['web/src/lib/components/chat/queue/QueueControls.svelte'])).toEqual({
    scenarios: [{ id: 'queue-edit', reasons: ['web/src/lib/components/chat/queue/QueueControls.svelte'] }],
    gaps: [],
  });
  expect(selectScenarios(['web/src/lib/api/chats.ts'])).toEqual({
    scenarios: [
      { id: 'chat-send', reasons: ['web/src/lib/api/chats.ts'] },
      { id: 'queue-edit', reasons: ['web/src/lib/api/chats.ts'] },
      { id: 'steer-and-stop', reasons: ['web/src/lib/api/chats.ts'] },
    ],
    gaps: ['Chat clear, export and delete need separate checks.'],
  });
});

test('a shared foundation file selects the representative scenarios and keeps direct owners', () => {
  const client = selectScenarios(['web/src/lib/api/client.ts']);
  expect(client.scenarios.map(({ id }) => id)).toEqual(REPRESENTATIVE);
  expect(client.gaps).toEqual([]);
  for (const { reasons } of client.scenarios) {
    expect(reasons).toEqual(['web/src/lib/api/client.ts (shared foundation)']);
  }
  expect(selectedIds(['crates/garcon-controller/src/lib.rs'])).toEqual(REPRESENTATIVE);
  expect(selectedIds(['contract/chat-types.ts'])).toEqual(REPRESENTATIVE);
  const socket = selectScenarios(['web/src/lib/ws/connection.svelte.ts']);
  expect(socket.scenarios.map(({ id }) => id)).toEqual(['reconnect', 'chat-send', 'chat-switching', 'mobile-sidebar']);
  expect(socket.scenarios[0]?.reasons).toEqual(['web/src/lib/ws/connection.svelte.ts']);
  expect(socket.scenarios[1]?.reasons).toEqual(['web/src/lib/ws/connection.svelte.ts (shared foundation)']);
  expect(socket.gaps).toEqual([]);
});

test('an uncovered product file selects the baseline and is reported as a gap', () => {
  const path = 'web/src/lib/new-surface/index.ts';
  const gap = `${path} has no acceptance scenario; the baseline scenario "${baselineScenarioId}" runs instead.`;
  expect(selectScenarios([path])).toEqual({
    scenarios: [{ id: baselineScenarioId, reasons: [`${path} (no scenario covers it)`] }],
    gaps: [gap],
  });
  expect(selectedIds(['crates/garcon-ledger/src/store.rs', 'contract/chat-view.ts'])).toEqual(REPRESENTATIVE);
  expect(selectScenarios(['crates/garcon-new/src/lib.rs']).gaps).toHaveLength(1);
  expect(selectScenarios(['contract/chat-view.ts']).gaps).toEqual([]);
});

test('tests, docs, CI, scripts and native clients select nothing', () => {
  const paths = [
    'web/src/lib/components/chat/queue/__tests__/queue.test.ts',
    'web/src/lib/components/chat/queue/QueueControls.test.ts',
    'web/src/test/app/fixture.ts',
    'crates/garcon-http/tests/routes.rs',
    'crates/garcon-http/src/routes/chat_commands/queue_entry_tests.rs',
    'crates/garcon-cases/src/table.rs',
    'integration-tests/tests/server/queue-lifecycle.test.ts',
    'integration-tests/tests/chromium/inline-queue.test.ts',
    'integration-tests/bombadil/run.ts',
    'integration-tests/package.json',
    'docs/ci.md',
    'docs/website/src/content/docs/index.mdx',
    '.github/workflows/integration-tests.yml',
    'scripts/ci-plan.ts',
    'scripts/__tests__/ci-plan.test.ts',
    'native/src/lib/app.svelte',
    'parity/src/replay.ts',
    'package.json',
    'bun.lock',
    'README.md',
    'screenshots/readme-workspace.png',
  ];
  expect(selectScenarios(paths)).toEqual({ scenarios: [], gaps: [] });
});

test('an acceptance implementation selects its own journey', () => {
  for (const { id } of scenarios) {
    const path = `integration-tests/tests/acceptance/${id}.test.ts`;
    expect(selectScenarios([path])).toEqual({ scenarios: [{ id, reasons: [path] }], gaps: [] });
  }
});

test('an empty change selects nothing', () => {
  expect(selectScenarios([])).toEqual({ scenarios: [], gaps: [] });
});

test('selection follows catalog order and merges repeated paths', () => {
  const queue = 'web/src/lib/components/chat/queue/QueueControls.svelte';
  const agent = 'web/src/lib/new-surface/index.ts';
  const result = selectScenarios([agent, queue, agent, 'docs/ci.md', queue]);
  expect(result.scenarios.map(({ id }) => id)).toEqual(['queue-edit', 'chat-send']);
  expect(result.scenarios[0]?.reasons).toEqual([queue]);
  expect(result.gaps).toEqual([
    `${agent} has no acceptance scenario; the baseline scenario "${baselineScenarioId}" runs instead.`,
  ]);
});

test('tracked product areas have explicit owners or shared foundation coverage', () => {
  const files = trackedFiles().filter(file => /^(web\/(src|static|messages)|crates)\//.test(file));
  const product = files.filter(path => !coverage.nonProductPaths.some(pattern => new Bun.Glob(pattern).match(path)));
  expect(product.length).toBeGreaterThan(3000);
  const patterns = [...coverage.foundationPaths, ...scenarios.flatMap(scenario => scenario.paths)]
    .map(pattern => new Bun.Glob(pattern));
  expect(product.filter(path => !patterns.some(pattern => pattern.match(path)))).toEqual([]);
  for (const path of ['web/src/routes/future/page.ts', 'web/src/lib/future/page.ts', 'web/static/future/logo.svg',
    'crates/garcon-http/src/routes/future.rs', 'crates/garcon-stores/src/future/store.rs']) {
    expect(selectScenarios([path]).gaps, path).toHaveLength(1);
  }
});

test('every catalog entry has a test and every test has a catalog entry', () => {
  const tests = [...new Bun.Glob('integration-tests/tests/acceptance/*.test.ts').scanSync({ cwd: root })];
  expect(tests.sort()).toEqual(scenarios.map(({ id }) => `integration-tests/tests/acceptance/${id}.test.ts`).sort());
});

test('shared UI changes stay representative and domain owners precede fallback clips', () => {
  for (const path of [
    'web/src/lib/components/shared/pill-class.ts',
    'web/src/lib/components/shared/Button.svelte',
    'web/src/lib/components/ui/dialog/Dialog.svelte',
  ]) {
    expect(selectedIds([path])).toEqual(REPRESENTATIVE);
  }
  for (const [file, id] of [
    ['crates/garcon-agent-claude/src/runtime.rs', 'provider-claude'],
    ['crates/garcon-runtime/src/git/status.rs', 'git-changes'],
    ['crates/garcon-http/src/routes/files/tree.rs', 'files-edit'],
    ['crates/garcon-stores/src/tickets/store.rs', 'tickets'],
    ['crates/garcon-http/src/routes/terminals.rs', 'terminal'],
    ['crates/garcon-execution/src/scheduled_prompts/scheduler.rs', 'schedules'],
    ['crates/garcon-search/src/worker.rs', 'search'],
    ['crates/garcon-link/src/rpc_protocol.rs', 'remote-executor'],
    ['web/src/lib/components/sidebar/search/SidebarSearchPanel.svelte', 'search'],
    ['contract/share-types.ts', 'public-share'],
  ]) expect(selectedIds(['web/src/app.css', file])[0], file).toBe(id);
});

test('representative changes select evidence for the visible outcome', () => {
  const cases: [number, string[], string[]][] = [
    [1887, ['crates/garcon-http/src/server_event_wiring/task_queue.rs', 'crates/garcon-controller/src/chat_surface.rs'],
      ['chat-send', 'chat-switching']],
    [1893, ['crates/garcon-chats/src/shares/redaction.rs', 'crates/garcon-stores/src/shares/snapshot.rs'], ['public-share']],
    [1956, ['crates/garcon-stores/src/preambles/garcon-workflow.py'], ['snippets']],
    [1961, ['crates/garcon-runtime/src/git/status.rs', 'web/src/lib/git/commit/commit-controller.svelte.ts'], ['git-changes']],
    [1967, ['crates/garcon-http/src/routes/files.rs', 'web/src/lib/files/documents/file-document-state.svelte.ts'], ['files-edit']],
    [1971, ['crates/garcon-chats/src/script_invocations.rs', 'web/src/lib/components/preambles/PreambleRow.svelte'],
      ['chat-send', 'snippets']],
    [1970, ['web/src/lib/components/layout/AppShell.svelte', 'web/src/lib/components/sidebar/SidebarChatList.svelte'],
      ['mobile-sidebar']],
    [2013, ['web/src/lib/components/preambles/PreamblesSection.svelte', 'web/src/lib/preambles/preamble-filter.ts',
      'web/src/lib/components/shared/pill-class.ts'], ['snippets']],
  ];
  for (const [pr, files, expected] of cases) {
    const ids = selectedIds(files);
    expect(ids.length).toBeLessThanOrEqual(6);
    for (const id of expected) expect(ids, String(pr)).toContain(id);
  }
});

test('representative journeys flag missing specific evidence', () => {
  expect(selectScenarios(['crates/garcon-chats/src/script_invocations.rs']).gaps.join()).toContain('timeout');
  expect(selectScenarios(['crates/garcon-agent-cursor/src/lib.rs']).gaps.join()).toContain('cursor');
  expect(selectScenarios(['crates/garcon-agent-claude/src/lib.rs']).gaps).toEqual([]);
});

test('each scripted provider identifies a missing binary before setup', async () => {
  const empty = resolve(root, 'absent-integration-install');
  for (const scenario of scenarios) {
    const provider = scenario.id.startsWith('provider-') ? scenario.id.slice('provider-'.length)
      : scenario.id === 'steer-and-stop' ? 'codex'
      : ['tool-rendering', 'permissions', 'fork-handoff', 'chat-maintenance'].includes(scenario.id) ? 'claude' : null;
    if (provider) {
      const reason = await missingPrerequisite(scenario, empty);
      expect(reason).toContain(scenario.id + ' requires ' + (provider === 'opencode' && process.platform !== 'linux' ? 'Linux' : provider));
    }
  }
  expect(await missingPrerequisite(scenarios.find(entry => entry.id === 'chat-send')!, empty)).toBeNull();
});

test('specialized journeys own their handlers, rows and settings', () => {
  for (const [path, id] of [
    ['web/src/lib/chat/sync/handlers/queue.ts', 'queue-edit'],
    ['web/src/lib/chat/sync/handlers/permissions.ts', 'permissions'],
    ['web/src/lib/chat/conversation/queued-input-move-error.ts', 'queue-edit'],
    ['web/src/lib/chat/conversation/conversation-permission-service.ts', 'permissions'],
    ['web/src/lib/chat/conversation/async-question-submission.ts', 'permissions'],
    ['web/src/lib/chat/conversation/steer-submission-policy.ts', 'steer-and-stop'],
    ['crates/garcon-execution/src/accepted_input_handler/steer.rs', 'steer-and-stop'],
    ['web/src/lib/components/chat/transcript/PermissionRequestRow.svelte', 'permissions'],
    ['web/src/lib/components/chat/transcript/AskUserQuestionForm.svelte', 'permissions'],
    ['web/src/lib/components/chat/ShareChatDialog.svelte', 'public-share'],
    ['web/src/lib/components/settings/SettingsExecutorSections.svelte', 'remote-executor'],
    ['web/src/lib/components/settings/ScheduledPromptSwitch.svelte', 'schedules'],
    ['web/src/lib/components/settings/scheduled-prompt-form-state.svelte.ts', 'schedules'],
    ['web/src/lib/components/settings/TranscriptSearchSettingsCard.svelte', 'search'],
    ['crates/garcon-http/src/ws/primary_delivery.rs', 'reconnect'],
    ['crates/garcon-http/src/browser_hub.rs', 'reconnect'],
  ]) expect(selectedIds([path]), path).toEqual([id]);
  expect(selectedIds(['crates/garcon-execution/src/accepted_input_handler.rs'])).toEqual(['queue-edit', 'steer-and-stop']);
});

test('provider changes cover the feature before the basic provider turn', () => {
  for (const [agent, file, feature] of [
    ['claude', 'tool_use_converter.rs', 'tool-rendering'],
    ['codex', 'app_server/converter.rs', 'tool-rendering'],
    ['pi', 'rpc_runtime/steering.rs', 'steer-and-stop'],
    ['opencode', 'steering.rs', 'steer-and-stop'],
    ['claude', 'permission_response.rs', 'permissions'],
    ['codex', 'app_server/approvals/registry.rs', 'permissions'],
    ['opencode', 'runtime/turn_permissions.rs', 'permissions'],
  ]) {
    const path = 'crates/garcon-agent-' + agent + '/src/' + file;
    expect(selectedIds([path]), path).toEqual([feature, 'provider-' + agent]);
  }
  const acp = selectScenarios(['crates/garcon-agents-acp/src/agent_runtime/steering.rs']);
  expect(acp.scenarios[0].id).toBe('steer-and-stop');
  expect(acp.gaps.join()).toContain('ACP');
});

test('translations use representative coverage and partial journeys name their gaps', () => {
  expect(selectedIds(['web/messages/en.json'])).toEqual(REPRESENTATIVE);
  expect(selectScenarios(['web/messages/en.json']).gaps).toEqual([]);
  for (const [path, id, area] of [
    ['web/src/lib/chat-canvas/canvas-content.ts', 'chat-views', 'chat canvas'],
    ['web/src/lib/components/chat-map/ChatMap.svelte', 'chat-views', 'chat map'],
    ['web/src/lib/components/pr/PullRequestDetailPanel.svelte', 'git-changes', 'pull requests view'],
    ['web/src/lib/components/browser/BrowserSurface.svelte', 'chat-send', 'browser panel'],
    ['web/src/lib/components/rich-text/Markdown.svelte', 'chat-send', 'rich text'],
    ['crates/garcon-agents-acp/src/client.rs', 'tool-rendering', 'garcon-agents-acp'],
  ]) {
    const selected = selectScenarios([path]);
    expect(selected.scenarios[0].id, path).toBe(id);
    expect(selected.gaps.join().toLowerCase(), path).toContain(area);
  }
});

test('the capped CI plan includes the providers behind each scripted helper', () => {
  const providers = ['claude', 'codex', 'pi', 'opencode'];
  const planned = (...paths: string[]) => acceptancePlan(
    paths.map(path => ({ path, classes: classifyPath(path) })), false,
  ).scenarios.map(({ id }) => id);
  const helper = 'integration-tests/acceptance/provider.ts';
  const expected = providers.map(id => 'provider-' + id);
  expect(planned(helper)).toEqual(['chat-send', ...expected]);
  for (const id of providers) {
    expect(planned('integration-tests/support/scripted-' + id + '.ts')).toEqual(['provider-' + id]);
  }
  const mixed = planned(helper, 'web/src/lib/components/shared/Button.svelte');
  expect(mixed).toHaveLength(6);
  for (const provider of expected) expect(mixed).toContain(provider);
});

test('chat operations select the journey that demonstrates the change', () => {
  for (const [path, id] of [
    ['web/src/lib/components/chat/transcript/conversation-tool-group-state.svelte.ts', 'tool-rendering'],
    ['crates/garcon-execution/src/fork_chat.rs', 'fork-handoff'],
    ['web/src/lib/chat/actions/fork-chat-request.ts', 'fork-handoff'],
    ['crates/garcon-stores/src/settings/chat_order_store.rs', 'chat-maintenance'],
    ['crates/garcon-http/src/ws/chat_reload.rs', 'chat-maintenance'],
  ]) expect(selectedIds([path])[0], path).toBe(id);
});

test('partial coverage names the missing domain across UI and server paths', () => {
  for (const [path, domain] of [
    ['crates/garcon-agent-direct/src/anthropic_compatible_chat_runtime.rs', 'Anthropic'],
    ['crates/garcon-agent-direct/src/openai_compatible_responses_runtime.rs', 'Responses'],
    ['crates/garcon-agent-pi/src/rpc_runtime/steering.rs', 'Pi'],
    ['crates/garcon-agent-opencode/src/runtime/turn_permissions.rs', 'OpenCode'],
    ['crates/garcon-agent-codex/src/app_server/approvals/registry.rs', 'Codex approvals'],
    ['crates/garcon-agent-codex/src/app_server/converter.rs', 'Tool rendering uses Claude'],
    ['crates/garcon-agent-codex/src/forking.rs', 'Codex and OpenCode forks'],
    ['crates/garcon-execution/src/session_commands/delete.rs', 'delete'],
    ['crates/garcon-http/src/routes/chat_export.rs', 'export'],
    ['crates/garcon-ledger/src/clear.rs', 'clear'],
    ['web/src/lib/onboarding/startup-onboarding.ts', 'Onboarding'],
    ['crates/garcon-execution/src/usage_service.rs', 'Usage'],
    ['crates/garcon-stores/src/telegram_settings_store.rs', 'Telegram'],
    ['web/src/lib/stores/notifications.svelte.ts', 'notifications'],
    ['crates/garcon-runtime/src/gh/gh_review_queries.rs', 'pull requests'],
    ['web/src/lib/api/gh.ts', 'pull requests'],
    ['crates/garcon-runtime/src/git/worktrees.rs', 'Worktree'],
    ['web/src/lib/workspace/window-tree.ts', 'window management'],
  ]) expect(selectScenarios([path]).gaps.join(), path).toContain(domain);
});
