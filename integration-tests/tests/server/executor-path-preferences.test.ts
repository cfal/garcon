import { expect, test } from 'bun:test';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';
import { matchesStartupSelection, startupSelection } from '../../support/startup-preferences-observer.js';

test.each(['remote-controller-dials', 'remote-executor-dials'] as const)(
  'executor pin mutations preserve concurrent recents and unrelated preferences (%s)', async executionBackend => {
  await withIntegrationFixture(`executor-path-preferences-${executionBackend}`, async (fixture) => {
    const { client, directAgents, dirs } = fixture;
    const otherExecutor = '33333333-3333-4333-8333-333333333333';
    const patch = (executorId: string, pinnedPaths: string[]) => ({ paths: { byExecutor: { [executorId]: { pinnedPaths } } } });
    const initial = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    expect(initial.paths.byExecutor?.[client.executorId]).toBeUndefined();
    const chatId = fixture.newChatId();
    const request = client.directStartRequest({ chatId, content: 'Synthetic preference update', projectPath: dirs.project, agent: directAgents.openAi });
    const selection = startupSelection(request, client.executorId);
    const [started] = await client.observeStartupPreferencesBatch('concurrentPathPreferences', start => Promise.all([
      start(request),
      client.put('/api/v1/app/settings', patch(otherExecutor, ['/other/pin'])),
      client.put('/api/v1/app/settings', patch(client.executorId, ['/remote/pin'])),
    ]), {
      count: 3,
      detail: 'one startup recent and one pinned path for each of two executors',
      matches: (ordered, before) => {
        const flags = (snapshot: RemoteSettingsSnapshot) => {
          const paths = snapshot.paths.byExecutor;
          return [
            paths?.[client.executorId]?.recentPaths[0] === dirs.project
              && matchesStartupSelection(snapshot, selection),
            paths?.[client.executorId]?.pinnedPaths.includes('/remote/pin') === true,
            paths?.[otherExecutor]?.pinnedPaths.includes('/other/pin') === true,
          ];
        };
        let previous = flags(before);
        if (previous.some(Boolean)) return false;
        for (const snapshot of ordered) {
          const next = flags(snapshot);
          if (next.some((value, index) => !value && previous[index])
            || next.filter((value, index) => value && !previous[index]).length !== 1) return false;
          previous = next;
        }
        return previous.every(Boolean);
      },
    });
    expect(started.status).toBe('accepted');
    await client.waitForTurnTerminal(chatId, started.turnId);
    const expected = {
      [client.executorId]: { recentPaths: [dirs.project], pinnedPaths: ['/remote/pin'] },
      [otherExecutor]: { recentPaths: [], pinnedPaths: ['/other/pin'] },
    };
    expect((await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).paths.byExecutor).toEqual(expected);
    expect(await throwingRejectionOf(client.put('/api/v1/app/settings', { paths: { byExecutor: { [client.executorId]: { recentPaths: [] } } } }))).toThrow();
    await fixture.restartGarcon();
    expect((await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).paths.byExecutor).toEqual(expected);
  }, { executionBackend });
}, 60_000);
