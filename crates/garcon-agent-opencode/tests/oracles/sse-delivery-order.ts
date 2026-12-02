import assert from 'node:assert/strict';
import { OpenCodeGlobalEventListener } from '../../../../legacy/server-agents/opencode/src/agents/opencode/global-event-listener.ts';

const stop = Promise.withResolvers<void>();
const handled = Promise.withResolvers<void>();
const order: string[] = [];

async function* bufferedEvents() {
  for (const type of ['server.connected', 'test.delivery-confirmed', 'test.next-buffered-event']) {
    yield { payload: { type } };
  }
  await stop.promise;
}

const listener = new OpenCodeGlobalEventListener({
  requestTimeoutMs: 1_000,
  heartbeatTimeoutMs: 1_000,
  retryDelayMs: 1_000,
  logger: { debug() {}, info() {}, warn() {}, error() {} },
  getClient: async () => ({ global: { event: async () => ({ stream: bufferedEvents() }) } }),
  isShuttingDown: () => false,
  isTemporarilyUnavailable: () => false,
  getUnavailableRetryAfterMs: () => 0,
  markTemporarilyUnavailable: () => false,
  failRunningTurns: (error) => handled.reject(error),
  closeUnavailableInstanceIfIdle: () => false,
  async confirmEventDelivery({ waitForEvent, signal }) {
    await waitForEvent(event => event.type === 'test.delivery-confirmed', signal);
    order.push('delivery waiter');
  },
  handleEvent(_client, event) {
    if (event.type === 'test.next-buffered-event') {
      order.push('next buffered event');
      handled.resolve();
    }
  },
});

try {
  await Promise.all([listener.start(), handled.promise]);
  assert.deepEqual(order, ['delivery waiter', 'next buffered event']);
  console.log(JSON.stringify(order));
} finally {
  listener.close();
  stop.resolve();
}
