import { AssistantMessage, ErrorMessage, UserMessage } from '../../../../common/chat-types.ts';
import { transcriptViewId } from '../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerService } from '../../../legacy/server/controller/ledger/service.ts';
import { TranscriptLedgerStore } from '../../../legacy/server/controller/ledger/store.ts';

if (Bun.version !== '1.4.3') throw new Error(`Expected Bun 1.4.3, got ${Bun.version}`);

const [mode, root] = Bun.argv.slice(2) as [string, string];
const at = '2026-11-28T09:00:00.000Z';
const viewId = transcriptViewId('carryover-view');
const chatId = 'synthetic-chat';
const store = new TranscriptLedgerStore(root, { now: () => at });
const service = new TranscriptLedgerService(store, { now: () => at });
const summary = { title: '  Handoff summary  ', content: 'Summary\0text', detail: { type: 'handoff-summary' } } as const;

try {
  if (mode === 'write') {
    store.initializeCurrentView(chatId, {
      viewId, contentStartOrdinal: 1, rows: [
        { kind: 'provider-row', at, providerMeta: null, message: new UserMessage(at, 'Excluded prompt') },
        { kind: 'provider-row', at, providerMeta: null, message: new AssistantMessage(at, 'Previous response') },
        { kind: 'provider-row', at, providerMeta: null, message: new ErrorMessage(at, 'Not carried') },
        { kind: 'notice', at, providerMeta: null, message: 'Output lost', detail: { type: 'publication-gap' } },
      ],
    });
  } else if (mode !== 'read') {
    throw new Error(`Unknown fixture mode: ${mode}`);
  }
  const commits: number[] = [];
  const ordinals: number[] = [];
  if (mode === 'write') {
    service.subscribe(event => {
      if (event.type === 'rows') commits.push(...event.rows.map(row => row.ordinal));
    });
    const first = service.appendCarryoverNotice(chatId, viewId, summary);
    const duplicate = service.appendCarryoverNotice(chatId, viewId, { ...summary, title: 'Handoff summary' });
    const changed = service.appendCarryoverNotice(chatId, viewId, { ...summary, title: 'Other summary' });
    store.advanceContentStart(chatId, viewId, changed.ordinal + 1);
    const nextBinding = service.appendCarryoverNotice(chatId, viewId, summary);
    ordinals.push(first.ordinal, duplicate.ordinal, changed.ordinal, nextBinding.ordinal);
  }
  const messages = await service.carryoverMessages(chatId, new Set([1, 4]));
  const watermark = store.highWatermark(chatId);
  const stored = await store.withStoredRowsThrough(chatId, watermark, async rows => rows);
  process.stdout.write(JSON.stringify({ ordinals, commits, messages, stored }));
} finally {
  service.close();
}
