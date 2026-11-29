import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parsePrimaryWsServerMessage } from '../../../common/ws-protocol.js';
import { commandBuild, originalBuild, startServer } from '../../parity/src/environment.js';
import tags from '../../parity/scenarios/chat-tags.json';
import parents from '../../parity/scenarios/chat-parent.json';

const root = fileURLToPath(new URL('../../..', import.meta.url));
const chatId = '1000000000000001';
const parentId = '1000000000000002';
const binary = Bun.argv[2];
assert(binary, 'Expected a native controller binary');

for (const build of [originalBuild(), commandBuild(binary)]) {
  const server = await startServer(root, build, {
    files: { ...tags.server.files, ...parents.server.files },
    auth: 'disabled',
    environment: { GARCON_RS_CONTROLLER: 'native' },
  });
  const socket = new WebSocket(server.baseUrl.replace(/^http/, 'ws') + '/ws');
  const opened = Promise.withResolvers<void>();
  const pong = Promise.withResolvers<void>();
  const events: string[] = [];
  let nextEvent = Promise.withResolvers<void>();
  socket.addEventListener('open', () => opened.resolve());
  socket.addEventListener('error', () => opened.reject(new Error('WebSocket open failed')));
  socket.addEventListener('message', ({ data }) => {
    const event = parsePrimaryWsServerMessage(JSON.parse(data));
    if (event?.type === 'chat-list-refresh-requested' && ['tags-updated', 'parent-updated'].includes(event.reason)) {
      events.push(`${event.reason}:${event.chatId}`);
      nextEvent.resolve();
      nextEvent = Promise.withResolvers<void>();
    } else if (event?.type === 'ws-pong' && event.clientRequestId === 'metadata-final') {
      pong.resolve();
    }
  });
  try {
    const signal = AbortSignal.timeout(8_000);
    const timeout = new Promise<never>((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), { once: true }));
    const bounded = <T>(operation: Promise<T>) => Promise.race([operation, timeout]);
    await bounded(opened.promise);
    const registryPath = join(server.dirs.workspaceDir, 'chats.json');
    const saved = async () => JSON.parse(await readFile(registryPath, 'utf8')).sessions[chatId];
    const lineage = (await saved()).lineage;
    assert.equal(lineage?.sourceChatId, '1000000000000003');
    const expected: string[] = [];
    const write = async (
      method: string, path: string, payload: Record<string, unknown>,
      status: number, event?: string, persisted?: Record<string, unknown>,
    ) => {
      const observed = nextEvent.promise;
      const response = await fetch(`${server.baseUrl}/api/v1/chats/${path}`, {
        method, headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ chatId, ...payload }), signal,
      });
      const body = await response.json();
      assert.equal(response.status, status, `${build.label}: ${method} ${path}: ${JSON.stringify(body)}`);
      if (event) {
        await bounded(observed).catch((error: unknown) => {
          throw new Error(`${build.label}: ${method} ${path} did not publish ${event}`, { cause: error });
        });
        expected.push(`${event}:${chatId}`);
        assert.deepEqual(events, expected);
        const entry = await saved();
        for (const [key, value] of Object.entries(persisted ?? {})) assert.deepEqual(entry[key], value);
        assert.deepEqual(entry.lineage, lineage);
      }
      return body;
    };
    await write('PUT', 'tags', { tags: ['todo'] }, 200, 'tags-updated', { tags: ['todo'] });
    assert.equal((await write('PUT', 'tags', { tags: ['todo'] }, 200)).changed, false);
    await write('PATCH', 'tags', { expectedTags: [], tags: ['other'] }, 409);
    await write('PATCH', 'tags', { expectedTags: ['todo'], tags: ['todo', 'triage'] }, 200,
      'tags-updated', { tags: ['todo', 'triage'] });
    await write('PATCH', 'tags/delta', { removeTags: ['triage'] }, 200, 'tags-updated', { tags: ['todo'] });
    await write('POST', 'tag-transition', {
      boardId: '11111111-1111-4111-8111-111111111111', sourceColumnId: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
      target: { kind: 'column', columnId: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc' },
      expectedCatalogRevision: 3, expectedTags: ['todo'],
    }, 200, 'tags-updated', { tags: ['done'] });
    const recovered = await fetch(`${server.baseUrl}/api/v1/chats/tags?chatId=${chatId}`, { signal });
    assert.equal(recovered.status, 200);
    assert.deepEqual(await recovered.json(), { success: true, chatId, tags: ['done'] });
    await write('PUT', 'parent', { parentChatId: parentId }, 200, 'parent-updated', { parentChatId: parentId });
    assert.equal((await write('PUT', 'parent', { parentChatId: parentId }, 200)).changed, false);
    await write('PUT', 'parent', { parentChatId: chatId }, 409);
    await write('PUT', 'parent', { parentChatId: null }, 200, 'parent-updated', { parentChatId: null });
    socket.send(JSON.stringify({ type: 'ws-ping', clientRequestId: 'metadata-final' }));
    await bounded(pong.promise);
    assert.deepEqual(events, expected);
  } finally {
    socket.close();
    await server.stop();
  }
}
