import { join } from 'node:path';
import { AssistantMessage } from '../../../../../common/chat-types.ts';
import { createForkedChat } from '../../../../legacy/server/controller/chats/fork-chat.ts';
import { ChatRegistry } from '../../../../legacy/server/controller/chats/store.ts';
import { transcriptViewId, type LedgerRowDraft } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerService } from '../../../../legacy/server/controller/ledger/service.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';
import { SettingsStore } from '../../../../legacy/server/controller/settings/store.ts';

if (Bun.version !== '1.4.3') throw new Error('Expected Bun 1.4.3, received ' + Bun.version);
const [mode, root, forkKind] = Bun.argv.slice(2) as [string, string, 'native' | 'handoff'];
const SOURCE = '1795810498301000';
const TARGET = '1795810498301001';
const AT = '2026-11-28T09:00:00.000Z';
globalThis.Date = new Proxy(Date, {
  construct: (target, args, receiver) => Reflect.construct(target, args.length ? args : [AT], receiver),
});
const store = new TranscriptLedgerStore(join(root, 'ledger'), {
  createViewId: () => transcriptViewId('target-view'),
  now: () => AT,
});
const ledger = new TranscriptLedgerService(store);

function assistant(content: string, position: string): LedgerRowDraft {
  return { kind: 'provider-row', at: AT, message: new AssistantMessage(AT, content), providerMeta: { position } };
}

try {
  if (mode === 'seed' || mode === 'write') {
    store.initializeCurrentView(SOURCE, {
      viewId: transcriptViewId('source-view'),
      contentStartOrdinal: 2,
      rows: [
        assistant('Earlier binding', 'old-position'),
        assistant('Source reply', 'source-position'),
        { kind: 'notice', at: AT, message: 'Synthetic diagnostic', detail: {} },
      ],
    });
  }
  if (mode === 'seed') process.stdout.write('null\n');
  else {
    if (mode === 'write' || mode === 'fork') {
      const registry = new ChatRegistry(root);
      await registry.init();
      if (!registry.getChat(SOURCE)) registry.addChat({
        id: SOURCE,
        agentId: 'test',
        agentSessionId: 'source-session',
        model: 'model',
        projectPath: '/fixture',
        tags: ['fixture'],
        preambleSelection: { revision: 2, orderedPreambleIds: [] },
        parentChatId: null,
        lineage: null,
      });
      const settings = new SettingsStore(root);
      await settings.init();
      const session = { agentSessionId: 'forked-session', nativeSession: null, nativeSeedReceipt: null };
      await createForkedChat({
        sourceSession: registry.getChat(SOURCE)!,
        sourceChatId: SOURCE,
        targetChatId: TARGET,
        signal: new AbortController().signal,
        upToOrdinal: 3,
        allowHandoffFork: forkKind === 'handoff',
        registry,
        settings,
        metadata: { getChatMetadata: () => null, addNewChatMetadata: () => {} },
        ledger,
        ownership: { delete: async () => { throw new Error('Unexpected rollback'); } },
        forkAgentSession: async (input) => {
          if (input.messageOrdinal !== 3 || input.providerMeta?.position !== 'source-position') {
            throw new Error('Native fork did not receive the selected position');
          }
          if (forkKind === 'handoff') return { kind: 'unmaterialized' };
          return {
            kind: 'materialized', session,
            cleanup: { scope: { executorId: 'local', instanceId: 'fork-fixture', integrationId: 'test' }, session },
          };
        },
        discardForkedAgentSession: async () => { throw new Error('Unexpected native discard'); },
        readForkedNativeHistory: async () => [assistant('Reply from the fork', 'fork-position')],
      });
    } else if (mode !== 'read') throw new Error('Unexpected mode: ' + mode);
    const view = store.currentView(TARGET);
    const rows = await store.withStoredRowsThrough(TARGET, store.highWatermark(TARGET), async rows => rows);
    console.log(JSON.stringify({ view, rows }));
  }
} finally {
  ledger.close();
}
