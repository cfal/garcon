import { expect, test } from 'bun:test';
import { readFile, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { DeleteIntentV2 } from '../../../server/legacy/server/controller/chats/agent-ownership-journal-format.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  for (const restart of [false, true]) {
    test(`offline native deletion retries ${restart ? 'after restart' : 'on reconnect'} (${executionBackend})`, async () => {
      await withIntegrationFixture(`native-delete-${executionBackend}-${restart}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const started = await fixture.client.startDirectChat({
          chatId, agent: fixture.directAgents.openAi, projectPath: fixture.executionDirs.project,
          content: 'Synthetic native cleanup input',
        });
        await fixture.client.waitForTurnTerminal(chatId, started.turnId);
        await fixture.client.waitForProcessing(chatId, false);
        await fixture.restartGarcon();
        const nativePath = await fixture.directOpenAiNativePath(chatId);
        expect((await stat(nativePath)).isFile()).toBe(true);
        const executorId = fixture.client.executorId;
        await fixture.client.patch(`/api/v1/executors/${executorId}`, { enabled: false });
        await fixture.client.deleteChat(chatId);
        const journalPath = join(fixture.dirs.workspace, 'agent-ownership-journal.json');
        const intents = async (): Promise<DeleteIntentV2[]> => JSON.parse(await readFile(journalPath, 'utf8')).ownershipIntents;
        expect(await intents()).toMatchObject([{ chatId, phase: 'registry-removed' }]);
        expect((await stat(nativePath)).isFile()).toBe(true);
        expect(await stat(join(fixture.dirs.workspace, 'transcript-ledgers', chatId)).catch(() => null)).toBeNull();

        if (restart) {
          await fixture.restartGarcon({ beforeStart: async () => {
            const path = join(fixture.dirs.workspace, 'executors.json');
            const config = JSON.parse(await readFile(path, 'utf8'));
            const executor = config.executors.find((entry: { id: string }) => entry.id === executorId);
            executor.enabled = true;
            await writeFile(path, JSON.stringify(config));
          } });
        } else {
          await fixture.client.patch(`/api/v1/executors/${executorId}`, { enabled: true });
        }

        const deadline = Date.now() + 10_000;
        while ((await intents()).length > 0 && Date.now() < deadline) await Bun.sleep(25);
        expect(await intents()).toEqual([]);
        expect(await stat(nativePath).catch(() => null)).toBeNull();
        expect((await fixture.client.listChats()).sessions).toEqual([]);
        expect(fixture.fakeProviders.openAi.requests()).toHaveLength(1);
      }, { executionBackend });
    }, 40_000);
  }
}
