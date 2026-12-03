import { isRecord } from '../../common/json.js';
import { outgoingFault } from '../../legacy/server/remote/__tests__/integration-fixture.js';
import { servePairedRuntime } from '../../legacy/server/remote/__tests__/runtime-adapter.js';
import { ProducerRelay } from '../../legacy/server/remote/server/producer-relay.js';
import { RpcReplyJournal } from '../../legacy/server/remote/transport/rpc-journal.js';
import type { ExecutorRpcRequest } from '../../legacy/server/remote/transport/rpc-protocol.js';
import { WebSocketLink } from '../../legacy/server/remote/transport/websocket-link.js';
import { ExecutionRuntime } from '../../legacy/server/runtime/execution-runtime.js';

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
    dropNextSaveReply() {
      const lost = Promise.withResolvers<string>();
      const next = saves.length;
      fault.inject = encoded => {
        const frame: unknown = JSON.parse(encoded);
        if (!isRecord(frame) || frame.type !== 'result' || typeof frame.id !== 'string' || frame.id !== saves[next]) return null;
        fault.inject = () => null;
        lost.resolve(frame.id);
        return 'drop';
      };
      return lost.promise;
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
