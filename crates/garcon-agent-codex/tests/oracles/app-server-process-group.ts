import { once } from 'node:events';
import { createConnection } from 'node:net';
import { createInterface } from 'node:readline';

const socket = process.env.SYNTHETIC_GROUP_SOCKET!;
const role = process.argv[2];
if (role === 'member' || role === 'detached') {
  const peer = createConnection(socket);
  await once(peer, 'connect');
  peer.write(role === 'member' ? 'G' : 'D');
  peer.on('data', (data) => peer.write(data));
  console.log('ready');
} else {
  const mode = process.env.SYNTHETIC_EXIT_MODE;
  if (mode === 'term') process.on('SIGTERM', () => process.exit(8));
  const children = [];
  for (const role of mode === 'eof' ? ['member', 'detached'] : ['member']) {
    const child = Bun.spawn([process.execPath, import.meta.path, role], {
      stdin: 'ignore', stdout: 'pipe', stderr: 'inherit', detached: role === 'detached',
    });
    children.push(child);
    const ready = child.stdout.getReader();
    const { value } = await ready.read();
    if (!value) throw new Error(`Synthetic ${role} did not connect`);
    ready.releaseLock();
  }
  for await (const line of createInterface({ input: process.stdin })) {
    if (mode === 'failed') process.exit(9);
    if (mode === 'rejected' || mode === 'active' || mode === 'other' || mode === 'incompatible') {
      const { id, method } = JSON.parse(line) as { id?: number; method: string };
      if (method === 'initialize') {
        const userAgent = mode === 'incompatible' ? 'codex/0.1.0' : 'codex/0.177.1';
        console.log(JSON.stringify({ id, result: { userAgent } }));
      } else if (method === 'thread/start') {
        if (mode === 'rejected') {
          console.log(JSON.stringify({ id, error: { code: -32602, message: 'invalid synthetic configuration' } }));
        } else {
          const thread = mode === 'other'
            ? { id: 'unrelated-thread', path: process.env.SYNTHETIC_NATIVE_PATH }
            : { id: 'synthetic-thread' };
          console.log(JSON.stringify({ id, result: { thread } }));
        }
      } else if (mode === 'other' && method === 'turn/start') {
        console.log(JSON.stringify({ id, result: { turn: { id: 'synthetic-turn' } } }));
      } else if (method === 'thread/list') {
        console.log(JSON.stringify({ id, result: { data: [], nextCursor: null } }));
      } else if (method === 'skills/list') {
        console.log(JSON.stringify({ id, result: { data: [] } }));
      }
    }
  }
  if (mode === 'term') await Promise.all(children.map(child => child.exited));
  process.exit(7);
}
