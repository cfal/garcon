import assert from 'node:assert/strict';
import { once } from 'node:events';
import { chmod, mkdir, mkdtemp, realpath, rename, rm } from 'node:fs/promises';
import { createServer, type Socket } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

const binary = process.argv[2];
assert(binary, 'expected the native CLI binary');
assert(process.platform !== 'win32', 'this fixture uses Unix sockets');

type Role = 'controller' | 'executor';
const generation = '11111111-1111-4111-8111-111111111111';
const replacement = '22222222-2222-4222-8222-222222222222';
const controller = 'synthetic-controller';

function preface(id: string) {
  return Buffer.concat([Buffer.from('GARIPC\0\x01'), Buffer.from(id.replaceAll('-', ''), 'hex')]);
}

function locator(root: string, role: Role) {
  return join(role === 'controller' ? root : join(root, 'executor'), '.ipc', 'cli.sock');
}

async function fixture(root: string, role: Role, options: {
  preface?: (connection: number) => string | null;
  context?: { role?: Role; endpointGeneration?: string };
  commandStatus?: number;
  loseCommandReply?: boolean;
} = {}) {
  const path = locator(root, role);
  await mkdir(dirname(path), { mode: 0o700, recursive: true });
  const requests: { line: string; headers: Headers }[] = [];
  const incomingBytes: number[] = [];
  const sockets = new Set<Socket>();
  const listener = createServer(socket => {
    const index = incomingBytes.push(0) - 1;
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => {}); // The client may cancel or refuse this stream.
    const id = options.preface ? options.preface(index) : generation;
    let head = Buffer.alloc(0);
    socket.on('data', chunk => {
      const bytes = typeof chunk === 'string' ? Buffer.from(chunk) : chunk;
      incomingBytes[index] += bytes.length;
      head = Buffer.concat([head, bytes]);
      const end = head.indexOf('\r\n\r\n');
      if (end < 0) return;
      const [line, ...lines] = head.subarray(0, end).toString().split('\r\n');
      const headers = new Headers(lines.map(header => {
        const colon = header.indexOf(':');
        return [header.slice(0, colon), header.slice(colon + 1).trim()];
      }));
      requests.push({ line, headers });
      const bootstrap = line === 'GET /api/v1/cli/context HTTP/1.1';
      if (!bootstrap && options.loseCommandReply) {
        socket.destroy();
        return;
      }
      const status = bootstrap ? 200 : options.commandStatus ?? 200;
      const body = JSON.stringify(bootstrap ? {
        role,
        endpointGeneration: id,
        serverInstanceId: controller,
        defaultExecutorId: 'local',
        workspaceName: 'Synthetic',
        ...options.context,
      } : status === 409 ? {
        errorCode: 'CLI_CONTROLLER_CHANGED', error: 'The controller changed', retryable: false,
      } : { sessions: [], total: 0, lastSelectedChatId: null });
      socket.end(`HTTP/1.1 ${status} Fixture\r\nContent-Length: ${Buffer.byteLength(body)}\r\nConnection: close\r\n\r\n${body}`);
    });
    if (id !== null) socket.write(preface(id));
  });
  const listening = once(listener, 'listening');
  listener.listen(path);
  await listening;
  await chmod(path, 0o600);
  return {
    path, requests, incomingBytes,
    async close() {
      for (const socket of sockets) socket.destroy();
      await new Promise<void>((resolve, reject) => listener.close(error => error ? reject(error) : resolve()));
    },
  };
}

async function withRoot(run: (root: string, use: (endpoint: Awaited<ReturnType<typeof fixture>>) => void) => Promise<void>) {
  const root = await mkdtemp(join(await realpath(tmpdir()), 'gci-'));
  const endpoints: Awaited<ReturnType<typeof fixture>>[] = [];
  try {
    await run(root, endpoint => void endpoints.push(endpoint));
  } finally {
    await Promise.all(endpoints.map(endpoint => endpoint.close()));
    await rm(root, { recursive: true, force: true });
  }
}

async function runCli(root: string, role: Role | 'auto', args = ['chats', '--json']) {
  const child = Bun.spawn([binary, '--config-dir', root, '--runtime', role, ...args], {
    stdout: 'pipe', stderr: 'pipe',
  });
  const deadline = setTimeout(() => child.kill(), 15_000);
  try {
    const [code, stdout, stderr] = await Promise.all([
      child.exited, new Response(child.stdout).text(), new Response(child.stderr).text(),
    ]);
    return { code, stdout, stderr };
  } finally {
    clearTimeout(deadline);
  }
}

function fails(result: Awaited<ReturnType<typeof runCli>>, diagnostic: RegExp, code = 3) {
  assert.equal(result.code, code, result.stderr);
  assert.equal(result.stdout, '');
  assert.match(result.stderr, diagnostic);
}

await withRoot(async (root, use) => {
  fails(await runCli(root, 'auto'), /no controller or executor CLI endpoint/);
  fails(await runCli(root, 'executor'), /executor runtime.*endpoint is absent/);
  const endpoint = await fixture(root, 'controller');
  use(endpoint);
  const success = await runCli(root, 'auto');
  assert.equal(success.code, 0, success.stderr);
  assert.equal(success.stderr, '');
  JSON.parse(success.stdout);
  assert.deepEqual(endpoint.requests.map(({ line }) => line), [
    'GET /api/v1/cli/context HTTP/1.1', 'GET /api/v1/chats HTTP/1.1',
  ]);
  assert.equal(endpoint.requests[0].headers.get('x-garcon-server-instance'), null);
  assert.equal(endpoint.requests[1].headers.get('x-garcon-server-instance'), controller);
  assert(endpoint.requests.every(({ headers }) => !headers.has('authorization')));

  for (const args of [
    ['--server', 'http://127.0.0.1:1', 'chats', '--json'],
    ['chats', '--json', '--server=http://127.0.0.1:1'],
    ['--runtime-origin', 'http://127.0.0.1:1', 'chats', '--json'],
  ]) fails(await runCli(root, 'controller', args), /unknown option.*--(?:server|runtime-origin)/i, 2);
  assert.equal(endpoint.requests.length, 2);
});

await withRoot(async (root, use) => {
  const padding = 103 - Buffer.byteLength(locator(root, 'controller')) - 1;
  assert(padding > 0, 'temporary directory must leave space for the socket boundary fixture');
  const config = join(root, 'x'.repeat(padding));
  assert.equal(Buffer.byteLength(locator(config, 'controller')), 103);
  const endpoint = await fixture(config, 'controller');
  use(endpoint);
  const result = await runCli(config, 'auto');
  assert.equal(result.code, 0, result.stderr);
  assert.equal(endpoint.requests.length, 2);
  fails(await runCli(config, 'executor'), /limit is 103.*shorter config root/);
  assert.equal(endpoint.requests.length, 2);
});

await withRoot(async (root, use) => {
  const a = await fixture(root, 'controller');
  use(a);
  const b = await fixture(root, 'executor', { preface: () => null });
  use(b);
  fails(await runCli(root, 'auto'), /both controller and executor endpoints are present/);
  assert.deepEqual(a.incomingBytes, []);
  assert.deepEqual(b.incomingBytes, []);
  fails(await runCli(root, 'executor'), /executor runtime.*endpoint is busy/);
  assert.deepEqual(b.incomingBytes, [0]);
  assert.deepEqual(a.incomingBytes, []);
  await chmod(b.path, 0o666);
  fails(await runCli(root, 'executor'), /access to the CLI endpoint was denied/);
  fails(await runCli(root, 'auto'), /access to the CLI endpoint was denied/);
  assert.deepEqual(a.incomingBytes, []);
});

await withRoot(async (root, use) => {
  const a = await fixture(root, 'controller');
  use(a);
  const b = await fixture(root, 'executor');
  const held = b.path + '.held';
  await rename(b.path, held);
  try {
    await b.close();
  } finally {
    await rename(held, b.path);
  }
  fails(await runCli(root, 'auto'), /both controller and executor endpoints are present/);
  fails(await runCli(root, 'executor'), /executor runtime.*socket is stale/);
  assert.deepEqual(a.incomingBytes, []);
});

for (const context of [{ role: 'executor' as const }, { endpointGeneration: replacement }]) {
  await withRoot(async (root, use) => {
    const endpoint = await fixture(root, 'controller', { context });
    use(endpoint);
    fails(await runCli(root, 'controller'), /CLI context does not match/);
    assert.equal(endpoint.requests.length, 1);
  });
}

for (const command of [['chats', '--json'], ['transcript-search', 'rebuild', '--json']]) {
  await withRoot(async (root, use) => {
    const endpoint = await fixture(root, 'controller', {
      preface: connection => connection === 0 ? generation : replacement,
    });
    use(endpoint);
    const sibling = await fixture(root, 'executor');
    use(sibling);
    fails(await runCli(root, 'controller', command), /endpoint restarted.*request not sent/);
    assert.equal(endpoint.requests.length, 1);
    assert.equal(endpoint.incomingBytes.length, 2);
    assert.equal(endpoint.incomingBytes[1], 0);
    assert.deepEqual(sibling.incomingBytes, []);
  });
}

await withRoot(async (root, use) => {
  const endpoint = await fixture(root, 'executor', { commandStatus: 409 });
  use(endpoint);
  fails(await runCli(root, 'executor'), /CLI_CONTROLLER_CHANGED/);
  assert.equal(endpoint.requests.length, 2);
  assert.equal(endpoint.requests[1].headers.get('x-garcon-server-instance'), controller);
});

await withRoot(async (root, use) => {
  const endpoint = await fixture(root, 'controller', { loseCommandReply: true });
  use(endpoint);
  fails(await runCli(root, 'controller', ['transcript-search', 'rebuild', '--json']), /mutation outcome is unknown/);
  assert.equal(endpoint.requests.length, 2);
  assert.equal(endpoint.requests[1].headers.get('x-garcon-server-instance'), controller);
});

console.log('CLI IPC: role selection, diagnostics, one context, both fences, and zero HTTP bytes to a replacement');
