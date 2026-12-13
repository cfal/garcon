import { canaryBinaryChecksum, canaryRoleBinaries } from './canary-assets.js';
import { verifyWorkerLicenses } from './rust-packaging.js';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { StartChatCommandRequest, StartChatCommandResponse } from '../contract/chat-command-contracts.js';
import { parseChatId } from '../contract/chat-id.js';
import { AssistantMessage } from '../contract/chat-types.js';
import type { TranscriptPage } from '../contract/chat-view.js';
import type { TerminalCreateRequest, TerminalCreateResponse, TerminalListResponse, TerminalStreamClientMessage,
  TerminalTerminateRequest } from '../contract/terminal.js';
import { webSocketProtocolsForAuth } from '../contract/ws-auth.js';
import { parsePrimaryWsServerMessage, type PrimaryWsServerMessage } from '../contract/ws-protocol.js';
import { Deferred, withTimeout } from '../integration-tests/support/deferred.js';
import { fixtureAuthToken, prepareFixtureAuth } from '../integration-tests/support/fixture-auth.js';
import { isolatedEnvironment, pumpLines } from '../integration-tests/support/garcon-process.js';
import { CURRENT_WORKSPACE_VERSION, LedgerFixture } from '../integration-tests/support/ledger-fixture.js';

const chatId = parseChatId('1000000000000001');
const seededChatId = parseChatId('1000000000000002');
const viewId = '55555555-5555-4555-8555-555555555555';
const seedAt = '2026-01-03T12:00:00.000Z';
const seedContent = 'Synthetic equal reply.';
const systemPath = '/usr/bin:/bin';

export function runSmokeCommand(command: string[], options: { cwd?: string; env?: Record<string, string> } = {}) {
  const result = Bun.spawnSync(command, { ...options, stdout: 'pipe', stderr: 'pipe', timeout: 60_000 });
  if (result.exitCode !== 0) throw new Error(`${command[0]} exited (${result.exitCode}): ${result.stderr.toString()}`);
  return result.stdout.toString();
}

function checkStatic(binary: string) {
  const headers = runSmokeCommand(['readelf', '-lW', '-dW', binary]);
  assert.doesNotMatch(headers, /^\s*INTERP\s|\(NEEDED\)/m, `${binary} is not statically linked`);
}

async function seedWorkspace(workspaceDir: string, projectDir: string) {
  const files = {
    'workspace-version.json': { version: CURRENT_WORKSPACE_VERSION },
    'api-provider-assignments.json': { version: 1, revision: 0, assignments: {} },
    'project-settings.json': { ui: { chatTitle: { enabled: false } } },
    'chats.json': { version: 6, sessions: { [seededChatId]: {
      agentId: 'shell', agentOwnershipEpoch: 'canary-smoke', agentSettingsById: {}, projectPath: projectDir,
      carryOverSegments: [], nativeSeedReceipt: null, carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
    } } },
    'chat-metadata.json': { version: 1, chats: { [seededChatId]: {
      chatId: seededChatId, transcriptViewId: viewId, createdAt: seedAt, lastActivity: seedAt,
      firstMessage: seedContent, lastMessage: seedContent, source: 'startup',
    } } },
  };
  for (const [file, data] of Object.entries(files)) {
    await writeFile(join(workspaceDir, file), JSON.stringify(data), { mode: 0o600 });
  }
  const fixture = new LedgerFixture(join(workspaceDir, 'transcript-ledgers'));
  try {
    fixture.initializeCurrentView(seededChatId, { viewId, createdAt: seedAt, contentStartOrdinal: 1 });
    fixture.append(seededChatId, viewId, Array.from({ length: 100 }, () => ({
      at: seedAt, kind: 'provider-row', message: new AssistantMessage(seedAt, seedContent),
    })));
  } finally {
    fixture.close();
  }
}

function requestFrom(baseUrl: string, token: string) {
  return (path: string, method = 'GET', body?: unknown) => fetch(`${baseUrl}${path}`, {
    method,
    headers: { Authorization: `Bearer ${token}`, ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(10_000),
  });
}

async function requestJson<T>(request: ReturnType<typeof requestFrom>, path: string, method = 'GET', body?: unknown): Promise<T> {
  const response = await request(path, method, body);
  if (!response.ok) throw new Error(`${method} ${path} returned ${response.status}: ${await response.text()}`);
  return response.json() as Promise<T>;
}

async function smokeLocal(baseUrl: string, token: string, projectDir: string) {
  const request = requestFrom(baseUrl, token);
  const socket = new WebSocket(baseUrl.replace(/^http/, 'ws') + '/ws', webSocketProtocolsForAuth(token));
  const opened = new Deferred<void>();
  socket.addEventListener('open', () => opened.resolve(undefined));
  socket.addEventListener('error', () => opened.reject(new Error('Canary WebSocket failed to connect')));
  const events: PrimaryWsServerMessage[] = [];
  socket.addEventListener('message', ({ data }) => {
    const message = parsePrimaryWsServerMessage(JSON.parse(data));
    if (message) events.push(message);
  });
  const waitForEvent = async (matches: (event: PrimaryWsServerMessage) => boolean, description: string) => {
    const deadline = performance.now() + 10_000;
    do {
      const event = events.find(matches);
      if (event) return event;
      assert.equal(socket.readyState, WebSocket.OPEN, `Canary WebSocket closed while waiting for ${description}`);
      await Bun.sleep(10);
    } while (performance.now() < deadline);
    throw new Error(`Timed out waiting for ${description}`);
  };
  const sendTerminal = (message: TerminalStreamClientMessage) => socket.send(JSON.stringify(message));
  try {
    await withTimeout(opened.promise, 10_000, () => 'Timed out opening the canary WebSocket');
    const turn = await requestJson<StartChatCommandResponse>(request, '/api/v1/chats/start', 'POST', {
      chatId, agentId: 'shell', model: 'sh', projectPath: projectDir,
      permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: 'printf canary-local',
    } satisfies StartChatCommandRequest);
    const terminal = await waitForEvent(event =>
      (event.type === 'agent-run-finished' || event.type === 'agent-run-failed') && event.chatId === chatId
      && event.turnId === turn.turnId, 'canary shell turn');
    assert.equal(terminal.type, 'agent-run-finished');
    const page = await requestJson<TranscriptPage>(request, `/api/v1/chats/messages?chatId=${chatId}&limit=100`);
    assert.ok(page.messages.some(({ message }) => message.type === 'command-output' && message.content.includes('canary-local')));

    const listing = await requestJson<TerminalListResponse>(request, '/api/v1/terminals?executorId=local');
    assert.ok(listing.terminalRuntimeId);
    assert.ok(listing.attachmentEpoch);
    const { terminal: { terminalId } } = await requestJson<TerminalCreateResponse>(request, '/api/v1/terminals', 'POST', {
      executorId: 'local', expectedTerminalRuntimeId: listing.terminalRuntimeId, requestId: crypto.randomUUID(),
      requestedInitialWorkingDirectory: projectDir,
    } satisfies TerminalCreateRequest);
    const attachmentId = crypto.randomUUID();
    sendTerminal({ type: 'terminal-attach', terminalId, attachmentId,
      attachmentEpoch: listing.attachmentEpoch, clientId: 'canary-smoke', afterSequence: 0, intent: 'restore' });
    await waitForEvent(event =>
      event.type === 'terminal-attached' && event.attachmentId === attachmentId, 'canary PTY attachment');
    sendTerminal({ type: 'terminal-input', terminalId, attachmentId,
      data: "test -t 0 && printf '\\033[32mCANARY-PTY\\033[0m\\n'; exit 7\r" });
    await waitForEvent(event => event.type === 'terminal-output' && event.attachmentId === attachmentId
      && event.data.includes('\u001b[32mCANARY-PTY'), 'canary PTY output');
    await waitForEvent(event => event.type === 'terminal-status' && event.attachmentId === attachmentId
      && event.terminal.processStatus === 'exited' && event.terminal.exitCode === 7, 'canary PTY exit');
    await requestJson(request, '/api/v1/terminals', 'DELETE', {
      terminalId, requestId: crypto.randomUUID(),
    } satisfies TerminalTerminateRequest);
    return page;
  } finally {
    socket.close();
  }
}

async function localAvailability(request: ReturnType<typeof requestFrom>) {
  const { executors } = await requestJson<{ executors: Array<{ id: string; availability: string; executorServices: { scriptEvaluation: boolean } }> }>(request, '/api/v1/executors');
  const local = executors.find(({ id }) => id === 'local');
  if (local?.availability === 'ready') assert.equal(local.executorServices.scriptEvaluation, true);
  return local?.availability;
}

async function smokeAssets(install: string, request: ReturnType<typeof requestFrom>) {
  const web = join(install, 'web/build');
  const template = await readFile(join(web, 'index.html'), 'utf8');
  const asset = /_app\/immutable\/[A-Za-z0-9./_-]+\.js/.exec(template)?.[0];
  assert.ok(asset, 'No JavaScript asset in the packaged index');
  const index = await request('/');
  assert.equal(index.status, 200);
  assert.match(index.headers.get('content-type') ?? '', /text\/html/);
  assert.ok((await index.text()).includes(asset), 'The served index does not refer to the packaged app');
  const response = await request(`/${asset}`);
  assert.equal(response.status, 200);
  assert.deepEqual(Buffer.from(await response.arrayBuffer()), await readFile(join(web, asset)));
}

async function smokePages(request: ReturnType<typeof requestFrom>) {
  const endpoint = `/api/v1/chats/messages?chatId=${seededChatId}`;
  const full = await requestJson<TranscriptPage>(request, `${endpoint}&limit=100`);
  assert.equal(full.transcriptViewId, viewId);
  assert.deepEqual(full.messages, Array.from({ length: 100 }, (_, index) => ({
    ordinal: index + 1, message: { type: 'assistant-message', timestamp: seedAt, content: seedContent },
  })));
  const tail = await requestJson<TranscriptPage>(request, `${endpoint}&limit=60`);
  assert.equal(tail.nextBeforeOrdinal, 41);
  const head = await requestJson<TranscriptPage>(request, `${endpoint}&limit=60&beforeOrdinal=41&transcriptViewId=${viewId}`);
  assert.equal(head.hasMore, false);
  assert.deepEqual([...head.messages, ...tail.messages], full.messages);
}

async function withWebProcess<T>(command: string[], cwd: string, env: Record<string, string>,
  check: (baseUrl: string) => Promise<T>): Promise<T> {
  const child = Bun.spawn(command, { cwd, env, stdin: 'ignore', stdout: 'pipe', stderr: 'pipe' });
  const ready = new Deferred<string>();
  let diagnostic = '';
  const output = ([['stdout', child.stdout], ['stderr', child.stderr]] as const).map(([channel, stream]) =>
    pumpLines(stream, channel, () => {}, line => {
      diagnostic = `${diagnostic}\n${line}`.slice(-4000);
      const match = /Started at (http:\/\/[^\s]+)/.exec(line);
      if (match) ready.resolve(new URL(match[1]).origin);
    }));
  try {
    const baseUrl = await withTimeout(Promise.race([ready.promise, child.exited.then(code => {
      throw new Error(`Canary web process exited before readiness (${code})`);
    })]), 60_000, () => 'Timed out waiting for the canary web process to listen');
    return await check(baseUrl);
  } catch (cause) {
    throw new Error(`Canary web check failed: ${diagnostic}`, { cause });
  } finally {
    child.kill('SIGTERM');
    const deadline = setTimeout(() => child.kill('SIGKILL'), 10_000);
    try { await Promise.all([child.exited, ...output]); }
    finally { clearTimeout(deadline); }
  }
}

async function smokeController(install: string, cwd: string) {
  const root = await mkdtemp(join(cwd, 'web-smoke-'));
  try {
    const config = join(root, 'config');
    const workspace = join(root, 'workspace');
    const project = join(root, 'project');
    const home = join(root, 'home');
    const path = join(root, 'bin');
    for (const dir of [config, workspace, project, join(home, 'tmp'), path]) {
      await mkdir(dir, { recursive: true, mode: 0o700 });
    }
    for (const name of ['sh', 'bash', 'git']) {
      const tool = Bun.which(name, { PATH: systemPath });
      assert(tool, `Canary requires ${name} on ${systemPath}`);
      await symlink(tool, join(path, name));
    }
    const credentials = await prepareFixtureAuth(config, 'canary');
    await seedWorkspace(workspace, project);
    const command = [join(install, 'bin/garcon-controller'), '--port', '0', '--bind-address', '127.0.0.1',
      '--config-dir', config, '--workspace-dir', workspace, '--project-base-dir', project];
    const env = isolatedEnvironment(home, { PATH: path, GARCON_TERMINAL_SHELL: '/bin/sh' });
    const first = await withWebProcess(command, cwd, env, async baseUrl => {
      const token = await fixtureAuthToken(baseUrl, credentials);
      const request = requestFrom(baseUrl, token);
      await smokeAssets(install, request);
      assert.equal(await localAvailability(request), 'ready', 'The canary controller has no ready Local');
      await smokePages(request);
      const page = await smokeLocal(baseUrl, token, project);
      return { token, page };
    });
    await withWebProcess(command, cwd, env, async baseUrl => {
      const request = requestFrom(baseUrl, first.token);
      const recovered = await requestJson<TranscriptPage>(request, `/api/v1/chats/messages?chatId=${chatId}&limit=100`);
      assert.deepEqual(recovered, first.page, 'Canary transcript changed after restart');
    });
    await withWebProcess([...command, '--without-local-executor'], cwd, env, async baseUrl => {
      const request = requestFrom(baseUrl, first.token);
      assert.equal(await localAvailability(request), 'offline', 'The canary controller started Local without it');
    });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

async function smokeExecutor(install: string, cwd: string) {
  const config = await mkdtemp(join(cwd, 'worker-'));
  const env = { PATH: systemPath, HOME: config };
  assert.equal(Bun.which('bun', { PATH: env.PATH }), null);
  const child = Bun.spawn([join(install, 'bin/garcon-executor'), '--listen', '0', '--bind-address', '127.0.0.1',
    '--no-tls', '--config-dir', config, '--project-base-dir', config], { cwd, env, stdout: 'pipe', stderr: 'pipe' });
  const ready = new Deferred<void>();
  let diagnostic = '';
  const output = ([['stdout', child.stdout], ['stderr', child.stderr]] as const).map(([name, stream]) =>
    pumpLines(stream, name, () => {}, line => {
      diagnostic = `${diagnostic}\n${line}`.slice(-4000);
      if (line.includes('"type":"executor-listening"')) ready.resolve(undefined);
    }));
  try {
    await withTimeout(Promise.race([ready.promise, child.exited.then(code => {
      throw new Error(`Executor exited before listening (${code})`);
    })]), 30_000, () => 'Timed out waiting for the canary executor to listen');
  } catch (error) {
    throw new Error(`Canary executor did not listen: ${diagnostic}`, { cause: error });
  } finally {
    child.kill('SIGTERM');
    const deadline = setTimeout(() => child.kill('SIGKILL'), 5_000);
    try { await Promise.all([child.exited, ...output]); }
    finally { clearTimeout(deadline); await rm(config, { recursive: true, force: true }); }
  }
}

export async function smokeCanaryRole(role: string, install: string, cwd: string) {
  for (const binary of canaryRoleBinaries(role)) {
    checkStatic(join(install, binary));
    runSmokeCommand(['sha256sum', '--check', '--strict', canaryBinaryChecksum(binary)], { cwd: install });
  }
  await verifyWorkerLicenses(join(install, 'bin/garcon-monty-worker'), cwd);
  const cli = join(install, 'bin/garcon-cli');
  runSmokeCommand([cli, '--help'], { cwd, env: { PATH: '/usr/bin:/bin', HOME: cwd } });
  if (role === 'executor') {
    await smokeExecutor(install, cwd);
  } else {
    await smokeController(install, cwd);
  }
  console.log(`Verified the extracted ${role} archive`);
}
