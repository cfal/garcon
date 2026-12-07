import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import type { FileRevision, ReadTextResponse, SaveTextResponse } from '../../../contract/file-contracts.js';
import type { ExecutorsChangedMessage } from '../../../contract/ws-events.js';
import type { ProxyConnection } from '../../support/tcp-link-proxy.js';
import { getFileRevision } from '../../support/filesystem-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { BULK_BACKENDS, observePending, waitForBulk, waitForFileText, withBulkFixture } from '../../support/executor-bulk-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

for (const backend of backendsForTrace(BULK_BACKENDS)) {
  test(`a committed save with a lost reply is recoverable only from the same worker (${backend})`, async () => {
    await withBulkFixture('save-worker-restart', backend, async (fixture, proxy, primary, initialBulk) => {
      const { client } = fixture;
      const projectPath = fixture.executionDirs.project;
      const file = join(projectPath, 'file.txt');
      const route = `/api/v1/files/text?${new URLSearchParams({ executorId: client.executorId, projectPath, path: 'file.txt' })}`;
      const replyDirection = backend === 'remote-controller-dials' ? 'fromTarget' : 'toTarget';
      const workerInstance = async () => {
        const { executors } = await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors');
        const id = executors.find(executor => executor.id === client.executorId)?.instanceId;
        if (!id) throw new Error('Expected a connected worker instance');
        return id;
      };
      const save = (content: string, expectedRevision: FileRevision) =>
        client.put<SaveTextResponse>(route, { content, expectedRevision, conflictResolution: 'reject' });
      const saveWithReplyHeld = async (bulk: ProxyConnection, content: string, expectedRevision: FileRevision) => {
        bulk.hold(replyDirection);
        const call = observePending(save(content, expectedRevision));
        const stop = new AbortController();
        try {
          await withTimeout(Promise.race([
            waitForFileText(file, text => text === content, stop.signal),
            call.result.then(() => { throw new Error('Save replied while the bulk reply was held'); }),
          ]), 30_000, () => `Save did not write "${content}" to ${file} while the bulk reply was held`);
        } finally { stop.abort(); }
        const revision = await getFileRevision(file);
        expect(revision).not.toBe(expectedRevision);
        expect(call.settled).toBe(false);
        return { call, revision };
      };

      const controllerPid = fixture.garcon.pid;
      expect(controllerPid).not.toBeNull();
      const firstInstance = await workerInstance();
      await writeFile(file, 'original');
      const before = await client.get<ReadTextResponse>(route);
      const same = await saveWithReplyHeld(initialBulk, 'saved before bulk disconnect', before.revision);
      const controllerDials = backend === 'remote-controller-dials';
      const lossCursor = client.markEvents();
      // A new bulk preparation on primary would retire the worker's old socket before the browser sees the loss.
      primary.hold(controllerDials ? 'toTarget' : 'fromTarget');
      try {
        initialBulk.disconnectLeg(controllerDials ? 'dialer' : 'listener');
        const loss = await client.waitForEvent(
          (event): event is ExecutorsChangedMessage => event.type === 'executors-changed'
            && event.executors.some(executor => executor.id === client.executorId && executor.bulk?.availability === 'reconnecting'),
          'same-worker bulk loss on the controller leg', { afterIndex: lossCursor, timeoutMs: 30_000 },
        );
        const executor = loss.executors.find(executor => executor.id === client.executorId);
        expect(executor).toMatchObject({ instanceId: firstInstance, availability: 'ready' });
        expect(executor?.bulk?.lastError).toEqual({
          code: 'EXECUTOR_BULK_UNAVAILABLE', message: 'Executor connection lost',
        });
        expect(primary.connected).toBe(true);
      } finally {
        initialBulk.disconnect();
        primary.restore();
      }
      expect((await same.call.result).revision).toBe(same.revision);
      await waitForBulk(fixture);
      expect(await workerInstance()).toBe(firstInstance);
      expect(primary.connected).toBe(true);

      const nextBulkId = proxy.activeConnectionIds.find(id => id !== primary.id && id !== initialBulk.id);
      if (nextBulkId === undefined) throw new Error('Expected a new bulk connection');
      const content = 'saved before worker crash';
      const lost = await saveWithReplyHeld(proxy.capture(nextBulkId), content, same.revision);
      await fixture.crashAndRestartExecutorWorker();
      await waitForBulk(fixture);
      expect(fixture.garcon.pid).toBe(controllerPid);
      expect(await workerInstance()).not.toBe(firstInstance);
      expect(await rejectionOf(lost.call.result)).toMatchObject({
        status: 503, body: { errorCode: 'FILE_SAVE_OUTCOME_UNKNOWN' },
      });
      const reopened = await client.get<ReadTextResponse>(route);
      expect(reopened).toMatchObject({ content, revision: lost.revision });
      const fresh = await save('explicit edit on the replacement', reopened.revision);
      expect(fresh.revision).not.toBe(reopened.revision);
      expect(await client.get<ReadTextResponse>(route)).toMatchObject({
        content: 'explicit edit on the replacement', revision: fresh.revision,
      });
    });
  }, 120_000);
}
