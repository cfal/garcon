import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { controllerToWorkerDirection, observePending, withBulkFixture } from '../../support/executor-bulk-fixture.js';
import { profileRevision, recordingProxy } from '../../support/provider-proxy.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { initializeFixtureRepository, runFixtureGit } from '../../support/git-fixture.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const PATH = '/api/v1/git/generate-commit-message';
const NO_RECEIPT_MS = 8_000;
const DIFF = 'Synthetic worker commit diff';

async function stageRepository(project: string, executorId: string, content = DIFF) {
  await initializeFixtureRepository(project);
  await writeFile(join(project, 'worker.txt'), `${content}\n`);
  await runFixtureGit(project, 'add', 'worker.txt');
  return { executorId, project, files: ['worker.txt'] };
}

function routing(fixture: IntegrationFixture) {
  const { agentId, provider } = fixture.directAgents.openAi;
  return {
    generationExecutorId: fixture.client.executorId,
    agentId,
    model: provider.model,
    apiProviderId: provider.providerId,
    modelEndpointId: provider.endpointId,
    modelProtocol: provider.protocol,
  };
}

for (const independentCatalog of [false, true]) {
  test.each(remoteBackendsForTrace())(independentCatalog
    ? 'explicit remote generation completes while an independent Local catalog is held (%s)'
    : 'explicit remote generation does not discover the saved Local Auto catalog (%s)', async executionBackend => {
    const entered = new Deferred<void>();
    const release = new Deferred<void>();
    let catalogCompleted = false;
    const gate = Bun.serve({
      hostname: '0.0.0.0',
      port: 0,
      async fetch() {
        entered.resolve();
        await release.promise;
        return new Response(null, { status: 204 });
      },
    });
    try {
      await withIntegrationFixture('git-explicit-generation-local-hold', async fixture => {
        const repo = await stageRepository(fixture.executionDirs.project, fixture.client.executorId);
        const route = routing(fixture);
        const { client, fakeProviders } = fixture;
        const catalog = independentCatalog
          ? client.get('/api/v1/models?executorId=local&agent=antigravity').finally(() => { catalogCompleted = true; })
          : null;
        const held = fakeProviders.openAi.holdNext({ model: route.model });
        let pending: Promise<{ message: string; directoryPrefix: string }> | undefined;
        try {
          if (catalog) {
            await withTimeout(Promise.race([
              entered.promise,
              catalog.then(() => { throw new Error('Local catalog settled without entering its hold'); }),
            ]), NO_RECEIPT_MS, () => 'Independent Local catalog did not reach its hold');
          }
          pending = client.post(PATH, { ...repo, ...route });
          const modelReceipt = held.received.then(request => ({ kind: 'remote model' as const, request }));
          const first = await withTimeout(Promise.race([
            modelReceipt,
            ...(!independentCatalog ? [entered.promise.then(() => ({ kind: 'Local catalog' as const }))] : []),
            pending.then(() => { throw new Error('Generation settled without a model request'); }),
          ]), NO_RECEIPT_MS, () => 'No generation request while the Local catalog was held');
          expect(first.kind).toBe('remote model');
          if (first.kind !== 'remote model') throw new Error('Remote generation entered Local discovery');
          expect(first.request.body.model).toBe(route.model);
          expect(first.request.lastUserText).toContain(`+${DIFF}`);
          held.releaseText('feat: synthetic generated message');
          expect(await pending).toEqual({ message: 'feat: synthetic generated message', directoryPrefix: '' });
          expect(catalogCompleted).toBe(false);
          if (!catalog) expect(entered.settled).toBe(false);
        } finally {
          release.resolve();
          held.releaseText('feat: synthetic cleanup');
          await Promise.allSettled([catalog, pending]);
        }
      }, {
        executionBackend,
        projectRoots: 'separate',
        prepareRemoteController: async ({ root }) => {
          const shim = join(root, 'held-agy');
          await writeFile(shim, `#!/bin/sh
if [ "$1" = models ]; then
  "${process.execPath}" -e 'const response = await fetch("http://127.0.0.1:${gate.port}/entered"); if (response.status !== 204) process.exit(1);'
  printf 'synthetic-local\tsynthetic local\n'
else
  printf '1.0.0\n'
fi
`, { mode: 0o700 });
          return { GARCON_ANTIGRAVITY_BINARY: shim };
        },
      });
    } finally {
      release.resolve();
      gate.stop(true);
    }
  }, 45_000);
}

test.each(remoteBackendsForTrace())('an incomplete remote override refuses before inheriting saved routing (%s)', async executionBackend => {
  await withIntegrationFixture('git-incomplete-remote-override', async fixture => {
    const repo = await stageRepository(fixture.executionDirs.project, fixture.client.executorId);
    const route = routing(fixture);
    const { client, fakeProviders } = fixture;
    await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${route.apiProviderId}`, {});
    await client.updateSettings({ ui: { commitMessage: {
      executorId: 'local', agentId: route.agentId, model: route.model, thinkingMode: 'none',
      apiProviderId: route.apiProviderId, modelEndpointId: route.modelEndpointId, modelProtocol: route.modelProtocol,
    } } });
    const count = fakeProviders.openAi.requests().length;
    for (const override of [
      { generationExecutorId: route.generationExecutorId },
      { generationExecutorId: route.generationExecutorId, agentId: route.agentId, model: route.model, apiProviderId: route.apiProviderId },
    ]) {
      const result = await rejectionOf(client.post(PATH, { ...repo, ...override }));
      expect(result).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED', retryable: false } });
    }
    await client.delete(`/api/v1/api-provider-assignments?executorId=${route.generationExecutorId}&apiProviderId=${route.apiProviderId}`);
    const unassigned = await rejectionOf(client.post(PATH, { ...repo, ...route }));
    expect(unassigned).toMatchObject({ status: 500, body: { errorCode: 'commit_message_generation_failed' } });
    expect(fakeProviders.openAi.requests()).toHaveLength(count);
  }, { executionBackend, projectRoots: 'separate' });
}, 45_000);

test.each(remoteBackendsForTrace())('provider proxy fences stale remote generation for a Local repository (%s)', async executionBackend => {
  const proxy = await recordingProxy();
  try {
    await withBulkFixture('provider-proxy-commit', executionBackend, async (fixture, _link, primary) => {
      const { client, fakeProviders } = fixture;
      const largeDiff = `${DIFF}\n${'Synthetic change\n'.repeat(3000)}`;
      const repo = await stageRepository(fixture.dirs.project, 'local', largeDiff);
      const route = routing(fixture);
      const request = { ...repo, ...route };
      const revision = await profileRevision(fixture, route.apiProviderId);
      proxy.allow(fakeProviders.openAi.baseUrl);

      const direction = controllerToWorkerDirection(executionBackend);
      const before = primary.received[direction];
      primary.throttle(8 * 1024);
      const stale = observePending(client.post(PATH, request));
      try {
        await primary.waitForBytes(direction, before + 16 * 1024);
        primary.hold(direction);
        expect(stale.settled).toBe(false);
        await client.put(`/api/v1/api-providers?id=${route.apiProviderId}`, { revision, proxy: proxy.policy });
      } finally {
        primary.restore();
      }
      const failure = await rejectionOf(stale.result);
      expect(failure).toMatchObject({ status: 500, body: { errorCode: 'commit_message_generation_failed' } });
      expect(JSON.stringify(failure)).not.toContain(proxy.httpProxy);
      expect(fakeProviders.openAi.requests()).toHaveLength(0);
      expect(proxy.calls).toHaveLength(0);

      const held = fakeProviders.openAi.holdNext({ model: route.model });
      const generation = client.post(PATH, request);
      try {
        const receipt = await withTimeout(Promise.race([
          held.received,
          generation.then(() => { throw new Error('Generation completed without reaching the selected model'); }),
        ]), NO_RECEIPT_MS, () => 'No model request after stale generation was rejected');
        expect(proxy.calls.map(call => call.line)).toEqual([
          `POST ${fakeProviders.openAi.baseUrl}/v1/chat/completions HTTP/1.1`,
        ]);
        expect(receipt.lastUserText).toContain(`+${DIFF}`);
      } finally {
        held.releaseText('feat: synthetic local change');
      }
      expect(await generation).toEqual({ message: 'feat: synthetic local change', directoryPrefix: '' });
    });
  } finally {
    proxy.close();
  }
}, 45_000);
