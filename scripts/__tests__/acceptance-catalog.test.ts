import { expect, test } from 'bun:test';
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
  const globs = [...scenarios.flatMap(({ paths }) => paths), ...coverage.foundationPaths];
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
    gaps: [],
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
  expect(socket.scenarios.map(({ id }) => id)).toEqual(['chat-send', 'chat-switching', 'reconnect', 'mobile-sidebar']);
  expect(socket.scenarios[2]?.reasons).toEqual(['web/src/lib/ws/connection.svelte.ts']);
  expect(socket.scenarios[0]?.reasons).toEqual(['web/src/lib/ws/connection.svelte.ts (shared foundation)']);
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
  expect(selectScenarios(['crates/garcon-ledger/src/store.rs']).gaps).toHaveLength(1);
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
  expect(result.scenarios.map(({ id }) => id)).toEqual(['chat-send', 'queue-edit']);
  expect(result.scenarios[1]?.reasons).toEqual([queue]);
  expect(result.gaps).toEqual([
    `${agent} has no acceptance scenario; the baseline scenario "${baselineScenarioId}" runs instead.`,
  ]);
});

test('every non-test web source file selects a scenario', () => {
  const isTest = (file: string) => /(^|\/)__tests__\/|\.test\.|\.spec\./.test(file) || file.startsWith('web/src/test/');
  const product = trackedFiles().filter(file => file.startsWith('web/src/') && !isTest(file));
  expect(product.length).toBeGreaterThan(1000);
  expect(product.filter(file => selectScenarios([file]).scenarios.length === 0)).toEqual([]);
});

test('each scripted provider identifies a missing binary before setup', async () => {
  const empty = resolve(root, 'absent-integration-install');
  for (const scenario of scenarios) {
    const provider = scenario.id.startsWith('provider-') ? scenario.id.slice('provider-'.length)
      : scenario.id === 'steer-and-stop' ? 'codex'
      : ['tool-rendering', 'permissions'].includes(scenario.id) ? 'claude' : null;
    if (provider) {
      const reason = await missingPrerequisite(scenario, empty);
      expect(reason).toContain(scenario.id + ' requires ' + (provider === 'opencode' && process.platform !== 'linux' ? 'Linux' : provider));
    }
  }
  expect(await missingPrerequisite(scenarios.find(entry => entry.id === 'chat-send')!, empty)).toBeNull();
});
