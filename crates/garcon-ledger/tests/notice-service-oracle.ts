import { strict as assert } from 'node:assert';
import { transcriptViewId, type LedgerRowDraft } from '../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerService } from '../../../legacy/server/controller/ledger/service.ts';
import { TranscriptLedgerStore } from '../../../legacy/server/controller/ledger/store.ts';

assert.equal(Bun.version, '1.4.3');
const [mode, root] = Bun.argv.slice(2) as [string, string];
const at = '2026-11-28T09:00:00.000Z';
const floor = '2026-11-28T10:00:00.000Z';
const view = transcriptViewId('notice-view');
const chat = 'notices';
const store = new TranscriptLedgerStore(root, { now: () => at });
const ledger = new TranscriptLedgerService(store, { now: () => at });
const events: number[] = [];

try {
  if (mode === 'write') {
    const filler: LedgerRowDraft = { kind: 'notice', at, message: 'Unrelated', detail: {}, providerMeta: null };
    store.initializeCurrentView(chat, { viewId: view, contentStartOrdinal: 1, rows: [
      { kind: 'provider-row', at: floor, message: { type: 'assistant-message', timestamp: floor, content: 'Synthetic reply' }, providerMeta: null },
      ...Array.from({ length: 67 }, () => filler),
    ] });
    ledger.subscribe(event => {
      if (event.type === 'rows') events.push(...event.rows.map(row => row.ordinal));
    });
    const disclosure = ledger.appendNotice(chat, view, {
      title: '  Fixture disclosure  ', content: '  Synthetic notice\n', at, detail: { type: 'chat-id-disclosure' },
    });
    assert.equal(disclosure.at, floor);
    assert.throws(() => ledger.appendNotice(chat, view, { title: 'two\nlines', content: '' }), /single line/);
    assert.throws(() => ledger.appendNotice(chat, transcriptViewId('stale'), { content: 'Not appended' }));
    const summary = { title: '  Handoff summary  ', content: 'Fixture summary', detail: { type: 'handoff-summary' } } as const;
    const first = ledger.appendCarryoverNotice(chat, view, summary);
    assert.equal(first.at, at);
    assert.deepEqual(ledger.appendCarryoverNotice(chat, view, { ...summary, title: 'Handoff summary', at: floor }), first);
    const changed = ledger.appendCarryoverNotice(chat, view, { ...summary, content: 'Changed summary' });
    ledger.advanceContentStart(chat, view, changed.ordinal + 1);
    const next = ledger.appendCarryoverNotice(chat, view, summary);
    assert.equal(next.ordinal, changed.ordinal + 1);
    assert.deepEqual(events, []);
    await Promise.resolve();
    assert.deepEqual(events, [disclosure.ordinal, first.ordinal, changed.ordinal, next.ordinal]);
  } else {
    assert.equal(mode, 'read');
  }
  const head = store.highWatermark(chat);
  const rows = await store.withStoredRowsThrough(chat, head, async rows => rows);
  console.log(JSON.stringify({ durable: JSON.stringify(rows), events }));
} finally {
  ledger.close();
}
