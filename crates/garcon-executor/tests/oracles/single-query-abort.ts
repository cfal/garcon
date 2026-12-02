import assert from 'node:assert/strict';
import { remoteFixture } from '../../../../legacy/server/remote/__tests__/integration-fixture.ts';

for (const dialer of ['controller', 'worker'] as const) {
  const fixture = await remoteFixture(dialer);
  try {
    const entered = Promise.withResolvers<void>();
    const observed = Promise.withResolvers<unknown>();
    fixture.generations[0]!.hooks.query = async ({ signal }) => {
      signal.addEventListener('abort', () => observed.resolve(signal.reason), { once: true });
      entered.resolve();
      throw await observed.promise;
    };
    const integration = await fixture.executor.getAgentIntegration('test');
    const caller = new AbortController();
    const result = integration.singleQuery!.run({
      prompt: 'synthetic query', model: 'fixture', thinkingMode: 'none',
      settings: integration.settings.defaults(), endpoint: null, signal: caller.signal,
    }).catch((error: unknown) => error);
    await entered.promise;
    caller.abort(new DOMException('Stopped', 'AbortError'));
    const worker = await observed.promise;
    assert(worker instanceof DOMException);
    assert.equal(worker.name, 'AbortError');
    assert.equal(worker.message, 'The operation was aborted.');
    const controller = await result;
    assert(controller instanceof Error);
    assert.equal(controller.message, 'The request was cancelled after it was sent to the executor.');
    console.log(`${dialer} dials: ${worker.name}: ${worker.message}; ${controller.message}`);
  } finally {
    await fixture.dispose();
  }
}
