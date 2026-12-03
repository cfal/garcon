import { isRecord } from '../../common/json.js';
import { outgoingFault } from '../../server/legacy/server/remote/__tests__/integration-fixture.js';
import { servePairedRuntime } from '../../server/legacy/server/remote/__tests__/runtime-adapter.js';
import { ProducerRelay } from '../../server/legacy/server/remote/server/producer-relay.js';
import { RpcReplyJournal } from '../../server/legacy/server/remote/transport/rpc-journal.js';
import type { ExecutorRpcRequest } from '../../server/legacy/server/remote/transport/rpc-protocol.js';
import { WebSocketLink } from '../../server/legacy/server/remote/transport/websocket-link.js';
import { ExecutionRuntime } from '../../server/legacy/server/runtime/execution-runtime.js';
import { withTimeout } from './deferred.js';
import { observePending } from './executor-bulk-fixture.js';

export function countedSaveWorker(secret: string, project: string) {
  const instanceId = crypto.randomUUID();
  const link = new WebSocketLink({ role: 'worker', secret, noTls: true });
  const journal = new RpcReplyJournal();
  const relay = new ProducerRelay();
  const saves: string[] = [];
  const reconciliations: string[][] = [];
  const fault = outgoingFault(link, 'bulk');
  const scopes: ReturnType<typeof servePairedRuntime>[] = [];
  let runtime: ExecutionRuntime | undefined;
  link.onBulkSession(session => session.onMessage(encoded => {
    const frame = JSON.parse(encoded) as ExecutorRpcRequest;
    if (frame.type !== 'request') return;
    if (frame.method === 'files.save') saves.push(frame.id);
    if (frame.method === 'calls.reconcile') reconciliations.push(frame.request.calls.map(call => call.id));
  }));
  link.onSession(session => {
    runtime ??= new ExecutionRuntime({ id: session.executorId, instanceId, projectBasePath: project,
      workspaceDir: project, integrations: [], resolveCredential: async () => null });
    scopes.push(servePairedRuntime(link, session, runtime, relay, journal));
  });
  return {
    link, instanceId, saves, reconciliations,
    async dropNextSaveReply<T>(label: string, save: () => Promise<T>) {
      const lost = Promise.withResolvers<string>();
      const next = saves.length;
      fault.inject = encoded => {
        const frame: unknown = JSON.parse(encoded);
        if (!isRecord(frame) || frame.type !== 'result' || typeof frame.id !== 'string' || frame.id !== saves[next]) return null;
        fault.inject = () => null;
        lost.resolve(frame.id);
        return 'drop';
      };
      try {
        const call = observePending(save());
        const expected = `a successful files.save reply for ${label} on the worker's bulk lane`;
        const id = await withTimeout(Promise.race([
          lost.promise,
          call.result.then(
            () => { throw new Error(`Caller succeeded before observing ${expected}`); },
            cause => { throw new Error(`Caller rejected before observing ${expected}`, { cause }); },
          ),
        ]), 30_000, () => `Timed out waiting for ${expected}`);
        return { call, id };
      } finally { fault.inject = () => null; }
    },
    async dispose() {
      await link.dispose();
      for (const scope of scopes) await scope.dispose();
      journal.dispose();
      relay.dispose();
      await runtime?.dispose();
    },
  };
}
