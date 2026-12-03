import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseChatId } from '../contract/chat-id.js';
import type { TranscriptPage } from '../contract/chat-view.js';
import type { TerminalCreateResponse, TerminalListResponse, TerminalStreamServerMessage } from '../contract/terminal.js';
import { Deferred, withTimeout } from '../integration-tests/support/deferred.js';
import { GarconTestClient } from '../integration-tests/support/garcon-client.js';
import { pumpLines } from '../integration-tests/support/garcon-process.js';
import { CURRENT_WORKSPACE_VERSION } from '../legacy/server/controller/migrations/index.js';
import { startServer, type ParityDirectories, type StartedServer } from '../parity/src/environment.js';

const chatId = parseChatId('1000000000000001');
type TerminalEvent<T extends TerminalStreamServerMessage['type']> = Extract<TerminalStreamServerMessage, { type: T }>;

export function runSmokeCommand(command: string[], options: { cwd?: string; env?: Record<string, string> } = {}) {
  const result = Bun.spawnSync(command, { ...options, stdout: 'pipe', stderr: 'pipe', timeout: 60_000 });
  if (result.exitCode !== 0) throw new Error(`${command[0]} exited (${result.exitCode}): ${result.stderr.toString()}`);
  return result.stdout.toString();
}

function checkStatic(binary: string) {
  const headers = runSmokeCommand(['readelf', '-lW', '-dW', binary]);
  assert.doesNotMatch(headers, /^\s*INTERP\s|\(NEEDED\)/m, `${binary} is not statically linked`);
}

async function seedController({ workspaceDir, projectDir }: ParityDirectories) {
  const files = {
    'workspace-version.json': { version: CURRENT_WORKSPACE_VERSION },
    'api-provider-assignments.json': { version: 1, revision: 0, assignments: {} },
    'chats.json': { version: 6, sessions: { [chatId]: {
      agentId: 'shell', agentOwnershipEpoch: 'canary-smoke', agentSettingsById: {}, projectPath: projectDir,
      carryOverSegments: [], nativeSeedReceipt: null, carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
    } } },
  };
  for (const [file, data] of Object.entries(files)) {
    await writeFile(join(workspaceDir, file), JSON.stringify(data), { mode: 0o600 });
  }
}

async function smokeLocal(server: StartedServer) {
  const client = await GarconTestClient.connect(server.baseUrl, { authToken: server.token, executorId: 'local' });
  try {
    const turn = await client.startChat({ chatId, agentId: 'shell', model: 'sh', projectPath: server.dirs.projectDir,
      permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: 'printf canary-local' });
    assert.equal((await client.waitForTurnTerminal(chatId, turn.turnId)).type, 'agent-run-finished');
    const { messages } = await client.getMessages(chatId);
    assert.ok(messages.some(({ message }) => message.type === 'command-output' && message.content.includes('canary-local')));

    const listing = await client.get<TerminalListResponse>('/api/v1/terminals?executorId=local');
    assert.ok(listing.terminalRuntimeId);
    assert.ok(listing.attachmentEpoch);
    const { terminal: { terminalId } } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
      executorId: 'local', expectedTerminalRuntimeId: listing.terminalRuntimeId, requestId: crypto.randomUUID(),
      requestedInitialWorkingDirectory: server.dirs.projectDir,
    });
    const attachmentId = crypto.randomUUID();
    client.sendTerminal({ type: 'terminal-attach', terminalId, attachmentId,
      attachmentEpoch: listing.attachmentEpoch, clientId: 'canary-smoke', afterSequence: 0, intent: 'restore' });
    await client.waitForEvent((event): event is TerminalEvent<'terminal-attached'> =>
      event.type === 'terminal-attached' && event.attachmentId === attachmentId, 'canary PTY attachment');
    client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId,
      data: "test -t 0 && printf '\\033[32mCANARY-PTY\\033[0m\\n'; exit 7\r" });
    await client.waitForEvent((event): event is TerminalEvent<'terminal-output'> => event.type === 'terminal-output' && event.attachmentId === attachmentId
      && event.data.includes('\u001b[32mCANARY-PTY'), 'canary PTY output');
    await client.waitForEvent((event): event is TerminalEvent<'terminal-status'> => event.type === 'terminal-status' && event.attachmentId === attachmentId
      && event.terminal.processStatus === 'exited' && event.terminal.exitCode === 7, 'canary PTY exit');
    await client.delete('/api/v1/terminals', { terminalId, executorId: 'local', requestId: crypto.randomUUID() });
  } finally { await client.close(); }
}

async function smokeWeb(role: string, install: string, cwd: string) {
  const controller = role === 'controller';
  // The parity harness's isolated PATH has no Bun. An empty override leaves install-relative web discovery enabled.
  const server = await startServer(cwd, { label: role, command: [join(install, 'bin', `garcon-${role}`)] }, {
    environment: { GARCON_WEB_BUILD_DIR: '', GARCON_TERMINAL_SHELL: '/bin/sh' },
    ...(controller && { transcriptFixture: 'replay-pages', prepare: seedController } as const),
  });
  try {
    const request = (path: string) => fetch(`${server.baseUrl}${path}`, {
      headers: { Authorization: `Bearer ${server.token}` }, signal: AbortSignal.timeout(10_000),
    });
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
    if (controller) {
      const page = await request(`/api/v1/chats/messages?chatId=${chatId}&limit=100`);
      assert.equal(page.status, 200);
      const { messages } = await page.json() as TranscriptPage;
      assert.equal(messages.length, 100);
    } else {
      await smokeLocal(server);
    }
  } finally { await server.stop(); }
}

async function smokeExecutor(install: string, cwd: string) {
  const config = await mkdtemp(join(cwd, 'worker-'));
  const env = { PATH: '/usr/bin:/bin', HOME: config };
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
  checkStatic(join(install, 'bin', `garcon-${role}`));
  const cli = join(install, 'bin/garcon-cli');
  checkStatic(cli);
  runSmokeCommand([cli, '--help'], { cwd, env: { PATH: '/usr/bin:/bin', HOME: cwd } });
  if (role === 'executor') {
    runSmokeCommand(['sha256sum', '--check', '--strict', 'garcon-executor.sha256'], { cwd: install });
    await smokeExecutor(install, cwd);
  } else {
    await smokeWeb(role, install, cwd);
  }
  console.log(`Verified the extracted ${role} archive`);
}
