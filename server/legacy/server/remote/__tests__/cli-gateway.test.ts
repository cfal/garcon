import { afterEach, expect, spyOn, test } from 'bun:test';
import { AgentIntegrationError } from '@garcon/server-agent-interface';
import { chmod, mkdir, mkdtemp, rm, stat, readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { request as httpRequest, ServerResponse, type ClientRequest } from 'node:http';
import { once } from 'node:events';
import { discoverRuntime } from '../../../cli/discovery.js';
import { GarconClient } from '../../../cli/garcon-client.js';
import { ControllerCliDispatcher } from '../../controller/executors/cli-dispatcher.js';
import { startCliGateway } from '../server/cli-gateway.js';
import { cliPair, CLI_EXECUTOR_ID } from './cli-fixture.js';
import { DomainError } from '../../common/domain-error.js';
import { parseJsonBody } from '../../common/http-body.js';
import type { RouteMap } from '../../controller/lib/http-route-types.js';
import { jsonErrorFromUnknown } from '../../common/http-error.js';
import { createChatParentRoutes } from '../../controller/routes/chat-parent.js';
import { commandHttpError } from '../../controller/lib/command-http-error.js';
import { CLI_ENVELOPE_BYTES, cliRequestBytes, cliRoute } from '../transport/cli-protocol.js';
import { parseAgentRunCommandRequest, parseSteerCommandRequest } from '../../../../../common/chat-command-contracts.js';
import { asyncQuestionReplyText } from '../../../../../common/async-user-questions.js';
import {
  ASK_USER_QUESTION_TEXT_MAX_BYTES,
  normalizeAskUserQuestionDecisionResponse,
} from '../../../../../common/ask-user-question-response.js';

const cleanups: (() => Promise<unknown> | void)[] = [];
afterEach(async () => { for (const cleanup of cleanups.splice(0).reverse()) await cleanup(); });

async function fixture(routes: RouteMap = {}, workspaceName: string | null = 'workspace') {
  const root = await mkdtemp(join(homedir(), 'cli-gateway-test-'));
  cleanups.push(() => rm(root, { recursive: true, force: true }));
  let allowed = true;
  let live: ReturnType<typeof cliPair> | null = null;
  const replace = (serverInstanceId: string) => {
    live?.close();
    live = cliPair(new ControllerCliDispatcher({ routes, serverInstanceId, workspaceName, isShuttingDown: () => false }),
      () => { if (!allowed) throw new DomainError('CLI_ACCESS_DENIED', 'Disabled', 403); });
    cleanups.push(() => live?.close());
  };
  replace('controller');
  const dataDir = join(root, 'executor');
  const gateway = await startCliGateway({ dataDir, currentConnection: () => live?.connection ?? null });
  cleanups.push(() => gateway.dispose());
  const discover = () => discoverRuntime({ configDir: root, runtime: 'executor' });
  const call = (path: string, init: RequestInit = {}) => fetch(`${gateway.descriptor.baseUrl}${path}`, {
    ...init, headers: { Authorization: `Bearer ${gateway.descriptor.localCapability}`, 'X-Garcon-Server-Instance': 'controller', ...init.headers },
  });
  return { root, dataDir, gateway, discover, call, replace, deny() { allowed = false; }, disconnect() { live?.close(); live = null; } };
}

test('an allowlisted operation with no mounted handler returns a retryable service error', async () => {
  const f = await fixture();
  const response = await f.call('/api/v1/chats');
  expect(response.status).toBe(503);
  expect(response.headers.get('Content-Type')).toBe('application/json;charset=utf-8');
  expect(response.headers.get('Cache-Control')).toBe('no-store');
  expect(response.headers.get('Connection')).toBe('close');
  expect(response.headers.get('Retry-After')).toBeNull();
  expect(await response.json()).toEqual({
    success: false, error: 'Controller CLI services are not initialized',
    errorCode: 'CLI_CONTROLLER_UNAVAILABLE', retryable: true,
  });
});

test.each([
  ['INVALID_SETTINGS', 422, false],
  ['SESSION_BUSY', 409, true],
  ['UNAVAILABLE', 503, true],
  ['TIMEOUT', 504, true],
  ['TIMEOUT', 504, false],
] as const)('forwards provider %s errors without losing retryability (%s, %s)', async (code, status, retryable) => {
  const message = 'Synthetic speed selection failure';
  let calls = 0;
  const f = await fixture({ '/api/v1/chats/run': { POST: () => {
    calls++;
    return commandHttpError(new AgentIntegrationError(code, message, retryable));
  } } });
  const response = await f.call('/api/v1/chats/run', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}',
  });
  expect(response.status).toBe(status);
  expect(await response.json()).toEqual({ success: false, errorCode: code, error: message, retryable });
  expect(calls).toBe(1);
});

test.each(['working', 'complete', 'error', 'pending-user-action', null] as const)(
  'preserves activity status %s in list and snapshot responses', async (activityStatus) => {
    const list = { sessions: [{ id: '1000000000000001', activityStatus }] };
    const snapshot = { chat: { id: '1000000000000001', activityStatus } };
    const f = await fixture({
      '/api/v1/chats': { GET: () => Response.json(list) },
      '/api/v1/chats/snapshot': { GET: () => Response.json(snapshot) },
    });
    expect(await (await f.call('/api/v1/chats')).json()).toEqual(list);
    expect(await (await f.call('/api/v1/chats/snapshot?chatId=1000000000000001&limit=0')).json()).toEqual(snapshot);
  },
);

test('private role descriptors prove a live endpoint and never expose the controller capability or directory', async () => {
  const f = await fixture({}, null);
  const connection = await f.discover();
  expect(connection).toMatchObject({ instanceId: 'controller', endpointInstanceId: f.gateway.descriptor.instanceId,
    defaultExecutorId: CLI_EXECUTOR_ID, workspaceName: null, workspaceDir: null });
  expect(f.gateway.descriptor.baseUrl).toMatch(/^http:\/\/127\.0\.0\.1:/);
  expect(JSON.parse(await readFile(f.gateway.runtimeFile, 'utf8'))).not.toHaveProperty('workspaceDir');
  if (process.platform !== 'win32') {
    expect((await stat(f.gateway.runtimeFile)).mode & 0o777).toBe(0o600);
    expect((await stat(f.dataDir)).mode & 0o777).toBe(0o700);
  }
  const secondRoot = join(f.root, 'second');
  const second = await startCliGateway({ dataDir: join(secondRoot, 'executor'), currentConnection: () => null });
  try {
    expect(second.runtimeFile).not.toBe(f.gateway.runtimeFile);
    expect(second.descriptor.localCapability).not.toBe(f.gateway.descriptor.localCapability);
    await expect(f.discover()).resolves.toMatchObject({ instanceId: 'controller' });
    await expect(discoverRuntime({ configDir: secondRoot, runtime: 'executor' })).rejects.toThrow('context unavailable');
  } finally { await second.dispose(); }
  await expect(stat(second.runtimeFile)).rejects.toMatchObject({ code: 'ENOENT' });
  await expect(f.discover()).resolves.toMatchObject({ instanceId: 'controller' });
  await f.gateway.dispose();
  await expect(stat(f.gateway.runtimeFile)).rejects.toMatchObject({ code: 'ENOENT' });
});

test('forwards the parent setter unchanged and preserves permission and controller fences', async () => {
  const requests: unknown[] = [];
  const chatId = '1783725900000200';
  const parentChatId = '1783725900000201';
  const f = await fixture(createChatParentRoutes({ set: async (input) => {
    requests.push(input);
    return { success: true, chatId: input.chatId, parentChatId: input.parentChatId, changed: true };
  } }));
  const client = new GarconClient(await f.discover());
  await expect(client.setChatParent({ chatId, parentChatId })).resolves.toMatchObject({ parentChatId });
  expect(requests).toEqual([{ chatId, parentChatId }]);
  f.deny();
  await expect(client.setChatParent({ chatId, parentChatId: null })).rejects.toMatchObject({ errorCode: 'CLI_ACCESS_DENIED' });
  expect(requests).toHaveLength(1);
  f.replace('replacement');
  await expect(client.setChatParent({ chatId, parentChatId: null })).rejects.toThrow();
  expect(requests).toHaveLength(1);
});

test('preserves transcript overload responses through the executor gateway', async () => {
  const overload = () => jsonErrorFromUnknown(new DomainError('TRANSCRIPT_WORK_BUSY', 'Transcript capacity is full', 503, true));
  const f = await fixture({ '/api/v1/chats/export': { GET: overload } });
  const response = await f.call('/api/v1/chats/export?chatId=1234567890123456&format=xml');
  expect(response.status).toBe(503);
  expect(await response.json()).toEqual(await overload().json());
});

test('forwards correlated question replies unchanged through both existing input routes', async () => {
  const source = { chatId: '1000000000000001', transcriptViewId: 'view-1', ordinal: 3 };
  const questionReply = { questionId: 'question-1', question: 'Which environment?', answer: '  Staging  ', source };
  const common = { chatId: source.chatId, transcriptViewId: source.transcriptViewId,
    expectedAgentId: 'codex', expectedAgentOwnershipEpoch: 'owner-1',
    clientRequestId: 'request-1', clientMessageId: 'message-1', questionReply };
  const f = await fixture({
    '/api/v1/chats/run': { POST: async request => Response.json(parseAgentRunCommandRequest(await parseJsonBody(request))) },
    '/api/v1/chats/steer': { POST: async request => Response.json(parseSteerCommandRequest(await parseJsonBody(request))) },
  });
  for (const [route, body] of [
    ['run', { ...common, command: asyncQuestionReplyText(questionReply) }],
    ['steer', { ...common, content: asyncQuestionReplyText(questionReply), whenTurnUnavailable: 'reject' }],
  ] as const) {
    const response = await f.call(`/api/v1/chats/${route}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject(body);
  }
});

test('existing shared-readable directories retain their modes while runtime files stay private', async () => {
  const root = await mkdtemp(join(homedir(), 'cli-gateway-modes-'));
  cleanups.push(() => rm(root, { recursive: true, force: true }));
  const dataDir = join(root, 'executor');
  await mkdir(dataDir);
  if (process.platform !== 'win32') await chmod(dataDir, 0o775);
  const gateway = await startCliGateway({ dataDir, currentConnection: () => null });
  cleanups.push(() => gateway.dispose());
  expect(gateway.runtimeFile).toBe(join(dataDir, 'runtime.json'));
  if (process.platform !== 'win32') {
    expect((await stat(dataDir)).mode & 0o777).toBe(0o775);
    expect((await stat(gateway.runtimeFile)).mode & 0o777).toBe(0o600);
  }
});

test('old gateway cleanup cannot remove a replacement runtime file', async () => {
  const f = await fixture();
  const replacement = await startCliGateway({ dataDir: f.dataDir, currentConnection: () => null });
  cleanups.push(() => replacement.dispose());
  await f.gateway.dispose();
  expect(JSON.parse(await readFile(replacement.runtimeFile, 'utf8')).instanceId).toBe(replacement.descriptor.instanceId);
});

test('gateway authentication, grant, method allowlist, generation and JSON fences precede raw handler dispatch', async () => {
  let calls = 0;
  const f = await fixture({ '/api/v1/chats/run': { POST: async (req) => { calls++; return Response.json(await parseJsonBody(req), { status: 201 }); } } });
  const path = '/api/v1/chats/run';
  expect((await f.call(path, { method: 'POST', headers: { Authorization: 'Bearer invalid' } })).status).toBe(403);
  expect((await f.call(path, { method: 'POST', headers: { Origin: 'http://browser.invalid' } })).status).toBe(403);
  expect((await f.call('/api/v1/api-providers')).status).toBe(403);
  expect((await f.call(path, { method: 'POST', headers: { 'X-Garcon-Server-Instance': 'old' } })).status).toBe(409);
  expect((await f.call(path, { method: 'POST', body: '{', headers: { 'Content-Type': 'application/json' } })).status).toBe(400);
  expect((await f.call(path, { method: 'POST', body: '{}', headers: { 'Content-Type': 'text/plain' } })).status).toBe(415);
  expect(calls).toBe(0);
  const response = await f.call(path, { method: 'POST', body: '{"command":"Synthetic"}', headers: { 'Content-Type': 'application/json' } });
  expect(response.status).toBe(201);
  expect(await response.json()).toEqual({ command: 'Synthetic' });
  expect(response.headers.get('Cache-Control')).toBe('no-store');
  expect(response.headers.get('Access-Control-Allow-Origin')).toBeNull();
  f.deny();
  await expect(f.discover()).rejects.toThrow('HTTP 403');
  expect((await f.call(path, { method: 'POST' })).status).toBe(403);
  expect(calls).toBe(1);
});

test('controller restart behind a surviving gateway fences old invocations and allows fresh discovery', async () => {
  const f = await fixture({ '/api/v1/chats': { GET: () => Response.json([]) } });
  const client = new GarconClient(await f.discover());
  f.replace('replacement');
  expect(await client.verifyRuntime()).toBe(false);
  expect((await f.call('/api/v1/chats')).status).toBe(409);
  expect((await f.discover()).instanceId).toBe('replacement');
});

test('disconnect after dispatch returns uncertainty and never queues or replays a mutation', async () => {
  const entered = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  let calls = 0;
  const f = await fixture({ '/api/v1/chats/run': { POST: async () => {
    calls++; entered.resolve(); await release.promise; return Response.json({ ok: true });
  } } });
  const pending = f.call('/api/v1/chats/run', { method: 'POST' });
  await entered.promise;
  f.disconnect();
  expect(await (await pending).json()).toMatchObject({ errorCode: 'CLI_OUTCOME_UNKNOWN' });
  expect(await (await f.call('/api/v1/chats/run', { method: 'POST' })).json()).toMatchObject({ errorCode: 'CLI_CONTROLLER_UNAVAILABLE' });
  f.replace('controller');
  release.resolve();
  expect(calls).toBe(1);
  expect((await f.discover()).instanceId).toBe('controller');
});

test('encoded request limits are rejected before effects and raw exceptions stay opaque', async () => {
  let calls = 0;
  const f = await fixture({ '/api/v1/chats/run': { POST: () => { calls++; throw new Error('private filesystem secret'); } } });
  const oversized = await f.call('/api/v1/chats/run', { method: 'POST', body: JSON.stringify({ command: 'x'.repeat(1024 * 1024) }), headers: { 'Content-Type': 'application/json' } });
  expect(oversized.status).toBe(413);
  expect(await oversized.json()).toMatchObject({ errorCode: 'CLI_REQUEST_TOO_LARGE' });
  expect(calls).toBe(0);
  const failure = await f.call('/api/v1/chats/run', { method: 'POST' });
  expect(failure.status).toBe(500);
  expect(await failure.json()).toMatchObject({ error: 'Internal server error' });
});

test('question answers respect gateway envelope overhead and smaller notes pass through unchanged', async () => {
  const received: unknown[] = [];
  const f = await fixture({ '/api/v1/chats/permissions/decision': { POST: async (request) => {
    received.push(await parseJsonBody(request));
    return Response.json({ success: true });
  } } });
  const response = {
    type: 'ask-user-question-response', outcome: 'answered',
    answers: Array.from({ length: 4 }, (_, index) => ({
      questionId: `question-${index}`, selectedOptionIds: ['preset'],
      text: index < 3 ? 'x'.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES) : '',
    })),
  };
  const body = {
    chatId: '1234567890123456', clientRequestId: 'question-answer',
    permissionOccurrenceId: 'question-occurrence', allow: true, alwaysAllow: false,
    control: {
      serverInstanceId: 'controller', chatId: '1234567890123456',
      runId: 'run-1', permissionOccurrenceId: 'question-occurrence',
    },
    response,
  };
  const limit = cliRequestBytes('primary');
  response.answers[3].text = 'x'.repeat(limit - 1 - Buffer.byteLength(JSON.stringify(body)));
  const envelope = {
    expectedServerInstanceId: 'controller',
    http: { ...cliRoute('POST', '/api/v1/chats/permissions/decision'), query: [], body },
  };
  expect(normalizeAskUserQuestionDecisionResponse(response)).toEqual(response);
  expect(Buffer.byteLength(JSON.stringify(body))).toBe(limit - 1);
  expect(Buffer.byteLength(JSON.stringify(envelope)) + CLI_ENVELOPE_BYTES).toBeGreaterThan(limit);
  const send = () => f.call('/api/v1/chats/permissions/decision', {
    method: 'POST', body: JSON.stringify(body), headers: { 'Content-Type': 'application/json' },
  });
  const oversized = await send();
  expect(oversized.status).toBe(413);
  expect(await oversized.json()).toMatchObject({ errorCode: 'CLI_REQUEST_TOO_LARGE' });
  expect(received).toEqual([]);

  response.answers[3].text = '  Smaller note\nPreserve whitespace.  ';
  expect((await send()).status).toBe(200);
  expect(received).toEqual([body]);
});

test('HTTP cancellation reaches raw handlers without releasing unsettled controller work', async () => {
  const entered = Promise.withResolvers<void>();
  const cancelled = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  const f = await fixture({ '/api/v1/chats/fork': { POST: async (request) => {
    request.signal.addEventListener('abort', () => cancelled.resolve(), { once: true });
    entered.resolve(); await release.promise; return Response.json({ ok: true });
  } } });
  const abort = new AbortController();
  const pending = f.call('/api/v1/chats/fork', { method: 'POST', signal: abort.signal });
  const rejected = Promise.allSettled([pending]);
  try {
    await entered.promise;
    abort.abort();
    expect(await rejected).toMatchObject([{ status: 'rejected' }]);
    await cancelled.promise;
  } finally { release.resolve(); }
});

test('slow HTTP readers consume the response budget until their sockets close', async () => {
  const f = await fixture({ '/api/v1/chats': { GET: () => Response.json({ data: 'x'.repeat(96 * 1024) }) } });
  const pending: Promise<ArrayBuffer>[] = [];
  const blocked: { response: ServerResponse; args: Parameters<ServerResponse['write']> }[] = [];
  let entered = Promise.withResolvers<void>();
  const originalWrite = ServerResponse.prototype.write;
  // Holds the drain boundary explicitly; loopback kernel buffers can absorb an entire reply.
  const write = spyOn(ServerResponse.prototype, 'write').mockImplementation(function (this: ServerResponse, ...args) {
    if (Buffer.isBuffer(args[0]) && args[0].byteLength > 32 * 1024) {
      blocked.push({ response: this, args });
      entered.resolve();
      return false;
    }
    return originalWrite.apply(this, args);
  });
  try {
    for (let i = 0; i < 12; i++) {
      entered = Promise.withResolvers<void>();
      pending.push(f.call('/api/v1/chats').then((response) => response.arrayBuffer()));
      await entered.promise;
    }
    const rejected = await f.call('/api/v1/chats');
    expect(rejected.status).toBe(503);
    expect(await rejected.json()).toMatchObject({ errorCode: 'CLI_SERVICE_BUSY' });
    expect(rejected.headers.get('Retry-After')).toBe('1');
    expect((await f.call('/api/v1/cli/context')).status).toBe(200);
  } finally {
    write.mockRestore();
    for (const { response, args } of blocked) {
      originalWrite.apply(response, args);
      response.emit('drain');
    }
    await Promise.all(pending);
  }
  expect((await f.call('/api/v1/chats')).status).toBe(200);
}, 15_000);

test('slow authenticated bulk uploads cannot consume primary HTTP slots', async () => {
  let mutations = 0;
  const f = await fixture({
    '/api/v1/chats/run': { POST: () => { mutations++; return Response.json({ ok: true }); } },
    '/api/v1/chats/stop': { POST: () => Response.json({ stopped: true }) },
    '/api/v1/chats/turn-receipt': { GET: () => Response.json({ status: 'running' }) },
  });
  const uploads: ClientRequest[] = [];
  try {
    for (let index = 0; index < 12; index++) {
      const upload = httpRequest(`${f.gateway.descriptor.baseUrl}/api/v1/chats/run`, { method: 'POST', headers: {
        Authorization: `Bearer ${f.gateway.descriptor.localCapability}`, 'X-Garcon-Server-Instance': 'controller',
        'Content-Type': 'application/json', 'Content-Length': '100', Expect: '100-continue',
      } });
      upload.on('error', () => {});
      uploads.push(upload);
      const started = once(upload, 'continue');
      upload.flushHeaders();
      await started;
    }
    const rejected = await f.call('/api/v1/chats/run', { method: 'POST', body: '{}' });
    expect(await rejected.json()).toMatchObject({ errorCode: 'CLI_SERVICE_BUSY' });
    expect((await f.call('/api/v1/cli/context')).status).toBe(200);
    expect((await f.call('/api/v1/chats/turn-receipt')).status).toBe(200);
    expect(await (await f.call('/api/v1/chats/stop', { method: 'POST' })).json()).toEqual({ stopped: true });
    expect(mutations).toBe(0);
  } finally { for (const upload of uploads) upload.destroy(); }
});
