import { expect, test } from 'bun:test';
import { withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { waitForBulk } from '../../support/executor-bulk-fixture.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

for (const executionBackend of remoteBackendsForTrace()) {
  test(`worker replacement preserves the saved prefix without retrying a pending provider turn (${executionBackend})`, async () => {
    const environment = await startScriptedClaudeTestEnvironment();
    const before = 'Synthetic saved reply';
    const stale = 'Synthetic reply from the retired worker';
    const next = 'Synthetic reply from the replacement worker';
    environment.model.scriptTurn([claudeText(before)]);
    const pending = environment.model.scriptHeldTurn([claudeText(stale)]);
    try {
      await withIntegrationFixture('scripted-worker-replacement', async fixture => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const start = (id: string, command: string) => client.startChat(liveClaudeStartRequest({
          chatId: id, projectPath: fixture.executionDirs.project, command,
        }));
        const seeded = await start(chatId, 'Synthetic start on the first worker');
        expect(await client.waitForTurnTerminal(chatId, seeded.turnId)).toMatchObject({ type: 'agent-run-finished' });
        const started = await client.runChat(liveClaudeRunRequest({ chatId, command: 'Synthetic held continuation' }));
        await withTimeout(pending.requested, 15_000, () => 'Old worker did not reach the held model response');
        expect(environment.model.requestsSince(0)).toHaveLength(2);
        await fixture.crashAndRestartExecutorWorker();
        expect(await client.waitForTurnTerminal(chatId, started.turnId)).toMatchObject({
          type: 'agent-run-failed',
          error: expect.stringContaining('Reload from native history'),
        });
        pending.release();
        await waitForBulk(fixture);
        expect(environment.model.requestsSince(0)).toHaveLength(2);
        const successor = fixture.newChatId();
        environment.model.scriptTurn([claudeText(next)]);
        const fresh = await start(successor, 'Synthetic explicit start on the replacement');
        expect(await client.waitForTurnTerminal(successor, fresh.turnId)).toMatchObject({ type: 'agent-run-finished' });
        expect(environment.model.requestsSince(0)).toHaveLength(3);
        const history = JSON.stringify((await client.getMessages(chatId)).messages);
        expect(history).toContain(before);
        expect(history).not.toContain(stale);
        expect(JSON.stringify((await client.getMessages(successor)).messages)).toContain(next);
        const terminals = client.events().filter(event => event.type === 'agent-run-failed'
          && event.chatId === chatId && event.turnId === started.turnId);
        expect(terminals).toHaveLength(1);
        environment.model.assertSettled();
      }, { executionBackend, serverEnvironment: environment.serverEnvironment });
    } finally {
      pending.release();
      environment.dispose();
    }
  }, 60_000);
}
