import { createHash } from 'node:crypto';
import { mkdir } from 'node:fs/promises';
import { dirname } from 'node:path';
import { Database } from 'bun:sqlite';
import {
  cursorAcpStoreDbPath, cursorStreamJsonStoreDbPath, loadImportableCursorChatMessagesBySessionId,
} from '../../../../legacy/server-agents/cursor/src/agents/cursor/history-loader.ts';
import { diagnosticErrorCode } from '../../../../legacy/server/common/errors.ts';

const [home, project, scenario] = process.argv.slice(2);
if (!home || !project || !scenario) throw new Error('Expected synthetic home, project and scenario');
const session = 'synthetic-session';
if (scenario === 'diagnostic') {
  try {
    await loadImportableCursorChatMessagesBySessionId(session, project, home);
  } catch (error) {
    console.log(diagnosticErrorCode(error));
    process.exit(0);
  }
  throw new Error('Expected the synthetic store to fail to load');
}
const file = scenario === 'stream'
  ? cursorStreamJsonStoreDbPath(session, project, home)
  : cursorAcpStoreDbPath(session, home);
await mkdir(dirname(file), { recursive: true });
const db = new Database(file);
try {
  db.exec('CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB)');
  const insert = db.query('INSERT INTO blobs (id, data) VALUES (?, ?)');
  const blob = (id: string, contents: object) => insert.run(id, Buffer.from(JSON.stringify(contents)));
  if (scenario === 'long') {
    db.transaction(() => {
      let parent: string | null = null;
      for (let turn = 0; turn < 1000; turn += 1) {
        const message = Buffer.from(JSON.stringify({ role: turn % 2 === 0 ? 'user' : 'assistant', content: `Synthetic message ${turn} ${'generic words '.repeat(10)}` }));
        const msgId = createHash('sha256').update(message).digest('hex');
        insert.run(msgId, message);
        const node = Buffer.concat([
          Buffer.from([1]), ...(parent ? [Buffer.from([0x0a, 0x20]), Buffer.from(parent, 'hex')] : []),
          Buffer.from([0x12, 0x20]), Buffer.from(msgId, 'hex'),
        ]);
        parent = createHash('sha256').update(node).digest('hex');
        insert.run(parent, node);
      }
    })();
  } else {
    const first = 'aa'.repeat(32);
    const second = 'bb'.repeat(32);
    const root = 'cc'.repeat(32);
    const child = 'dd'.repeat(32);
    blob(second, { role: 'assistant', timestamp: 123, content: [
      { type: 'reasoning', text: 'Synthetic reasoning.' },
      { type: 'tool-call', toolName: 'Read', toolCallId: 'read-synthetic', args: { path: 'example.txt', offset: '0b11' } },
      { type: 'text', text: 'Result.' },
    ] });
    blob(first, { role: 'user', createdAt: '2026-05-22T12:00:00.000Z', providerOptions: { cursor: { requestId: 'request-1' } }, content: [
      { type: 'user_info', text: 'Hidden.' },
      { type: 'text', text: '<system_reminder>Metadata</system_reminder><user_query>First prompt</user_query>' },
    ] });
    insert.run(root, Buffer.concat([Buffer.from([1]), Buffer.from(first, 'hex')]));
    insert.run(child, Buffer.concat([Buffer.from([1, 0x0a, 0x20]), Buffer.from(root, 'hex'), Buffer.from(second, 'hex')]));
    blob('ee'.repeat(32), { role: 'tool', content: [{ type: 'tool-result', toolCallId: 'read-synthetic', toolName: 'Read', result: { success: { path: 'example.txt', content: 'Value.', totalLines: 1 } } }] });
    blob('ff'.repeat(32), { role: 'system', content: 'Ignored.' });
  }
} finally { db.close(); }
console.log(JSON.stringify(await loadImportableCursorChatMessagesBySessionId(session, project, home)));
