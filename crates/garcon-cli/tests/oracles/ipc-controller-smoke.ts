import assert from 'node:assert/strict';
import { access, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { webSocketProtocolsForAuth } from '../../../../contract/ws-auth.ts';
import { BoundedLog } from '../../../../integration-tests/support/bounded-log.ts';
import { fixtureAuthToken, prepareFixtureAuth } from '../../../../integration-tests/support/fixture-auth.ts';
import { pumpLines } from '../../../../integration-tests/support/garcon-process.ts';
import { startRecordingProxy } from '../../../../integration-tests/support/recording-proxy.ts';

const [controller, cli, mode] = Bun.argv.slice(2);
assert(controller && cli, 'expected controller and CLI executable paths');
assert(mode === undefined || mode === '--context-only' || mode === '--configured-origin', 'unknown smoke mode');
const root = await mkdtemp(join(await realpath(process.platform === 'win32' ? tmpdir() : '/tmp'), 'gcc-'));
const config = join(root, 'config');
const endpoint = join(config, '.ipc', 'cli.sock');
const basePath = '/mounted';
const workspace = 'context-smoke';
const publicUrl = mode === '--configured-origin' ? `https://public.test${basePath}` : undefined;
const credentials = mode === '--context-only' ? undefined : await prepareFixtureAuth(config, 'synthetic-owner');
const descriptorDecoy = credentials ? startRecordingProxy() : undefined;
const formerBearer = `garcon_local_${Buffer.alloc(32, 1).toString('base64url')}`;
const descriptorPath = join(config, 'runtime.json');
const predecessor = JSON.stringify({
  schemaVersion: 1, instanceId: 'synthetic-predecessor', workspaceDir: root,
  startedAt: '2026-01-01T00:00:00.000Z', pid: process.pid,
  baseUrl: descriptorDecoy?.url, localCapability: formerBearer,
});
const env = { ...process.env };
delete env.GARCON_PUBLIC_URL;
delete env.GARCON_DISABLE_AUTH;
const logs = new BoundedLog<string>(60);
const ready = Promise.withResolvers<string>();
const child = await startController(controller);
const streams = [
  pumpLines(child.stdout, 'stdout', () => {}, observe),
  pumpLines(child.stderr, 'stderr', () => {}, observe),
];

async function startController(executable: string) {
  try {
    if (descriptorDecoy) await writeFile(descriptorPath, predecessor, { mode: 0o600 });
    return Bun.spawn([
      executable, '--config-dir', config, '--workspace', workspace,
      '--project-base-dir', root, '--bind-address', '127.0.0.1', '--port', '0', '--base-path', basePath,
      ...(publicUrl ? ['--public-url', publicUrl] : []),
    ], { env, stdout: 'pipe', stderr: 'pipe' });
  } catch (error) {
    descriptorDecoy?.stop();
    await rm(root, { recursive: true, force: true });
    throw error;
  }
}

function observe(line: string) {
  logs.push(line);
  const match = /Started at (http:\/\/\S+)/.exec(line);
  if (match) ready.resolve(match[1]);
}

async function invoke(...args: string[]) {
  const command = Bun.spawn([cli, '--config-dir', config, '--runtime', 'controller', ...args, '--json'], {
    stdout: 'pipe', stderr: 'pipe', env,
  });
  const deadline = setTimeout(() => command.kill(), 15_000);
  try {
    const [code, stdout, stderr] = await Promise.all([
      command.exited, new Response(command.stdout).text(), new Response(command.stderr).text(),
    ]);
    return { code, stdout, stderr };
  } finally {
    clearTimeout(deadline);
  }
}

async function run(...args: string[]) {
  const { code, stdout, stderr } = await invoke(...args);
  assert.equal(code, 0, stderr);
  assert.equal(stderr, '');
  return JSON.parse(stdout);
}

async function wireRequest(target: string, extraHeaders: readonly string[] = [], body?: object) {
  const socket = createConnection(endpoint);
  const timeout = setTimeout(() => socket.destroy(new Error('timed out reading controller IPC')), 10_000);
  let received = Buffer.alloc(0);
  let generation: string | undefined;
  try {
    for await (const chunk of socket) {
      received = Buffer.concat([received, Buffer.from(chunk)]);
      if (generation !== undefined || received.length < 24) continue;
      assert.deepEqual(received.subarray(0, 8), Buffer.from('GARIPC\0\x01'));
      const hex = received.subarray(8, 24).toString('hex');
      generation = hex.replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, '$1-$2-$3-$4-$5');
      received = received.subarray(24);
      const payload = body === undefined ? '' : JSON.stringify(body);
      socket.write([
        `${body === undefined ? 'GET' : 'POST'} ${target} HTTP/1.1`,
        'Host: localhost', 'Accept: application/json', 'Connection: close',
        ...extraHeaders,
        ...(body === undefined ? [] : ['Content-Type: application/json', `Content-Length: ${Buffer.byteLength(payload)}`]),
        '', payload,
      ].join('\r\n'));
    }
    assert(generation, 'controller closed before the complete generation preface');
    const end = received.indexOf('\r\n\r\n');
    assert(end >= 0, 'controller did not send an HTTP response after the preface');
    const [statusLine, ...fields] = received.subarray(0, end).toString().split('\r\n');
    assert.match(statusLine, /^HTTP\/1\.1 \d{3} /);
    const status = Number(statusLine.split(' ')[1]);
    const headers = new Headers(fields.map(field => {
      const colon = field.indexOf(':');
      return [field.slice(0, colon), field.slice(colon + 1).trim()];
    }));
    return { generation, status, headers, body: received.subarray(end + 4).toString() };
  } finally {
    clearTimeout(timeout);
    socket.destroy();
  }
}

async function checkContext() {
  const path = '/api/v1/cli/context';
  const first = await wireRequest(path);
  assert.equal(first.status, 200);
  assert.equal(first.headers.get('content-type'), 'application/json;charset=utf-8');
  assert.equal(first.headers.get('cache-control'), 'no-store');
  const context = JSON.parse(first.body);
  assert.equal(context.role, 'controller');
  assert.equal(context.endpointGeneration, first.generation);
  assert.equal(context.defaultExecutorId, 'local');
  assert.equal(context.workspaceName, workspace);
  assert.equal(typeof context.serverInstanceId, 'string');
  assert(context.serverInstanceId);
  assert.notEqual(context.serverInstanceId, first.generation);

  const same = await wireRequest(path, [`X-Garcon-Server-Instance: ${context.serverInstanceId}`]);
  assert.equal(same.status, 200);
  assert.equal(same.generation, first.generation);
  assert.deepEqual(JSON.parse(same.body), context);

  const stale = await wireRequest(path, ['X-Garcon-Server-Instance: stale-instance']);
  assertFenceDenial(stale);
  assert.equal(stale.generation, first.generation);
  for (const [route, extra, status] of [
    [path, ['Origin: http://localhost'], 403],
    ['/api/v1/runtime', [], 404],
  ] as const) {
    const reply = await wireRequest(route, extra);
    assert.equal(reply.status, status);
    assert.equal(reply.headers.get('cache-control'), 'no-store');
    assert.equal(reply.body, '');
  }
  console.log('Controller IPC context: 24-byte v1 preface, matching JSON, no-store, matching fence 200, stale fence 409, Origin 403, old proof 404');
  return context;
}

function assertFenceDenial(reply: Awaited<ReturnType<typeof wireRequest>>) {
  assert.equal(reply.status, 409);
  assert.equal(reply.headers.get('content-type'), 'application/json;charset=utf-8');
  assert.equal(reply.headers.get('cache-control'), 'no-store');
  assert.deepEqual(JSON.parse(reply.body), {
    success: false,
    error: 'Garcon restarted; start a new CLI invocation',
    errorCode: 'CLI_CONTROLLER_CHANGED',
    retryable: false,
  });
}

function checkConnectionUrl(value: unknown, webOrigin: URL, id: string) {
  assert(typeof value === 'string' && URL.canParse(value), 'expected a connection URL');
  const connection = new URL(value);
  assert.equal(connection.protocol, webOrigin.protocol === 'https:' ? 'wss:' : 'ws:');
  assert.equal(connection.host, webOrigin.host);
  assert.equal(connection.pathname, `${basePath}/executor/${id}`);
}

async function publicUpgradeStatus(base: URL, auth: string) {
  const socket = createConnection({ host: base.hostname, port: Number(base.port) });
  const deadline = setTimeout(() => socket.destroy(new Error('public upgrade did not answer')), 5000);
  try {
    socket.write([
      `GET ${basePath}/ws HTTP/1.1`, `Host: ${base.host}`, 'Connection: Upgrade', 'Upgrade: websocket',
      'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==', 'Sec-WebSocket-Version: 13', auth, '', '',
    ].join('\r\n'));
    let head = '';
    for await (const chunk of socket) {
      head += chunk.toString();
      if (!head.includes('\r\n\r\n')) continue;
      const status = /^HTTP\/1\.1 (\d{3}) /.exec(head);
      assert(status, 'expected an HTTP upgrade response');
      return Number(status[1]);
    }
    assert.fail('public listener closed before the upgrade response');
  } finally {
    clearTimeout(deadline);
    socket.destroy();
  }
}

async function checkPublicCredentials(base: URL) {
  assert(credentials);
  assert.equal(await readFile(descriptorPath, 'utf8'), predecessor);
  const browserToken = await fixtureAuthToken(`${base.origin}${basePath}`, credentials);
  for (const [token, status] of [[formerBearer, 401], [browserToken, 200]] as const) {
    const result = await fetch(new URL(`${basePath}/api/v1/chats`, base), {
      headers: { authorization: `Bearer ${token}` }, signal: AbortSignal.timeout(5000),
    });
    assert.equal(result.status, status);
    await result.body?.cancel();
  }
  assert.equal(await publicUpgradeStatus(base, `Authorization: Bearer ${formerBearer}`), 401);
  for (const [token, status] of [[formerBearer, 401], [browserToken, 101]] as const) {
    const protocols = webSocketProtocolsForAuth(token).join(', ');
    assert.equal(await publicUpgradeStatus(base, `Sec-WebSocket-Protocol: ${protocols}`), status);
  }
  console.log('Public HTTP and WebSocket denied the predecessor bearer and accepted browser authentication');
}

async function checkApplication(base: URL, context: { serverInstanceId: string; endpointGeneration: string }) {
  assert.deepEqual((await run('chats')).chats, []);
  const fence = `X-Garcon-Server-Instance: ${context.serverInstanceId}`;
  const body = { label: 'Synthetic', direction: 'executor-connects' };
  const route = '/api/v1/executors';
  const snapshot = await run('executor', 'list');
  for (const rejected of [[], [fence, fence], ['X-Garcon-Server-Instance: stale-instance']]) {
    assertFenceDenial(await wireRequest(route, rejected, body));
  }
  assert.deepEqual(await run('executor', 'list'), snapshot);
  assert.equal((await wireRequest('/api/v1/auth/status')).status, 404);
  const webResponse = await fetch(new URL(`${basePath}/api/v1/chats`, base), {
    headers: {
      'x-garcon-server-instance': context.serverInstanceId,
      'x-garcon-endpoint-generation': context.endpointGeneration,
    },
    signal: AbortSignal.timeout(5000),
  });
  assert.equal(webResponse.status, 401);
  await webResponse.body?.cancel();
  console.log('Controller IPC: native CLI completed chats; missing, duplicate and stale fences made no executor changes; no public authority from IPC headers');

  const webOrigin = publicUrl ? new URL(publicUrl) : base;
  const { id } = await run('executor', 'create', '--label', 'Synthetic CLI', '--direction', 'executor-connects');
  assert.equal(typeof id, 'string');
  checkConnectionUrl((await run('executor', 'connection', id)).connectionUrl, webOrigin, id);
  await run('executor', 'delete', id);

  const forwarded = [
    fence, 'X-Forwarded-Host: unrelated.test', 'X-Forwarded-Proto: https',
    'Forwarded: host=unrelated.test;proto=https',
  ];
  const created = await wireRequest(route, forwarded, body);
  assert.equal(created.status, 200);
  const { id: rawId, connectionUrl } = JSON.parse(created.body);
  assert.equal(typeof rawId, 'string');
  checkConnectionUrl(connectionUrl, webOrigin, rawId);
  const revealed = await wireRequest(`${route}/${rawId}/connection`, forwarded);
  assert.equal(revealed.status, 200);
  checkConnectionUrl(JSON.parse(revealed.body).connectionUrl, webOrigin, rawId);
  await run('executor', 'delete', rawId);
  console.log(`Controller IPC: create and reveal used ${webOrigin.origin}${basePath}, ignoring IPC Host and forwarding headers`);
}

const deadline = setTimeout(() => ready.reject(new Error('controller did not report readiness')), 30_000);
let completed = false;
try {
  const base = new URL(await Promise.race([
    ready.promise,
    child.exited.then(code => { throw new Error(`controller exited before readiness (${code})`); }),
  ]));
  clearTimeout(deadline);
  await access(endpoint);
  const context = await checkContext();
  if (mode === '--context-only') {
    const result = await invoke('chats');
    assert.equal(result.code, 3, result.stderr);
    assert.equal(result.stdout, '');
    assert.equal(result.stderr.trim(), 'chat discovery: Garcon server returned HTTP 404 (HTTP 404)');
    console.log('Controller IPC: native CLI accepted context and reached the expected unwired chats route (404)');
  } else {
    await checkApplication(base, context);
    await checkPublicCredentials(base);
  }
  completed = true;
} catch (error) {
  console.error(logs.values().join('\n'));
  throw error;
} finally {
  clearTimeout(deadline);
  child.kill('SIGTERM');
  const stopDeadline = setTimeout(() => child.kill('SIGKILL'), 15_000);
  try {
    const code = await child.exited;
    await Promise.all(streams);
    if (completed) {
      assert.equal(code, 0);
      await assert.rejects(access(endpoint), { code: 'ENOENT' });
      if (descriptorDecoy) {
        assert.equal(await readFile(descriptorPath, 'utf8'), predecessor);
        assert.equal(descriptorDecoy.connections(), 0, 'the legacy descriptor endpoint was contacted');
        const probe = await fetch(descriptorDecoy.url, { proxy: false, signal: AbortSignal.timeout(5000) });
        assert.equal(probe.status, 502);
        await probe.body?.cancel();
        assert.equal(descriptorDecoy.connections(), 1, 'the live decoy must count a real TCP connection');
        console.log('Predecessor descriptor: zero TCP connections; one deliberate positive-control connection');
      }
      console.log('Controller IPC: clean process shutdown removed its socket');
    }
  } finally {
    descriptorDecoy?.stop();
    clearTimeout(stopDeadline);
    await rm(root, { recursive: true, force: true });
  }
}
