import { AssistantMessage, CommandOutputMessage, CommandResultMessage, UserMessage } from '../../../../../common/chat-types.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptRenderingWorker } from '../../../../legacy/server/controller/chats/transcript-rendering/client.ts';
import { ShareStore } from '../../../../legacy/server/controller/chats/shares/store.ts';
import { injectSharedChatContext, renderStandaloneSharedHtml } from '../../../../legacy/server/controller/chats/shares/page.ts';
import { readFile } from 'node:fs/promises';

if (Bun.version !== '1.4.3') throw new Error(`Expected Bun 1.4.3, got ${Bun.version}`);
const [mode, root, token = '', size = '4'] = Bun.argv.slice(2) as [string, string, string?, string?];
const chatId = '1795856400000000';
const at = '2026-11-28T09:00:00.000Z';
const viewId = transcriptViewId('share-view');
const messages = [
  new UserMessage(at, 'synthetic input'),
  new CommandOutputMessage(at, 'synthetic', 'stdout', 'plain', 'output', { executorId: 'local', projectPath: '/private-fixture' }),
  new CommandResultMessage(at, 'synthetic', { outcome: 'finished', exitCode: 0, signal: null, capture: 'complete', cwd: { kind: 'reported', path: '/private-fixture' } }),
  new AssistantMessage(at, 'synthetic answer'),
];
const shell = '<html><head><title>Old</title><meta name="apple-mobile-web-app-title" content="Old" /></head><body class="fixture"></body></html>';
const app = { title: 'Garage <$>', version: 3 };
const canonical = 'https://fixture.test/g/shared/synthetic';
const worker = new TranscriptRenderingWorker();
const ledger = new TranscriptLedgerStore(`${root}/ledgers`);
const shares = new ShareStore(root, { rendering: worker });

try {
  if (mode === 'write') {
    while (messages.length < Number(size)) messages.push(new AssistantMessage(at, `Synthetic answer ${messages.length} ${'row '.repeat(24)}`));
    ledger.initializeCurrentView(chatId, { viewId, contentStartOrdinal: 3, rows: messages.map(message => ({ kind: 'provider-row', message, at })) });
  }
  await shares.init();
  if (mode === 'read-store') {
    const chat = await shares.getMessages(token, () => ({ start: 1, end: 3 }));
    if (!chat) throw new Error('Share not found');
    const text = await shares.getTextPath(token);
    if (!text) throw new Error('Share text not found');
    console.log(JSON.stringify({ page: chat, text: await readFile(text, 'utf8') }));
  } else {
    const watermark = ledger.highWatermark(chatId);
    const header = { chatId, title: 'Synthetic <&> share', agentId: 'codex', model: 'fixture', projectPath: '/workspace', sharedAt: at,
      origin: { transcriptViewId: viewId, lastOrdinal: watermark.ordinal }, shareToken: 'fixture' };
    if (mode === 'publish') {
      const { shareToken: _, ...publication } = header;
      const entry = await ledger.withStoredRowsThrough(chatId, watermark, rows => shares.publish(chatId, { ...publication, contentStartOrdinal: 3 }, rows));
      console.log(entry.shareToken);
    } else {
      const rendered = await ledger.withStoredRowsThrough(chatId, watermark, async rows => {
        const start = performance.now();
        let last = start;
        let gap = 0;
        const timer = setInterval(() => { const now = performance.now(); gap = Math.max(gap, now - last); last = now; }, 1);
        try { return await worker.renderShareSnapshot({ header, rows, contentStartOrdinal: 3 }); }
        finally { clearInterval(timer); console.error(`Bun share ${rows.length}: ${performance.now() - start} ms, gap ${Math.max(gap, performance.now() - last)} ms`); }
      });
      console.log(JSON.stringify({ snapshot: new TextDecoder().decode(rendered.snapshot), text: new TextDecoder().decode(rendered.text),
        html: injectSharedChatContext(shell, rendered.header, 'fixture', canonical, app, '/g'),
        standalone: renderStandaloneSharedHtml(rendered.header, 'fixture', canonical, app, '/g') }));
    }
  }
} finally {
  worker.close();
  ledger.close();
}
