import { expect, test } from 'bun:test';
import { chmod, mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { cliCommand, spawnCli } from '../../support/cli-fixture.js';
import { discoverRuntime } from '../../../server/legacy/cli/discovery.js';
import { GarconClient } from '../../../server/legacy/cli/garcon-client.js';
import { shellQuote } from '../../../server/legacy/cli/shell-quote.js';
import { parseTicketWriteResult } from '../../../common/ticket-records.js';
import { effectiveExecutorId } from '../../../common/executors.js';
import type { TerminalCreateResponse, TerminalListResponse } from '../../../common/terminal.js';
import type { PrimaryWsServerMessage } from '../../../common/ws-protocol.js';
import { withIntegrationFixture, type IntegrationFixture, type IntegrationFixtureOptions } from '../../support/integration-fixture.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { GarconProcess } from '../../support/garcon-process.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { cliRuntimeFile, type RuntimeSelection } from '../../../common/cli-runtime-paths.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { aliasTraceFixture } from '../../../server/parity/src/trace-sink.js';

const CLI_ARGV = cliCommand();
const CLI = CLI_ARGV.map(shellQuote).join(' ');
const INSPECT_CHILD_ENV = `printf 'child-env:%s:%s:%s:%s:%s:%s:%s:end\\n' "$GARCON_CONFIG_DIR" "$GARCON_RUNTIME" "\${GARCON_CLI_RUNTIME-unset}" "\${GARCON_WORKSPACE-unset}" "\${GARCON_WORKSPACE_DIR-unset}" "\${GARCON_CONTROLLER_URL:+present}" "\${GARCON_AGENT_EXECUTOR_CONFIG:+present}"`;

async function installPiEnvironmentProbe(provider: string, captured: string) {
  await Bun.write(provider, `#!/bin/sh\nif [ "$1" = --list-models ]; then\n${INSPECT_CHILD_ENV} > ${shellQuote(captured)}\nprintf '%s\\n' 'provider  model  context  max-out  thinking  images' 'fixture   text   32K      4K       no        no'\nelse\nprintf '1.6.0\\n'\nfi\n`);
  await chmod(provider, 0o700);
}

async function runtimeFile(fixture: IntegrationFixture): Promise<string> {
  const file = cliRuntimeFile(fixture.executionDirs.config, 'executor');
  expect(await Bun.file(file).exists()).toBe(true);
  return file;
}

function workerCommandOptions(fixture: IntegrationFixture, runtime: RuntimeSelection) {
  return {
    cwd: fixture.executionDirs.project,
    env: cliEnvironment({ GARCON_RUNTIME: runtime, GARCON_CONFIG_DIR: fixture.executionDirs.config }),
    stdout: 'pipe', stderr: 'pipe',
  } as const;
}

function runCli(fixture: IntegrationFixture, args: string[], runtime: RuntimeSelection = 'auto') {
  return collectCommand(spawnCli(args, workerCommandOptions(fixture, runtime)));
}

function runWorkerCommand(fixture: IntegrationFixture, argv: string[], runtime: RuntimeSelection = 'auto') {
  return collectCommand(Bun.spawn(argv, workerCommandOptions(fixture, runtime)));
}

async function collectCommand(child: Bun.Subprocess<'ignore', 'pipe', 'pipe'>) {
  const [exitCode, stdout, stderr] = await Promise.all([child.exited, new Response(child.stdout).text(), new Response(child.stderr).text()]);
  return { exitCode, stdout, stderr };
}

async function attach(client: GarconTestClient, terminalId: string, inventory: TerminalListResponse) {
  const attachmentId = crypto.randomUUID();
  client.sendTerminal({ type: 'terminal-attach', terminalId, attachmentId, attachmentEpoch: inventory.attachmentEpoch,
    clientId: 'cli-test', afterSequence: 0, intent: 'restore' });
  await client.waitForEvent((message): message is Extract<PrimaryWsServerMessage, { type: 'terminal-attached' }> =>
    message.type === 'terminal-attached' && message.attachmentId === attachmentId, 'CLI shell attachment');
  return attachmentId;
}

async function shellCommand(client: GarconTestClient, terminalId: string, attachmentId: string, command: string) {
  const cursor = client.markEvents();
  const marker = crypto.randomUUID();
  aliasTraceFixture('terminalFence', marker);
  client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId,
    data: `${command}; printf '\\n%s\\n' '${marker}'\r` });
  let output = '';
  await client.waitForEvent((message): message is Extract<PrimaryWsServerMessage, { type: 'terminal-output' }> => {
    if (message.type !== 'terminal-output' || message.attachmentId !== attachmentId) return false;
    output += message.data;
    // The shell writes its next prompt separately after the fence, so only the prompt ends the command's output.
    return new RegExp(`\r\n${marker}\r\n[$#] `).test(output);
  }, 'CLI shell command', { afterIndex: cursor, timeoutMs: 20_000 });
  return output;
}

function withExecutorCliFixture<T>(
  name: string, run: (fixture: IntegrationFixture) => Promise<T>, options: IntegrationFixtureOptions,
): Promise<T> {
  return withIntegrationFixture(name, fixture => {
    aliasTraceFixture('fixtureRoot', fixture.dirs.root);
    aliasTraceFixture('cliExecutable', CLI, CLI_ARGV.join(' '), CLI_ARGV.at(-1)!);
    return run(fixture);
  }, options);
}

test.skipIf(process.platform === 'win32' || !backendsForTrace(['in-process']).length)('Local PTY and provider inherit the resolved controller discovery environment', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-child-env-'));
  // Terminal output keeps raw paths, so only the alias keeps TMPDIR out of the trace.
  aliasTraceFixture('fixtureRoot', root);
  const configDir = join(root, 'config');
  const provider = join(root, 'pi');
  const captured = join(root, 'provider-env');
  let server: GarconProcess | undefined;
  let client: GarconTestClient | undefined;
  try {
    await mkdir(join(root, 'project'));
    await installPiEnvironmentProbe(provider, captured);
    server = await GarconProcess.start({
      repoRoot: resolve(import.meta.dir, '../../..'), configDir,
      workspaceDir: join(root, 'workspace'), projectDir: join(root, 'project'), homeDir: join(root, 'home'),
      environment: {
        GARCON_PI_BINARY: provider, GARCON_TERMINAL_SHELL: '/bin/sh',
        GARCON_CONFIG_DIR: join(root, 'ignored'), GARCON_RUNTIME: 'executor',
        GARCON_CLI_RUNTIME: 'executor', GARCON_WORKSPACE: 'ignored', GARCON_WORKSPACE_DIR: join(root, 'ignored'),
      },
    });
    client = await GarconTestClient.connect(server.baseUrl, { authToken: server.authToken });
    const expected = `child-env:${configDir}:controller:unset:unset:unset:::end`;
    await client.get('/api/v1/models?executorId=local&agent=pi');
    expect(await readFile(captured, 'utf8')).toBe(`${expected}\n`);
    const inventory = await client.get<TerminalListResponse>('/api/v1/terminals?executorId=local');
    const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
      executorId: 'local', expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'local-child-env',
      requestedInitialWorkingDirectory: join(root, 'project'),
    });
    const attachment = await attach(client, terminal.terminalId, inventory);
    expect(await shellCommand(client, terminal.terminalId, attachment, INSPECT_CHILD_ENV)).toContain(expected);
  } finally {
    await client?.close();
    await server?.stop();
    await rm(root, { recursive: true, force: true });
  }
}, 30_000);

for (const backend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  test.skipIf(process.platform === 'win32')(`worker PTY and provider inherit the resolved executor discovery environment (${backend})`, async () => {
    const executorEnvironment: Record<string, string> = {
      GARCON_TERMINAL_SHELL: '/bin/sh', GARCON_CONFIG_DIR: '/ignored', GARCON_RUNTIME: 'controller',
      GARCON_CLI_RUNTIME: 'controller', GARCON_WORKSPACE: 'ignored', GARCON_WORKSPACE_DIR: '/ignored',
      GARCON_AGENT_EXECUTOR_CONFIG: 'ignored',
    };
    await withExecutorCliFixture(`worker-child-env-${backend}`, async (fixture) => {
      const { client, executionDirs } = fixture;
      const executorId = client.executorId;
      await runtimeFile(fixture);
      const expected = `child-env:${executionDirs.config}:executor:unset:unset:unset:::end`;
      await client.get(`/api/v1/models?executorId=${executorId}&agent=pi`);
      expect(await readFile(join(executionDirs.project, 'provider-env'), 'utf8')).toBe(`${expected}\n`);
      const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
      const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
        executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'worker-child-env',
        requestedInitialWorkingDirectory: executionDirs.project,
      });
      const attachment = await attach(client, terminal.terminalId, inventory);
      expect(await shellCommand(client, terminal.terminalId, attachment, INSPECT_CHILD_ENV)).toContain(expected);
      await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'worker-child-env-end' });
    }, {
      executionBackend: backend, projectRoots: 'separate',
      prepareWorkspace: async ({ project }) => {
        const provider = join(project, 'pi');
        await installPiEnvironmentProbe(provider, join(project, 'provider-env'));
        executorEnvironment.GARCON_PI_BINARY = provider;
      },
      executorEnvironment,
    });
  }, 30_000);

  test(`CLI gateway preserves targeting, executor authority and a retained shell across restart (${backend})`, async () => {
    await withExecutorCliFixture(`execution-cli-${backend}`, async (fixture) => {
      let client = fixture.client;
      const executorId = client.executorId;
      await runtimeFile(fixture);
      const discover = () => discoverRuntime({ configDir: fixture.executionDirs.config });
      expect(await throwingRejectionOf(discover())).toThrow('HTTP 403');
      await client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
      const connection = await discover();
      expect(connection).toMatchObject({ defaultExecutorId: executorId, workspaceName: 'cli-executor-integration' });
      const missing = await runCli(fixture, ['status', fixture.newChatId(), '--messages', '0']);
      expect(missing).toMatchObject({ exitCode: 2, stdout: '' });
      expect(missing.stderr).toContain('Session not found (HTTP 404, SESSION_NOT_FOUND)');
      const oldInvocation = new GarconClient(connection);
      const agent = fixture.directAgents.openAi;
      const started = await runCli(fixture, ['start', '--cwd', fixture.executionDirs.project, '--agent', agent.agentId,
        '--provider', agent.provider.providerId, '--endpoint', agent.provider.endpointId, '--model', agent.provider.model, 'Synthetic remote CLI task.']);
      expect(started).toMatchObject({ exitCode: 0, stderr: '' });
      const chatId = /^chat id: (\d{16})/m.exec(started.stdout)?.[1];
      expect(chatId).toBeDefined();
      const tagged = await runCli(fixture, ['set-tags', chatId!, '--tag', 'Review', '--json']);
      expect(tagged, tagged.stderr).toMatchObject({ exitCode: 0 });
      expect(JSON.parse(tagged.stdout)).toMatchObject({ tags: ['review'], changed: true });
      const sameTags = await runCli(fixture, ['set-tags', chatId!, '--tag', 'review', '--json']);
      expect(sameTags, sameTags.stderr).toMatchObject({ exitCode: 0 });
      expect(JSON.parse(sameTags.stdout)).toMatchObject({ tags: ['review'], changed: false });
      expect((await client.getChatSnapshot(chatId!)).chat).toMatchObject({ executorId, projectPath: fixture.executionDirs.project });
      const resumed = await runCli(fixture, ['resume', chatId!, '--model', agent.provider.model, 'Synthetic CLI continuation.'], 'executor');
      expect(resumed).toMatchObject({ exitCode: 0, stderr: '' });
      expect(resumed.stdout).toContain('echo:Synthetic CLI continuation.');
      const local = await GarconTestClient.connect(fixture.garcon.baseUrl, { authToken: fixture.garcon.authToken, executorId: 'local' });
      try {
        const localAgent = { ...agent, provider: await local.createOpenAiProvider(fixture.fakeProviders.openAi.baseUrl) };
        const localId = fixture.newChatId();
        const turn = await local.startChat(local.directStartRequest({ chatId: localId, projectPath: fixture.dirs.project,
          agent: localAgent, content: 'Synthetic Local task.' }));
        await local.waitForTurnTerminal(localId, turn.turnId!);
        const continued = await runCli(fixture, ['resume', localId, '--model', localAgent.provider.model, 'Synthetic cross-executor continuation.'], 'executor');
        expect(continued, continued.stderr).toMatchObject({ exitCode: 0 });
        expect(effectiveExecutorId((await local.getChatSnapshot(localId)).chat.executorId)).toBe('local');
      } finally { await local.close(); }
      const created = await runCli(fixture, ['ticket', 'create', '--title', 'Synthetic executor ticket', '--json']);
      expect(created.exitCode).toBe(0);
      expect(created.stderr).toContain("--runtime $'executor'");
      expect(created.stderr).toContain(`--config-dir $'${fixture.executionDirs.config}'`);
      const ticket = parseTicketWriteResult(JSON.parse(created.stdout));
      expect(ticket.ticket).toMatchObject({ project: basename(fixture.executionDirs.project), createdBy: { kind: 'executor', executorId } });
      const claim = await runCli(fixture, ['ticket', 'claim', ticket.ticket.id, '--expected-revision', String(ticket.ticket.revision), '--json'], 'executor');
      expect(claim, claim.stderr).toMatchObject({ exitCode: 0 });
      expect(parseTicketWriteResult(JSON.parse(claim.stdout)).ticket.assignee).toEqual({ kind: 'executor', executorId });

      const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
      const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
        executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'cli-shell', requestedInitialWorkingDirectory: fixture.executionDirs.project,
      });
      let attachment = await attach(client, terminal.terminalId, inventory);
      client.sendTerminal({ type: 'terminal-input', terminalId: terminal.terminalId, attachmentId: attachment, data: 'stty -echo\r' });
      expect(await shellCommand(client, terminal.terminalId, attachment,
        'printf "credential-length:%s" "${#GARCON_CONTROLLER_URL}"')).toContain('credential-length:0');
      const command = `${CLI} status ${chatId} --messages 0 --json`;
      expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain(`"id": "${chatId}"`);
      await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true });
      client = fixture.client;
      expect(await oldInvocation.verifyRuntime()).toBe(false);
      expect(await throwingRejectionOf(oldInvocation.listChats())).toThrow('restarted');
      const restarted = await discover();
      expect(restarted.endpointInstanceId).toBe(connection.endpointInstanceId);
      expect(restarted.instanceId).not.toBe(connection.instanceId);
      const retryId = /^Request: (.+)$/m.exec(created.stderr)?.[1];
      expect(retryId).toBeDefined();
      const retry = await runCli(fixture, ['ticket', 'create', '--title', 'Synthetic executor ticket', '--project', ticket.ticket.project,
        '--request-id', retryId!, '--expected-store-id', ticket.storeId, '--json'], 'executor');
      expect(retry, retry.stderr).toMatchObject({ exitCode: 0 });
      expect(parseTicketWriteResult(JSON.parse(retry.stdout))).toEqual(ticket);
      attachment = await attach(client, terminal.terminalId, await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`));
      expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain(`"id": "${chatId}"`);
      await client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: false });
      expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain('HTTP 403');
      await client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
      expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain(`"id": "${chatId}"`);
      await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'cli-shell-end' });
    }, { executionBackend: backend, projectRoots: 'separate', namedWorkspace: 'cli-executor-integration',
      serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
  }, 90_000);
}

test.each(backendsForTrace(['remote-controller-dials']).length ? [{ named: true }, { named: false }] : [])('shared-root roles select by start time while children and retry prefixes retain their origin: named=$named', async ({ named }) => {
  await withExecutorCliFixture('cli-controller-child-context', async (fixture) => {
    await fixture.client.patch(`/api/v1/executors/${fixture.client.executorId}`, { allowControllerCli: true });
    const warnings: string[] = [];
    expect((await discoverRuntime({ configDir: fixture.dirs.config }, { warn: (message) => warnings.push(message) })).defaultExecutorId).toBe(fixture.client.executorId);
    expect(warnings[0]).toContain('selected executor');
    const created = await runCli(fixture, ['ticket', 'create', '--title', 'Synthetic worker ticket', '--project', 'Synthetic project', '--json']);
    expect(created.exitCode).toBe(0);
    expect(created.stderr).toContain('both runtime files exist; selected executor');
    const savedTicket = parseTicketWriteResult(JSON.parse(created.stdout));
    const retryPrefix = /^Retry command prefix: garcon-cli (.+)$/m.exec(created.stderr)![1]!;
    const requestId = /^Request: (.+)$/m.exec(created.stderr)![1]!;
    const inventory = await fixture.client.get<TerminalListResponse>('/api/v1/terminals?executorId=local');
    const { terminal } = await fixture.client.post<TerminalCreateResponse>('/api/v1/terminals', {
      executorId: 'local', expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'controller-cli-shell',
      requestedInitialWorkingDirectory: fixture.dirs.project,
    });
    const attachment = await attach(fixture.client, terminal.terminalId, inventory);
    fixture.client.sendTerminal({ type: 'terminal-input', terminalId: terminal.terminalId, attachmentId: attachment, data: 'stty -echo\r' });
    const command = `${CLI} ticket create --title 'Synthetic controller ticket' --project 'Synthetic project' --json`;
    const output = await shellCommand(fixture.client, terminal.terminalId, attachment, command);
    expect(output).toContain('"principalMode":"local"');
    expect(output).not.toContain('"kind":"executor"');
    expect(output).not.toContain('both runtime files exist');
    const retarget = `${CLI} --config-dir ${shellQuote(fixture.executionDirs.config)} --runtime executor list agents --json`;
    expect(await shellCommand(fixture.client, terminal.terminalId, attachment, retarget)).toContain('"agents":');
    await fixture.client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'controller-cli-shell-end' });
    await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true });
    const afterRestart = await runCli(fixture, ['list', 'agents', '--json']);
    expect(afterRestart).toMatchObject({ exitCode: 0 });
    expect(JSON.parse(afterRestart.stdout).agents.length).toBeGreaterThan(0);
    expect(afterRestart.stderr).toContain('both runtime files exist; selected controller');
    const retry = await runWorkerCommand(fixture, ['bash', '-c', `${CLI} ${retryPrefix} ticket create --title 'Synthetic worker ticket' --project 'Synthetic project' --request-id ${shellQuote(requestId)} --expected-store-id ${shellQuote(savedTicket.storeId)} --json`]);
    expect(retry.exitCode).toBe(0);
    expect(retry.stderr).not.toContain('both runtime files exist');
    expect(parseTicketWriteResult(JSON.parse(retry.stdout))).toEqual(savedTicket);
  }, { executionBackend: 'remote-controller-dials', projectRoots: 'separate', sharedConfigRoot: true,
    ...(named ? { namedWorkspace: 'controller-child-context' } : {}), serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
}, 30_000);

test.skipIf(!backendsForTrace(['remote-executor-dials']).length)('a real permission-approved Claude tool inherits worker CLI discovery and calls back over the same channel', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withExecutorCliFixture('execution-cli-provider', async (fixture) => {
      const executorId = fixture.client.executorId;
      await fixture.client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
      const output = join(fixture.executionDirs.project, 'synthetic-cli-output.json');
      const command = `${CLI} list agents --json > ${shellQuote(output)}`;
      environment.model.scriptTurn([claudeToolUse('synthetic_cli_tool', 'Bash', { command })]);
      environment.model.scriptTurn([claudeText('Synthetic CLI completed.')]);
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Run the synthetic CLI query.' }));
      const permission = await fixture.client.waitForTransientPermission(chatId,
        (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use',
        { afterIndex: cursor, timeoutMs: 60_000 });
      const status = await runCli(fixture, ['status', chatId, '--messages', '0']);
      expect(status, status.stderr).toMatchObject({ exitCode: 0 });
      const allow = /^allow command: (garcon-cli .+)$/m.exec(status.stdout)?.[1];
      expect(allow).toContain(permission.permissionOccurrenceId);
      expect(allow).toContain("--runtime 'executor'");
      expect(allow).toContain('--config-dir');
      const decision = await runWorkerCommand(fixture, ['/bin/sh', '-c',
        `${CLI}${allow!.slice('garcon-cli'.length)}`], 'executor');
      expect(decision, decision.stderr).toMatchObject({ exitCode: 0 });
      await fixture.client.waitForTurnTerminal(chatId, turn.turnId!, { afterIndex: cursor, timeoutMs: 60_000 });
      const result = JSON.parse(await readFile(output, 'utf8'));
      expect(result.agents).toContainEqual(expect.objectContaining({ id: 'claude' }));
      environment.model.assertSettled();
    }, { executionBackend: 'remote-executor-dials', projectRoots: 'separate', serverEnvironment: environment.serverEnvironment });
  } finally { environment.dispose(); }
}, 120_000);

test.skipIf(!backendsForTrace(['remote-controller-dials']).length)('a missing worker runtime file keeps execution and terminals available without falling back to Local CLI', async () => {
  await withExecutorCliFixture('execution-cli-unavailable', async (fixture) => {
    const client = fixture.client;
    const executorId = client.executorId;
    const local = await discoverRuntime({ configDir: fixture.dirs.config, runtime: 'controller' });
    expect(local.defaultExecutorId).toBe('local');
    await rm(await runtimeFile(fixture));
    const chatId = fixture.newChatId();
    const turn = await client.startChat(client.directStartRequest({ chatId, projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.openAi, content: 'Synthetic task without CLI.' }));
    await client.waitForTurnTerminal(chatId, turn.turnId!);
    expect((await client.getChatSnapshot(chatId)).chat.executorId).toBe(executorId);
    const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
    const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
      executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'cli-unavailable-shell',
      requestedInitialWorkingDirectory: fixture.executionDirs.project,
    });
    const attachment = await attach(client, terminal.terminalId, inventory);
    client.sendTerminal({ type: 'terminal-input', terminalId: terminal.terminalId, attachmentId: attachment, data: 'stty -echo\r' });
    const command = `${CLI} list agents --json`;
    const output = await shellCommand(client, terminal.terminalId, attachment, command);
    expect(output).toContain('no executor runtime file');
    expect(output).toContain(fixture.executionDirs.config);
    expect(output).not.toContain('"agents":');
    await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'cli-unavailable-shell-end' });
  }, { executionBackend: 'remote-controller-dials', projectRoots: 'separate', namedWorkspace: 'cli-no-gateway', sharedConfigRoot: true,
    serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' },
  });
}, 60_000);
