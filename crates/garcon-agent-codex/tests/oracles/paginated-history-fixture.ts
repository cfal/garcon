import { once } from 'node:events';
import { appendFileSync, writeFileSync } from 'node:fs';
import { createConnection, type Socket } from 'node:net';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

const trace = process.env.SYNTHETIC_CODEX_TRACE!;
const mode = process.env.SYNTHETIC_CODEX_MODE;
let readerPeer: Socket | undefined;
const answer = (id: string, text: string) => ({
  turnId: 'turn', item: { type: 'agentMessage', id, text, phase: null, memoryCitation: null },
});
const page = (data: unknown[], nextCursor: string | null) => ({ data, nextCursor, backwardsCursor: null });
for await (const line of createInterface({ input: process.stdin })) {
  appendFileSync(trace, line + '\n');
  const { id, method, params } = JSON.parse(line);
  let result: unknown;
  switch (method) {
    case 'initialize':
      result = { userAgent: 'codex/0.177.4', codexHome: '/synthetic', platformFamily: 'unix', platformOs: 'linux' };
      break;
    case 'thread/items/list':
      if (mode === 'hold-page') {
        const peer = createConnection(process.env.SYNTHETIC_CODEX_READER_SOCKET!);
        readerPeer = peer;
        await once(peer, 'connect');
        peer.write('P');
        continue;
      }
      result = mode === 'repeated-cursor'
        ? page([], 'repeat')
        : params.cursor === null
          ? page([answer('first', 'First reply.')], 'second-page')
          : page(mode === 'ambiguous'
            ? [answer('unanchored', 'Unanchored reply.'), answer('last', 'Last reply.')]
            : [{ ...answer('last', 'Last reply.'), turnId: mode === 'orphan' ? 'missing-turn' : 'turn' }], null);
      break;
    case 'thread/turns/list':
      if (mode === 'missing-lineage' || mode === 'cyclic-lineage') {
        const reason = mode === 'missing-lineage' ? 'missing source rollout' : 'cycle detected';
        const error = { code: -32600, message: `invalid paginated history lineage for ${params.threadId}: ${reason}` };
        process.stdout.write(JSON.stringify({ id, error }) + '\n');
        continue;
      }
      result = page([{
        id: 'turn', items: [], itemsView: 'notLoaded', status: 'completed', error: null,
        startedAt: 1_753_056_000, completedAt: null, durationMs: null,
      }], null);
      break;
    case 'thread/fork': {
      if (mode !== 'hold-page' || params.threadId !== 'thread') {
        throw new Error('Unexpected synthetic fork');
      }
      const path = join(process.env.CODEX_HOME!, 'forked.jsonl');
      const threadId = 'forked-thread';
      writeFileSync(path, JSON.stringify({
        type: 'session_meta',
        timestamp: '2026-01-01T00:00:00Z',
        payload: { id: threadId, history_mode: 'paginated' },
      }) + '\n');
      result = { thread: { id: threadId, path }, model: params.model, serviceTier: 'default' };
      break;
    }
    case 'thread/unsubscribe':
      if (mode !== 'hold-page' || params.threadId !== 'forked-thread') {
        throw new Error('Unexpected synthetic unsubscribe');
      }
      result = {};
      break;
    default:
      if (id !== undefined) throw new Error(`Unexpected request ${method}`);
      continue;
  }
  process.stdout.write(JSON.stringify({ id, result }) + '\n');
}
if (readerPeer) {
  const peer = readerPeer;
  peer.write('E');
  await once(peer, 'data');
  await new Promise<void>((resolve) => peer.end(resolve));
  process.exit(0);
}
