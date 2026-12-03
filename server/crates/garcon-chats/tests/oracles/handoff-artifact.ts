import { AssistantMessage, BashToolUseMessage, ToolResultMessage, TranscriptNoticeMessage, UserMessage } from '../../../../../common/chat-types.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TokenFittingWorker } from '../../../../legacy/server/controller/chats/token-fitting/client.ts';

if (Bun.version !== '1.4.3') throw new Error(`Expected Bun 1.4.3, got ${Bun.version}`);
const [mode, root, size = '6'] = Bun.argv.slice(2) as [string, string, string?];
const at = '2026-11-28T09:00:00.000Z';
const view = transcriptViewId('handoff-view');
const id = '1795856400000000';
const worker = new TokenFittingWorker();
const store = new TranscriptLedgerStore(root);
const chat = { id, title: 'Fixture <&>', agentId: 'codex', model: 'fixture' };

try {
  if (mode === 'write') {
    const messages = [
      new UserMessage(at, 'literal `prompt`', undefined, { contentMode: 'literal' }),
      new BashToolUseMessage(at, 'tool', 'echo synthetic'),
      new ToolResultMessage(at, 'tool', { output: 'private-tool-result' }, false),
      new TranscriptNoticeMessage(at, 'Lost output', { type: 'publication-gap' }),
      new TranscriptNoticeMessage(at, 'Carried summary', { type: 'handoff-summary' }),
      new AssistantMessage(at, 'Synthetic answer '.repeat(333) + ' data:text/plain,private-payload'),
    ];
    while (messages.length < Number(size)) {
      if (messages.length % 5 === 0) messages.push(new UserMessage(at, `Synthetic input ${messages.length}`));
      else messages.push(new AssistantMessage(at, `Synthetic output ${messages.length} ${'content '.repeat(10)}`));
    }
    store.initializeCurrentView(id, { viewId: view, contentStartOrdinal: 1, rows: messages.map(message => ({ kind: 'provider-row', message, at })) });
  } else if (mode !== 'read') throw new Error(`Unknown mode ${mode}`);
  const head = store.highWatermark(id);
  const windows = head.ordinal > 6 ? [32_768] : [1_024, 32_768];
  for (const contextWindowTokens of windows) {
    const rendered = await store.withStoredRowsThrough(id, head, async rows => {
      const start = performance.now();
      let last = start;
      let gap = 0;
      const timer = setInterval(() => { const now = performance.now(); gap = Math.max(gap, now - last); last = now; }, 1);
      try { return await worker.renderHandoffArtifact({ chat, transcriptViewId: view, lastOrdinal: head.ordinal, contextWindowTokens, rows }); }
      finally { clearInterval(timer); console.error(`Bun handoff ${rows.length}: ${performance.now() - start} ms, gap ${Math.max(gap, performance.now() - last)} ms`); }
    });
    console.log(JSON.stringify(rendered));
  }
} finally { worker.close(); store.close(); }
