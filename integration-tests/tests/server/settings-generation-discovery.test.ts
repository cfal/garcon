import { expect, test } from 'bun:test';
import { mkdtempDisposable, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import type { SettingsChangedMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { geminiText } from '../../support/fake-gemini-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import {
  ANTIGRAVITY_BINARY, scriptedAntigravityStartRequest, startScriptedAntigravityTestEnvironment,
} from '../../support/scripted-antigravity.js';

test.skipIf(!ANTIGRAVITY_BINARY)('publishes a remote start revision while a Local model picker is still listing Antigravity models', async () => {
  const environment = startScriptedAntigravityTestEnvironment();
  await using root = await mkdtempDisposable(join(tmpdir(), 'garcon-settings-publication-'));
  const armed = join(root.path, 'armed');
  const shim = join(root.path, 'agy');
  const entered = new Deferred<void>();
  const release = new Deferred<void>();
  const gate = Bun.serve({
    hostname: '0.0.0.0',
    port: 0,
    async fetch() {
      entered.resolve();
      await release.promise;
      return new Response(null);
    },
  });
  try {
    await writeFile(shim, `#!/bin/sh
if [ "$1" = models ] && [ -f "$GARCON_TEST_LISTING_ARMED" ]; then
  "$GARCON_TEST_LISTING_BUN" -e 'const result = await fetch(process.env.GARCON_TEST_LISTING_URL); if (!result.ok) process.exit(2);'
fi
if [ "$1" = --version ]; then exit 0; fi
printf '%s\\n' 'Please sign in to view available models.' >&2
exit 1
`, { mode: 0o700 });
    environment.model.scriptTurn([geminiText('Synthetic answer on the remote executor')]);
    await withIntegrationFixture('settings-generation-discovery', async ({ client, dirs, executionDirs, newChatId }) => {
      const baseline = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
      const version = baseline.version + 1;
      const match = (event: PrimaryWsServerMessage): event is SettingsChangedMessage =>
        event.type === 'settings-changed' && event.settings.version === version;
      await writeFile(armed, '');
      let catalogSettled = false;
      const catalog = client.fetch('/api/v1/models?executorId=local&agent=antigravity').finally(() => { catalogSettled = true; });
      void catalog.catch(() => {});
      try {
        await withTimeout(entered.promise, 4_000, () => 'Local Antigravity model listing did not enter its hold');
        const mark = client.markEvents();
        const started = await client.startChat({
          ...scriptedAntigravityStartRequest({
            chatId: newChatId(), projectPath: executionDirs.project, command: 'Synthetic worker start',
            permissionMode: 'bypassPermissions',
          }),
          executorId: client.executorId,
        });
        const receiptAt = Date.now();
        expect(started.status).toBe('accepted');
        const durable = await Bun.file(join(dirs.workspace, 'project-settings.json')).json();
        expect(durable.remoteSettingsVersion).toBe(version);
        const expectedRecent = { agentId: 'antigravity', executorId: client.executorId };
        expect(durable.recentAgentSettings[0]).toMatchObject(expectedRecent);
        const settings = await client.waitForEvent(match, `settings revision ${version} while the Local listing is held`, {
          afterIndex: mark, timeoutMs: 5_000,
        });
        expect(settings.settings.recentAgentSettings[0]).toMatchObject(expectedRecent);
        expect(catalogSettled).toBe(false);
        const receipt = client.eventRecords().slice(mark).find(({ parsed }) => match(parsed));
        if (!receipt) throw new Error(`Missing receipt timestamp for settings revision ${version}`);
        console.log(`Settings revision ${version}: socket receipt minus start receipt = ${receipt.receivedAt - receiptAt} ms, with the Local listing held.`);
        const terminal = await client.waitForTurnTerminal(started.chatId, started.turnId, { afterIndex: mark });
        expect(terminal.type).toBe('agent-run-finished');
        expect(client.eventsSince(mark).filter(match)).toHaveLength(1);
        environment.model.assertSettled();
      } finally {
        release.resolve();
      }
      const response = await catalog;
      expect(response.status).toBe(200);
    }, {
      executionBackend: 'remote-executor-dials',
      serverEnvironment: {
        ...environment.serverEnvironment,
        GARCON_ANTIGRAVITY_BINARY: shim,
        GARCON_TEST_LISTING_ARMED: armed,
        GARCON_TEST_LISTING_BUN: process.execPath,
        GARCON_TEST_LISTING_URL: `http://127.0.0.1:${gate.port}/`,
      },
      executorEnvironment: { GARCON_ANTIGRAVITY_BINARY: ANTIGRAVITY_BINARY },
      prepareWorkspace: environment.prepareWorkspace,
    });
  } finally {
    release.resolve();
    gate.stop(true);
    environment.dispose();
  }
}, 45_000);
