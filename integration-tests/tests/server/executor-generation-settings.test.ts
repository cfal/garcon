import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { GENERATION_UI_SETTING_KEYS, normalizeRemoteSettingsSnapshot, type RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { SettingsChangedMessage } from '../../../contract/ws-events.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

function waitForSettingsVersion(client: GarconTestClient, version: number, afterIndex: number) {
  return client.waitForEvent((event): event is SettingsChangedMessage =>
    event instanceof SettingsChangedMessage && event.settings.version === version,
  `Settings broadcast (version ${version})`, { afterIndex });
}

test('one-shot settings reject chat-only agents even when effort is omitted', async () => {
  await withIntegrationFixture('generation-chat-only', async ({ client }) => {
    const before = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    for (const key of GENERATION_UI_SETTING_KEYS) {
      for (const effort of [{}, { thinkingMode: 'none' }]) {
        const selection = { executorId: client.executorId, agentId: 'fx', model: 'default', ...effort };
        const failure = await rejectionOf(client.put('/api/v1/app/settings', { ui: { [key]: selection } }));
        expect(failure).toMatchObject({ status: 422, body: { errorCode: 'VALIDATION_FAILED', retryable: false } });
      }
    }
    expect((await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).ui).toEqual(before.ui);
  });
}, 30_000);

test('malformed generation updates preserve durable selections and readable settings', async () => {
  await withIntegrationFixture('executor-generation-settings', async (fixture) => {
    const { client } = fixture;
    const executor = await client.post<{ id: string }>('/api/v1/executors', {
      label: 'Offline generator', direction: 'executor-connects',
    });
    const agent = fixture.directAgents.openAi;
    const selection = {
      executorId: executor.id, agentId: agent.agentId, model: agent.provider.model,
      apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
      modelProtocol: agent.provider.protocol,
    };
    await client.updateSettings({ ui: Object.fromEntries(GENERATION_UI_SETTING_KEYS.map((key) => [key, selection])) });
    const saved = await readFile(join(fixture.dirs.workspace, 'project-settings.json'), 'utf8');

    for (const key of GENERATION_UI_SETTING_KEYS) {
      expect(await rejectionOf(client.put('/api/v1/app/settings', { ui: { [key]: { ...selection, agentId: '!' } } }))).toMatchObject({ status: 400, body: { errorCode: 'INVALID_REMOTE_SETTINGS' } });
      for (const malformed of [null, [], '', 0, false]) {
        await client.put('/api/v1/app/settings', { ui: { [key]: malformed } });
      }
    }
    expect(await readFile(join(fixture.dirs.workspace, 'project-settings.json'), 'utf8')).toBe(saved);
    await fixture.crashAndRestartGarcon();
    const snapshot = await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    for (const key of GENERATION_UI_SETTING_KEYS) {
      expect(snapshot.ui[key]).toMatchObject(selection);
      expect(snapshot.uiEffective[key]?.executorId).toBe(executor.id);
    }
    const afterRestart = fixture.client;
    const beforeReset = afterRestart.markEvents();
    const { settings: { version: resetVersion } } = await afterRestart.updateSettings({
      ui: Object.fromEntries(GENERATION_UI_SETTING_KEYS.map((key) => [key, {}])),
    });
    await waitForSettingsVersion(afterRestart, resetVersion, beforeReset);
    const reset = await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    for (const key of GENERATION_UI_SETTING_KEYS) {
      expect(reset.ui[key]).toBeUndefined();
      expect(reset.uiEffective[key]?.executorId).toBe('local');
    }
  }, { executionBackend: 'local' });
}, 30_000);

test('malformed persisted generation targets remain repairable through settings reads and broadcasts', async () => {
  await withIntegrationFixture('unavailable-generation-settings', async (fixture) => {
    const executor = '22222222-2222-4222-8222-222222222222';
    const agent = fixture.directAgents.openAi;
    const selections = {
      chatTitle: { executorId: 'not-a-executor', agentId: agent.agentId, model: agent.provider.model, enabled: true },
      agentSwitchCompaction: { executorId: executor, enabled: true },
      commitMessage: { executorId: 42, agentId: agent.agentId, model: agent.provider.model },
      promptRefinement: { executorId: executor, model: agent.provider.model },
    };
    await fixture.restartGarcon({ beforeStart: async () => {
      const path = join(fixture.dirs.workspace, 'project-settings.json');
      const stored = JSON.parse(await readFile(path, 'utf8'));
      stored.ui = { ...stored.ui, ...selections, appIdentity: { title: 'Synthetic retained title' } };
      await writeFile(path, JSON.stringify(stored));
    } });
    const client = fixture.client;
    const check = (snapshot: RemoteSettingsSnapshot) => {
      const parsed = normalizeRemoteSettingsSnapshot(snapshot);
      expect(parsed).not.toBeNull();
      expect(parsed?.ui.appIdentity).toEqual({ title: 'Synthetic retained title' });
      for (const key of GENERATION_UI_SETTING_KEYS) {
        expect(parsed?.ui[key]).toMatchObject({ ...selections[key], executorId: key === 'commitMessage' ? '' : selections[key].executorId });
        expect(parsed?.uiEffective[key]).toBeUndefined();
      }
    };
    check(await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings'));
    const observer = await fixture.connectObserver('unavailable-generation-settings');
    const afterIndex = observer.markEvents();
    check((await client.updateSettings({ ui: { pinnedInsertPosition: 'bottom' } })).settings);
    const changed = await observer.waitForEvent((event): event is SettingsChangedMessage => event instanceof SettingsChangedMessage,
      'Readable settings broadcast', { afterIndex });
    check(changed.settings);
    const requestsBefore = fixture.fakeProviders.openAi.requests().length;
    for (const key of GENERATION_UI_SETTING_KEYS) {
      expect(await rejectionOf(client.put('/api/v1/app/settings', { ui: { [key]: selections[key] } }))).toMatchObject({ status: 400, body: { errorCode: 'INVALID_REMOTE_SETTINGS' } });
      expect(await rejectionOf(client.post('/api/v1/app/generation/test', { target: key, configurationKey: 'unavailable' }))).toMatchObject({ body: { errorCode: 'GENERATION_TEST_FAILED' } });
    }
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(requestsBefore);
    const clientBeforeRepair = client.markEvents();
    const observerBeforeRepair = observer.markEvents();
    const { settings: { version: repairedVersion } } = await client.updateSettings({
      ui: Object.fromEntries(GENERATION_UI_SETTING_KEYS.map((key) => [key, {}])),
    });
    await Promise.all([
      waitForSettingsVersion(client, repairedVersion, clientBeforeRepair),
      waitForSettingsVersion(observer, repairedVersion, observerBeforeRepair),
    ]);
    await fixture.restartGarcon();
    const repaired = await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    for (const key of GENERATION_UI_SETTING_KEYS) {
      expect(repaired.ui[key]).toBeUndefined();
      expect(repaired.uiEffective[key]?.executorId).toBe('local');
    }
  }, { executionBackend: 'local' });
}, 30_000);
