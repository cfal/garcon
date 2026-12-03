import {
  AssistantMessage, BashToolUseMessage, CommandOutputMessage, CommandResultMessage,
  ToolResultMessage, TranscriptNoticeMessage, UserMessage,
} from '../../../../../common/chat-types.ts';
import { transcriptViewId, type LedgerRowDraft } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';
import { TranscriptRenderingWorker } from '../../../../legacy/server/controller/chats/transcript-rendering/client.ts';

if (Bun.version !== '1.4.3') throw new Error(`Expected Bun 1.4.3, received ${Bun.version}`);

const [mode, root, size = '8'] = Bun.argv.slice(2) as [string, string, string?];
const at = '2026-11-28T09:00:00.000Z';
const viewId = transcriptViewId('export-view');
const id = '1795856400000000';
const base = { at, providerMeta: { private: 'fixture-provider-metadata' } };
const chat = { id, title: 'Fixture <&>\r\n title', agentId: 'codex', model: 'fixture`model' };
const store = new TranscriptLedgerStore(root, { now: () => at });
const rendering = new TranscriptRenderingWorker();

try {
  if (mode === 'write') {
    const rows: LedgerRowDraft[] = [
      { ...base, kind: 'provider-row', message: new UserMessage(at, 'literal ```` prompt', undefined, { contentMode: 'literal' }) },
      { ...base, kind: 'provider-row', message: new CommandOutputMessage(at, 'command', 'stdout', 'markdown', '# partial heading', { executorId: 'local', projectPath: '/fixture' }, 0) },
      { ...base, kind: 'provider-row', message: new TranscriptNoticeMessage(at, 'Gap', { type: 'publication-gap' }) },
      { ...base, kind: 'provider-row', message: new CommandResultMessage(at, 'command', { outcome: 'finished', exitCode: 0, signal: null, capture: 'complete', cwd: { kind: 'reported', path: '/fixture' } }) },
      { ...base, kind: 'provider-row', message: new BashToolUseMessage(at, 'tool', 'echo synthetic') },
      { ...base, kind: 'provider-row', message: new ToolResultMessage(at, 'tool', { b: ['data:image/png;base64,c2VjcmV0', { type: 'image', data: 'private-body' }], 2: 'numbered' }, false) },
      { ...base, kind: 'run-ended', outcome: 'failed', origin: 'core', error: { code: 'FIXTURE_FAILED', message: 'Synthetic failure' } },
      { ...base, kind: 'session', detail: { agentSessionId: 'fixture-native-id', nativeSession: null, nativeSeedReceipt: null } },
    ];
    while (rows.length < Number(size)) rows.push({ ...base, kind: 'provider-row', message: new AssistantMessage(at, `Synthetic output ${rows.length} ${'content '.repeat(12)}`) });
    store.initializeCurrentView(id, { viewId, contentStartOrdinal: 1, rows });
  } else if (mode !== 'read') {
    throw new Error(`Unknown oracle mode ${mode}`);
  }

  const watermark = store.highWatermark(id);
  for (const format of ['markdown', 'xml'] as const) {
    const bytes = await store.withStoredRowsThrough(id, watermark, async rows => {
      const start = performance.now();
      let tick = start;
      let gap = 0;
      const timer = setInterval(() => {
        const now = performance.now();
        gap = Math.max(gap, now - tick);
        tick = now;
      }, 1);
      try {
        return await rendering.renderTranscriptExport({ chat, transcriptViewId: viewId, lastOrdinal: watermark.ordinal,
          generatedAt: at, format, exclusions: ['diagnostics'], rows });
      } finally {
        clearInterval(timer);
        const elapsed = performance.now() - start;
        console.error(`Bun ${format}, ${rows.length} stored rows: ${elapsed.toFixed(2)} ms, max timer gap ${Math.max(gap, performance.now() - tick).toFixed(2)} ms`);
      }
    });
    console.log(new TextDecoder().decode(bytes));
  }
} finally {
  rendering.close();
  store.close();
}
