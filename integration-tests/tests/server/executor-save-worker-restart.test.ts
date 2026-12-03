import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ExecutorConnection, ExecutorSnapshot } from '../../../common/executors.js';
import type { FileRevision, ReadTextResponse, SaveTextResponse } from '../../../common/file-contracts.js';
import type { ExecutorsChangedMessage } from '../../../common/ws-events.js';
import { tcpLinkProxy, type ProxyConnection } from '../../../server/legacy/server/remote/__tests__/tcp-link-proxy.js';
import { createExecutorSecret, executorConnectionUrl, parseConnectionUrl } from '../../../server/legacy/server/remote/transport/connection-url.js';
import { getFileRevision } from '../../../server/legacy/server/runtime/files/file-revision.js';
import { countedSaveWorker } from '../../support/counted-save-worker.js';
import { withTimeout } from '../../support/deferred.js';
import { backendsForTrace, reusableListenPort } from '../../support/execution-backend.js';
import { BULK_BACKENDS, observePending, waitForBulk, waitForFileText, withBulkFixture } from '../../support/executor-bulk-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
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

  test(`only the original worker is asked about the parked save during reconciliation (${backend})`, async () => {
    await withIntegrationFixture('counted-save-restart', async fixture => {
      const { client, dirs } = fixture;
      const outbound = backend === 'remote-controller-dials';
      const cursor = client.markEvents();
      const register = (direction: 'controller-connects' | 'executor-connects', connectionUrl?: string) =>
        client.post<ExecutorConnection & { id: string }>('/api/v1/executors', { label: 'Save peer', direction, noTls: true, connectionUrl });
      const inbound = outbound ? null : await register('executor-connects');
      const connection = inbound && parseConnectionUrl(inbound.connectionUrl);
      const secret = connection?.secret ?? createExecutorSecret();
      const first = countedSaveWorker(secret, dirs.project);
      const second = countedSaveWorker(secret, dirs.project);
      let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
      try {
        const port = outbound ? await reusableListenPort() : 0;
        const connect = (peer: typeof first) => {
          if (!connection) return peer.link.listen(port, '127.0.0.1');
          const url = new URL(connection.socketUrl);
          url.protocol = 'ws:';
          url.host = new URL(fixture.garcon.baseUrl).host;
          peer.link.dial(url.href);
        };
        const listener = connect(first);
        if (listener) proxy = await tcpLinkProxy(new URL(listener));
        const { id: executorId } = inbound ?? await register('controller-connects', executorConnectionUrl(proxy!.url, secret));
        const ready = (instanceId: string, afterIndex: number) => client.waitForEvent(
          (e): e is ExecutorsChangedMessage => e.type === 'executors-changed'
            && e.executors.some(peer => peer.id === executorId && peer.instanceId === instanceId
              && peer.availability === 'ready' && peer.bulk?.availability === 'ready'),
          'save peer bulk ready', { afterIndex, timeoutMs: 30_000 });
        await ready(first.instanceId, cursor);
        await writeFile(join(dirs.project, 'file.txt'), 'original');
        const route = `/api/v1/files/text?${new URLSearchParams({ executorId, projectPath: dirs.project, path: 'file.txt' })}`;
        const save = (content: string, expectedRevision: FileRevision) =>
          client.put<SaveTextResponse>(route, { content, expectedRevision, conflictResolution: 'reject' });
        const before = await client.get<ReadTextResponse>(route);
        const { call: same, id: sameId } = await first.dropNextSaveReply('same-worker reconnect', () => save('same worker', before.revision));
        expect(same.settled).toBe(false);
        first.link.bulk!.close();
        const saved = await same.result;
        expect(first.saves).toEqual([sameId]);
        expect(first.reconciliations.flat()).toContain(sameId);

        const { call: pending, id: parkedId } = await first.dropNextSaveReply('worker replacement', () => save('old worker', saved.revision));
        expect(pending.settled).toBe(false);
        const replacing = client.markEvents();
        // A redial can arrive while neither worker listens. The proxy holds it without publishing a refusal.
        const redial = proxy && withTimeout(proxy.holdConnections(), 30_000,
          () => 'Controller did not redial the proxy before worker replacement');
        await Promise.all([first.link.dispose(), redial]);
        if (proxy) expect(proxy.heldConnections).toBeGreaterThan(0);
        connect(second);
        proxy?.releaseConnections();
        await ready(second.instanceId, replacing);
        expect(await rejectionOf(pending.result)).toMatchObject({ status: 503, body: { errorCode: 'FILE_SAVE_OUTCOME_UNKNOWN' } });
        const reopened = await client.get<ReadTextResponse>(route);
        const fresh = await save('new worker', reopened.revision);
        expect(fresh.revision).not.toBe(reopened.revision);
        expect(first.saves).toEqual([sameId, parkedId]);
        expect(second.reconciliations.length).toBeGreaterThan(0);
        expect(second.reconciliations.flat()).not.toContain(parkedId);
        expect(second.saves).toHaveLength(1);
        expect(first.saves).not.toContain(second.saves[0]!);
      } finally {
        try { await first.dispose(); await second.dispose(); }
        finally { await proxy?.close(); }
      }
    }, { executionBackend: 'in-process' });
  }, 120_000);
}
