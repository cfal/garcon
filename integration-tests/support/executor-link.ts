import type { ExecutorsChangedMessage } from '../../contract/ws-events.js';
import type { IntegrationFixture } from './integration-fixture.js';

/**
 * Waits for the executor to become unavailable and then ready again. With
 * `bulkReady`, ready also requires the bulk lane, for a next step that would
 * otherwise race the bulk handshake.
 */
export async function waitForExecutorReconnect(
  fixture: IntegrationFixture, afterIndex: number, options: { bulkReady?: boolean } = {},
): Promise<void> {
  const { client } = fixture;
  const unavailable = await client.waitForEvent(
    (event): event is ExecutorsChangedMessage => event.type === 'executors-changed'
      && event.executors.some(executor => executor.id === client.executorId && executor.availability !== 'ready'),
    'executor unavailable after link loss', { afterIndex, timeoutMs: 20_000 },
  );
  const unavailableIndex = client.events().indexOf(unavailable);
  await client.waitForEvent(
    (event): event is ExecutorsChangedMessage => event.type === 'executors-changed'
      && event.executors.some(executor => executor.id === client.executorId && executor.availability === 'ready'
        && (!options.bulkReady || executor.bulk?.availability === 'ready')),
    options.bulkReady ? 'executor and bulk lane reconnected after link loss' : 'executor reconnected after link loss',
    { afterIndex: unavailableIndex + 1, timeoutMs: 20_000 },
  );
}
