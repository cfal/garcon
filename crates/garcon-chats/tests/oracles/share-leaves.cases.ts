import { test } from 'bun:test';
import { injectSharedChatContext, renderStandaloneSharedHtml } from '../../../../legacy/server/controller/chats/shares/page.ts';
import { decodeLegacyShareSnapshot, decodeShareSnapshot, decodeShareSnapshotHeader, encodeShareSnapshot, isValidShareToken, normalizeShareIndexEntry } from '../../../../legacy/server/controller/chats/shares/snapshot-format.ts';
import { renderSharedChatText } from '../../../../legacy/server/controller/chats/shares/transcript.ts';
import { withholdExecutionContext } from '../../../../legacy/server/controller/chats/shares/public-messages.ts';

const header = { shareToken: 'synthetic', chatId: 'chat', title: 'Fixture <title> \u00a0', agentId: 'codex', model: 'fixture',
  projectPath: '/synthetic', sharedAt: 'now', origin: { transcriptViewId: 'view', lastOrdinal: 10 }, messageCount: 4 };
const messages = [
  { type: 'user-message', timestamp: 'now', content: '  printf text\n ', metadata: { contentMode: 'literal' } },
  { type: 'permission-request', timestamp: 'now', permissionOccurrenceId: 'permission',
    requestedTool: { type: 'bash-tool-use', timestamp: 'now', toolId: 'tool', command: 'echo fixture' }, reason: 'Check the target' },
  { type: 'tool-result', timestamp: 'now', toolId: 'tool', content: { '1': 'one', b: [1e21, null, false] }, isError: false },
  { type: 'read-tool-use', timestamp: 'now', toolId: 'tool', filePath: '/synthetic', offset: 2.8, limit: 3.6 },
];
const title = { title: 'Site <$>', version: 3 };

test('records public share transforms', () => {
  renderSharedChatText({ ...header, messages });
  renderSharedChatText({ ...header, messages: [
    { type: 'thinking', content: 'reasoning', timestamp: 'now' },
    { type: 'cli-row', content: 'info', timestamp: 'now', presentation: { style: 'notice' }, title: 'status', format: 'plain' },
    { type: 'transcript-notice', content: 'update', timestamp: 'now', detail: { type: 'preamble-selection-changed', preambles: [] } },
    { type: 'error', content: 'failure', timestamp: 'now' },
    { type: 'future-message', body: 'opaque' }, null,
  ] });
  renderStandaloneSharedHtml(header, 'synthetic', 'https://fixture.test', title, '/base');
  renderStandaloneSharedHtml({ ...header, title: 'Untitled Chat', agentId: '', messageCount: 0 }, 'fixture /', '', title);
  injectSharedChatContext('<head><title>Old</title><meta name="apple-mobile-web-app-title" content="Old"/></head><body class="app"></body>', header, 'synthetic', '', title);
  injectSharedChatContext('<head></head><body></body>', { ...header, title: '$& and $$' }, 'synthetic', '', title);
  for (const token of ['', '../synthetic', '__proto__', 'fixture-ABC_123', 'fixture\n']) isValidShareToken(token);
  normalizeShareIndexEntry('synthetic', header);
  normalizeShareIndexEntry('synthetic', { ...header, title: '' });
  const encoded = encodeShareSnapshot(header, messages);
  decodeShareSnapshotHeader('synthetic', encoded.split('\n')[0]!);
  decodeShareSnapshotHeader('synthetic', JSON.stringify({ ...header, frozenMessageCount: 4 }));
  decodeShareSnapshot('synthetic', encoded);
  decodeShareSnapshot('synthetic', encoded + '\n');
  decodeLegacyShareSnapshot('synthetic', { ...header, messages });
  withholdExecutionContext({ type: 'command-output', content: 'synthetic', context: { executorId: 'local', projectPath: '/synthetic' } });
  withholdExecutionContext({ type: 'command-result', result: { cwd: { kind: 'reported', path: '/synthetic' }, outcome: 'finished' } });
  withholdExecutionContext({ type: 'assistant-message', content: 'kept' });
});
