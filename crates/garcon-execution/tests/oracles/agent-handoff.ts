import { join } from 'node:path';
import { AgentHandoffService } from '../../../../legacy/server/controller/agents/agent-handoff-service.ts';
import { AgentOwnershipJournal } from '../../../../legacy/server/controller/chats/agent-ownership-journal.ts';
import { ChatRegistry } from '../../../../legacy/server/controller/chats/store.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerService } from '../../../../legacy/server/controller/ledger/service.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';

if (Bun.version !== '1.4.3') throw new Error('Expected Bun 1.4.3, received ' + Bun.version);
const [mode, root] = Bun.argv.slice(2) as [string, string];
const chatId = '1795810498301000';
const at = '2026-11-28T09:00:00.000Z';
const executorId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const viewId = transcriptViewId('handoff-view');
globalThis.Date = new Proxy(Date, {
  construct: (target, args, receiver) => Reflect.construct(target, args.length ? args : [at], receiver),
});
const store = new TranscriptLedgerStore(join(root, 'ledger'), { now: () => at });
const ledger = new TranscriptLedgerService(store, { now: () => at });
const registry = new ChatRegistry(root);
await registry.init();
const offline = () => { throw new Error('Recovery must not contact an executor'); };
const integrations = { get: () => null, require: offline };
const ownership = new AgentOwnershipJournal({ workspaceDir: root, registry, ledger, integrations, isExecutorConfigured: () => true });
await ownership.initialize();

try {
  if (mode === 'decide') {
    registry.addChat({
      id: chatId, agentId: 'codex', agentOwnershipEpoch: 'source-epoch', agentSessionId: 'source-native',
      model: 'source-model', projectPath: '/source', preambleSelection: { revision: 3, orderedPreambleIds: [] },
      parentChatId: null, lineage: null,
    });
    await registry.flush();
    store.initializeCurrentView(chatId, {
      viewId, contentStartOrdinal: 1,
      rows: [{ kind: 'notice', at, message: 'Synthetic diagnostic', detail: {} }],
    });
    await ownership.decideHandoff({
      operationId: 'agent-handoff:fixture', clientRequestId: 'fixture', submittedTargetHash: 'a'.repeat(64),
      chatId, source: registry.getChat(chatId)!, target: {
        executorId, projectPath: '/target', agentId: 'codex', model: 'target-model',
        apiProviderId: null, modelEndpointId: null, modelProtocol: null, permissionMode: 'default', thinkingMode: 'none',
        agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
      },
      targetAgentOwnershipEpoch: 'target-epoch', watermark: { viewId, ordinal: 1 },
    });
  } else if (mode === 'recover') {
    let reopened = false;
    const service = new AgentHandoffService({
      registry, ledger, integrations, ownership,
      inspectProject: offline,
      endpointResolver: {} as ConstructorParameters<typeof AgentHandoffService>[0]['endpointResolver'],
      catalog: { getAgentCatalogEntry: offline },
      carryover: { planFor: offline },
      preparedCarryover: { deposit: offline, discard: offline },
      reopenProducer: () => {
        if (ownership.hasPending(chatId)) throw new Error('Reopened before discharging the ownership fence');
        reopened = true;
      },
    });
    try {
      await service.recoverPendingHandoffs();
      if (!reopened) throw new Error('Recovery did not reopen the producer');
    } finally {
      service.shutdown();
    }
  } else if (mode !== 'read') throw new Error('Unexpected mode: ' + mode);
  const { agentId, agentSessionId, projectPath, agentOwnershipEpoch } = registry.getChat(chatId)!;
  const view = store.currentView(chatId);
  const rows = await store.withStoredRowsThrough(chatId, store.highWatermark(chatId), async rows => rows);
  console.log(JSON.stringify({ agentId, agentSessionId, projectPath, agentOwnershipEpoch, pending: ownership.hasPending(chatId), view, rows }));
} finally {
  ledger.close();
}
