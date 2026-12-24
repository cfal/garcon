import { expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';
import { withTimeout } from '../../support/deferred.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

for (const executionBackend of remoteBackendsForTrace()) {
  test(`refuses an ill-formed Shell steer before executor discovery without queueing it (${executionBackend})`, async () => {
    let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
    try {
      await withIntegrationFixture('shell-cold-steer', async fixture => {
        const { client, executionDirs } = fixture;
        const authToken = fixture.garcon.authToken;
        if (!authToken || !proxy) throw new Error('Expected authenticated remote fixture');
        const chatId = fixture.newChatId();
        const initial = await client.startChat({
          origin: 'interactive', chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          agentId: 'shell', projectPath: executionDirs.project, model: 'sh', permissionMode: 'default',
          thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} }, command: ':',
        });
        await client.waitForTurnTerminal(chatId, initial.turnId);
        const { transcriptViewId } = await client.getMessages(chatId, { limit: 1 });
        const link = proxy;
        const listening = Promise.withResolvers<string>();
        const restart = fixture.restartGarcon({
          preserveExecutorWorker: true,
          beforeStart: async () => { link.blackhole(); link.disconnect(); },
          onListenerReady: listening.resolve,
        });
        let observer: GarconTestClient | undefined;
        try {
          let cursor: number;
          try {
            const baseUrl = await withTimeout(Promise.race([
              listening.promise,
              restart.then(() => { throw new Error('Executor reconnected before the steer'); }),
            ]), 10_000, () => 'The replacement controller did not report listener readiness');
            observer = await GarconTestClient.connect(baseUrl, {
              authToken, executorId: client.executorId,
            });
            cursor = observer.markEvents();
            expect(await rejectionOf(observer.steer({
              chatId, transcriptViewId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
              whenTurnUnavailable: 'queue', content: ': > cold-steer-must-not-run; # \ud800',
            }))).toMatchObject({
              status: 400,
              body: { error: 'Request body is not well-formed Unicode.', errorCode: 'VALIDATION_FAILED', retryable: false },
            });
            expect((await observer.getExecutionControl(chatId)).queue.entries).toEqual([]);
          } finally {
            link.restore();
            link.disconnect();
            await restart;
          }
          await observer.ping();
          expect(observer.eventsSince(cursor).filter(event => 'chatId' in event && event.chatId === chatId
            && (event.type === 'chat-messages' || event.type === 'agent-run-failed' || event.type === 'agent-run-finished')))
            .toEqual([]);
          expect((await observer.getExecutionControl(chatId)).queue.entries).toEqual([]);
          expect(existsSync(join(executionDirs.project, 'cold-steer-must-not-run'))).toBe(false);
        } finally {
          await observer?.close();
        }
      }, {
        executionBackend, executorReadiness: 'primary-and-bulk',
        interceptExecutorConnection: async url => { proxy = await tcpLinkProxy(url); return proxy.url; },
      });
    } finally {
      await proxy?.close();
    }
  }, 60_000);
}
