import { expect, test } from 'bun:test';
import { webSocketProtocolsForAuth } from '../../../contract/ws-auth.js';
import { withTimeout } from '../../support/deferred.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

test('missing chat IDs receive correlated validation errors on the public socket', async () => {
  await withIntegrationFixture('ws-request-validation', async (fixture) => {
    const socket = new WebSocket(
      fixture.garcon.baseUrl.replace(/^http/, 'ws') + '/ws',
      webSocketProtocolsForAuth(fixture.garcon.authToken),
    );
    try {
      await withTimeout(new Promise<void>((resolve, reject) => {
        socket.onopen = () => resolve();
        socket.onerror = () => reject(new Error('Primary socket failed to open'));
      }), 5_000, () => 'Primary socket did not open');
      for (const type of ['chat-subscribe', 'chat-reload']) {
        for (const chatId of [undefined, null, '', 123]) {
          const clientRequestId = `${type}-${String(chatId)}`;
          const response = new Promise<unknown>((resolve) => {
            socket.onmessage = event => {
              const message = JSON.parse(String(event.data));
              if (message.clientRequestId === clientRequestId) resolve(message);
            };
          });
          socket.send(JSON.stringify({
            type, chatId, clientRequestId, transcriptViewId: 'view-1', afterOrdinal: 0,
          }));
          expect(await withTimeout(response, 5_000, () => `No response for ${clientRequestId}`))
            .toMatchObject({
              type: 'client-request-error', clientRequestId, requestType: type,
              code: 'MISSING_CHAT_ID', retryable: false,
            });
        }
      }
    } finally {
      socket.close();
    }

    let tracedSocket: WebSocket | undefined;
    const client = await GarconTestClient.connect(fixture.garcon.baseUrl, {
      authToken: fixture.garcon.authToken,
      createWebSocket: (url, protocols) => (tracedSocket = new WebSocket(url, protocols)),
    });
    try {
      if (!tracedSocket) throw new Error('No socket was created for the traced client');
      const afterIndex = client.markEvents();
      tracedSocket.send('{');
      const fault = await client.waitForEvent(
        (event) => event.type === 'ws-fault',
        'malformed JSON fault',
        { afterIndex },
      );
      expect(fault).toMatchObject({ type: 'ws-fault', error: 'Malformed JSON' });
      await client.ping();
    } finally {
      await client.close();
    }
  });
}, 30_000);
