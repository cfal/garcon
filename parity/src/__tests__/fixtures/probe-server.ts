import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const statePath = join(process.argv[process.argv.indexOf('--config-dir') + 1], 'probe-state.json');
const things = new Map<string, string>(
  existsSync(statePath) ? (JSON.parse(readFileSync(statePath, 'utf8')).things as Array<[string, string]>) : [],
);
const authDisabled = process.argv.includes('--disable-auth');
const closeReload = process.argv.includes('--close-reload');
const diskWrite = process.argv.includes('--lose-disk-write') ? 'lose' : process.argv.includes('--wrong-disk-write') ? 'wrong' : 'save';
process.on('SIGTERM', () => {
  if (diskWrite === 'lose') process.exit(0);
  writeFileSync(statePath,
    JSON.stringify({ version: 1, things: diskWrite === 'save' ? [...things] : [] }), { mode: 0o600 });
  process.exit(0);
});

let workflowPending = true;
const runId = '1000000000000001';
const server = Bun.serve({
  hostname: '127.0.0.1',
  port: 0,
  async fetch(request, server) {
    const url = new URL(request.url);
    const path = url.pathname;
    if (path === '/probe-invalid-head') return new Response(null, { headers: { 'Content-Type': 'invalid' } });
    if (path === '/probe-ws' && server.upgrade(request)) return;
    if (closeReload && path === '/ws' && server.upgrade(request)) return;
    if (path === '/api/v1/auth/login') {
      if (authDisabled) {
        return Response.json({ success: false, error: 'Authentication is disabled by server configuration', errorCode: 'AUTH_CHANGE_FORBIDDEN', retryable: false }, { status: 403 });
      }
      return Response.json({ token: 'probe-session-token' });
    }
    if (path === '/api/v1/auth/status') return Response.json({ needsSetup: false, isAuthenticated: authDisabled, authDisabled });
    if (path === '/api/v1/app/settings' && process.argv.includes('--settings-error')) return new Response(null, { status: 501 });
    if (path === '/api/v1/path') {
      return new Response(process.env.PATH ?? '', { headers: { 'Content-Type': 'text/plain' } });
    }
    if (path === '/api/v1/workflows/runs') return Response.json({ run: { runId, status: 'running' } });
    if (path === '/api/v1/workflows/runs/detail') {
      if (url.searchParams.get('runId') !== runId) return Response.json({}, { status: 404 });
      const status = workflowPending ? 'running' : 'completed';
      workflowPending = false;
      return Response.json({ run: { runId, status } });
    }
    if (path === '/api/v1/environment') {
      return Response.json({ marker: process.env.PARITY_TEST_MARKER ?? null });
    }
    if (path === '/api/v1/days') {
      return Response.json({ since: url.searchParams.get('since'), today: new Date().toISOString().slice(0, 10) });
    }
    if (path === '/api/v1/large') {
      return Response.json({ baseUrl: url.origin, createdAt: new Date().toISOString(), text: 'x'.repeat(70_000) });
    }
    if (path === '/api/v1/things' && request.method === 'POST') {
      const id = crypto.randomUUID();
      const body = (await request.json()) as { name?: string };
      things.set(id, String(body.name ?? ''));
      return Response.json({ id, name: things.get(id) }, { status: 201 });
    }
    const thing = /^\/api\/v1\/things\/([^/]+)$/.exec(path);
    if (thing && request.method === 'PATCH') {
      if (!things.has(thing[1]!)) return new Response('Not found', { status: 404 });
      return Response.json({ id: thing[1], name: request.headers.get('x-name') });
    }
    if (path === '/api/v1/things' && request.method === 'GET') {
      const proof = Array.from(crypto.getRandomValues(new Uint8Array(32)), (byte) => byte.toString(16).padStart(2, '0')).join('');
      return Response.json({ items: [...things].map(([id]) => ({ id })), proof });
    }
    return new Response('Not found', { status: 404 });
  },
  websocket: {
    message(socket, data) {
      const request = JSON.parse(String(data)) as { type: string; clientRequestId?: string; chatId?: string };
      if (closeReload && request.type === 'chat-reload') {
        socket.send(JSON.stringify({ ...request, type: 'chat-reload-progress', phase: 'preparing', rows: 0 }));
        socket.close(4001, 'no reply');
        return;
      }
      if (request.type === 'terminal-detach') {
        const reply = { type: 'terminal-terminated', terminalId: 'probe', attachmentId: 'wanted' };
        socket.send(JSON.stringify({ ...reply, attachmentId: 'another-attachment' }));
        socket.send(JSON.stringify({ type: 'unrelated', attachmentId: 'wanted' }));
        socket.send(JSON.stringify(reply));
        return;
      }
      const reply = request.clientRequestId === undefined
        ? { type: 'ws-fault', error: 'probe error' }
        : { type: 'client-request-error', clientRequestId: request.clientRequestId,
          requestType: request.type, code: 'INTERNAL_ERROR', message: 'probe error', retryable: false };
      socket.send(JSON.stringify(reply));
    },
  },
});
console.log(`Started at http://127.0.0.1:${server.port}`);
