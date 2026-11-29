import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseSetChatOrderStateResponse } from '../../../common/chat-order-contracts.js';
import { parsePrimaryWsServerMessage } from '../../../common/ws-protocol.js';
import { commandBuild, originalBuild, startServer } from '../../parity/src/environment.js';
import scenario from '../../parity/scenarios/chat-archive.json';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const chatId = '1000000000000001';
const binary = Bun.argv[2];
assert(binary, 'Expected a native controller binary');

for (const build of [originalBuild(), commandBuild(binary)]) {
  const server = await startServer(repoRoot, build, {
    files: scenario.server.files,
    auth: 'disabled',
    environment: { GARCON_RS_CONTROLLER: 'native' },
  });
  const socket = new WebSocket(server.baseUrl.replace(/^http/, 'ws') + '/ws');
  const opened = Promise.withResolvers<void>();
  const archived = Promise.withResolvers<void>();
  const pong = Promise.withResolvers<void>();
  const readUpdated = Promise.withResolvers<string>();
  const reasons: string[] = [];
  socket.addEventListener('open', () => opened.resolve());
  socket.addEventListener('error', () => opened.reject(new Error('WebSocket open failed')));
  socket.addEventListener('message', ({ data }) => {
    const event = parsePrimaryWsServerMessage(JSON.parse(data));
    if (event?.type === 'chat-read-updated-v1' && event.chatId === chatId) {
      readUpdated.resolve(event.lastReadAt);
    } else if (event?.type === 'chat-list-refresh-requested') {
      if (event.chatId !== chatId) return;
      reasons.push(event.reason);
      archived.resolve();
    } else if (event?.type === 'ws-pong' && event.clientRequestId === 'archive-final') {
      pong.resolve();
    }
  });
  try {
    const signal = AbortSignal.timeout(5_000);
    const timedOut = new Promise<never>((_, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), { once: true });
    });
    const bounded = <T>(work: Promise<T>): Promise<T> => Promise.race([work, timedOut]);
    await bounded(opened.promise).catch((error: unknown) => {
      throw new Error(`${build.label}: archive observer did not connect`, { cause: error });
    });
    const setArchived = async (isArchived: boolean) => {
      const response = await fetch(server.baseUrl + '/api/v1/chats/archive', {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ chatId, isArchived }),
        signal,
      });
      assert.equal(response.status, 200);
      return parseSetChatOrderStateResponse(await response.json());
    };
    const settingsPath = join(server.dirs.workspaceDir, 'project-settings.json');
    assert.equal((await setArchived(true))?.changed, true);
    await bounded(archived.promise).catch((error: unknown) => {
      throw new Error(`${build.label}: archive invalidation was not received`, { cause: error });
    });
    const archivedSettings = JSON.parse(await readFile(settingsPath, 'utf8'));
    assert.deepEqual(archivedSettings.archivedChatIds, [chatId]);
    assert.deepEqual(archivedSettings.pinnedChatIds, []);
    assert.equal((await setArchived(true))?.changed, false);
    assert.equal((await setArchived(false))?.changed, true);
    assert.equal((await setArchived(false))?.changed, false);
    const toggle = await fetch(server.baseUrl + '/api/v1/chats/archive', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ chatId }),
      signal,
    });
    assert.equal(toggle.status, 200);
    assert.deepEqual(await toggle.json(), { success: true, isArchived: true });
    const read = await fetch(server.baseUrl + '/api/v1/chats/read', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ entries: [{ chatId }] }),
      signal,
    });
    assert.equal(read.status, 200);
    const lastReadAt = await bounded(readUpdated.promise);
    assert(Number.isFinite(Date.parse(lastReadAt)));
    assert.deepEqual(await read.json(), { success: true, results: [{ chatId, lastReadAt }] });
    socket.send(JSON.stringify({ type: 'ws-ping', clientRequestId: 'archive-final' }));
    await bounded(pong.promise);
    assert.deepEqual(reasons, ['archive-toggled', 'archive-toggled', 'archive-toggled']);
  } finally {
    socket.close();
    await server.stop();
  }
}
