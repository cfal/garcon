import { expect, test } from 'bun:test';
import { chmod, mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { cliCommand, spawnCli, setExecutorCliPolicy } from '../../support/cli-fixture.js';
import { holdOperation, inspectCliContext } from '../../support/ipc-cli-probe.js';
import { shellQuote } from '../../support/shell-quote.js';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import type { TerminalCreateResponse, TerminalListResponse } from '../../../contract/terminal.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { restartWithSeededChats } from '../../support/persisted-chat.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { GarconProcess } from '../../support/garcon-process.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { cliRuntimeFile, type RuntimeSelection } from '../../../contract/cli-runtime-paths.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { backendsForTrace } from '../../support/execution-backend.js';

const workerCli = cliCommand('executor');
const controllerCli = cliCommand('controller');
const CLI = workerCli.map(shellQuote).join(' ');
const CONTROLLER_CLI = controllerCli.map(shellQuote).join(' ');
const INSPECT_CHILD_ENV = `printf 'child-env:%s:%s:%s:%s:%s:%s:%s:end\\n' "$GARCON_CONFIG_DIR" "$GARCON_RUNTIME" "\${GARCON_CLI_RUNTIME-unset}" "\${GARCON_WORKSPACE-unset}" "\${GARCON_WORKSPACE_DIR-unset}" "\${GARCON_CONTROLLER_URL:+present}" "\${GARCON_AGENT_EXECUTOR_CONFIG:+present}"`;

async function installPiEnvironmentProbe(provider: string, captured: string) {
  await Bun.write(provider, `#!/bin/sh\nif [ "$1" = --list-models ]; then\n${INSPECT_CHILD_ENV} > ${shellQuote(captured)}\nprintf '%s\\n' 'provider  model  context  max-out  thinking  images' 'fixture   text   32K      4K       no        no'\nelse\nprintf '1.6.0\\n'\nfi\n`);
  await chmod(provider, 0o700);
}

async function checkPublication(fixture: IntegrationFixture): Promise<void> {
  expect(await Bun.file(cliRuntimeFile(fixture.executionDirs.config, 'executor')).exists()).toBe(false);
}

function workerCommandOptions(fixture: IntegrationFixture, runtime: RuntimeSelection, selected: 'controller' | 'executor' = 'executor') {
  return {
    cwd: fixture.executionDirs.project,
    env: cliEnvironment({ GARCON_RUNTIME: runtime,
      GARCON_CONFIG_DIR: (selected === 'controller' ? fixture.dirs : fixture.executionDirs).config }),
    stdout: 'pipe', stderr: 'pipe',
  } as const;
}

function runCli(fixture: IntegrationFixture, args: string[], runtime: RuntimeSelection = 'auto', selected = runtime === 'controller' ? 'controller' as const : 'executor' as const) {
  return collectCommand(spawnCli(args, workerCommandOptions(fixture, runtime, selected), selected));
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
  client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId,
    data: `${command}; printf '\\n%s\\n' '${marker}'\r` });
  let output = '';
  await client.waitForEvent((message): message is Extract<PrimaryWsServerMessage, { type: 'terminal-output' }> => {
    if (message.type !== 'terminal-output' || message.attachmentId !== attachmentId) return false;
    output += message.data;
    return new RegExp(`\r\n${marker}\r\n[$#] `).test(output);
  }, 'CLI shell command', { afterIndex: cursor, timeoutMs: 20_000 });
  return output;
}

test.skipIf(process.platform === 'win32' || !backendsForTrace(['local']).length)('Local PTY and provider inherit the resolved controller discovery environment', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-child-env-'));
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
    await withIntegrationFixture(`worker-child-env-${backend}`, async (fixture) => {
      const { client, executionDirs } = fixture;
      const executorId = client.executorId;
      await checkPublication(fixture);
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

  test(`set-tags replaces loaded non-canonical tags directly and through the gateway (${backend})`, async () => {
    await withIntegrationFixture(`execution-cli-stored-tags-${backend}`, async (fixture) => {
      await fixture.client.patch(`/api/v1/executors/${fixture.client.executorId}`, { allowControllerCli: true });
      const agent = fixture.directAgents.openAi;
      const cases = [
        { stored: ['ready', 'ready'], tags: ['ready'] },
        { stored: ['zeta', 'alpha'], tags: ['alpha', 'zeta'] },
        { stored: ['Review'], tags: ['review'] },
      ].flatMap((shape) => (['controller', 'executor'] as const).map((runtime) => ({
        ...shape, runtime, chatId: fixture.newChatId(),
      })));
      await restartWithSeededChats(fixture, Object.fromEntries(cases.map(({ chatId, stored }) => [
        chatId,
        { agentId: agent.agentId, model: agent.provider.model, tags: stored },
      ])));
      const outcomes: unknown[] = [];
      for (const { chatId, tags, runtime } of cases) {
        const result = await runCli(fixture, [
          'set-tags', chatId, ...tags.flatMap((tag) => ['--tag', tag]), '--json',
        ], runtime);
        outcomes.push({
          chatId,
          runtime,
          exitCode: result.exitCode,
          stderr: result.stderr,
          reply: result.exitCode === 0 ? JSON.parse(result.stdout) : result.stdout,
        });
      }
      expect(outcomes).toEqual(cases.map(({ chatId, tags, runtime }) => ({
        chatId,
        runtime,
        exitCode: 0,
        stderr: '',
        reply: expect.objectContaining({ chatId, tags, changed: false }),
      })));
      const registry = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
      for (const { chatId, tags } of cases) expect(registry.sessions[chatId].tags).toEqual(tags);
    }, { executionBackend: backend, projectRoots: 'separate' });
  }, 60_000);

  test(`CLI gateway preserves targeting, executor authority and a retained shell across restart (${backend})`, async () => {
    await withIntegrationFixture(`execution-cli-${backend}`, async (fixture) => {
      let client = fixture.client;
      const executorId = client.executorId;
      await checkPublication(fixture);
      const denied = await runCli(fixture, ['list', 'agents', '--json']);
      expect(denied).toMatchObject({ exitCode: 3, stdout: '' });
      expect(denied.stderr).toContain('HTTP 403');
      await setExecutorCliPolicy(client, executorId, { mode: 'full' });
      const nativeProbe = await holdOperation(fixture, 'executor', 'read', '');
      expect(nativeProbe.snapshot).toMatchObject({ target: executorId, workspaceName: 'cli-executor-integration' });
      try {
        const missing = await runCli(fixture, ['status', fixture.newChatId(), '--messages', '0']);
        expect(missing).toMatchObject({ exitCode: 2, stdout: '' });
        expect(missing.stderr).toContain('Session not found (HTTP 404, SESSION_NOT_FOUND)');
        const agent = fixture.directAgents.openAi;
        const refusedSchedule = await runCli(fixture, ['schedule', 'create', '--definition', JSON.stringify({
          name: 'Synthetic refused schedule',
          schedule: { type: 'once', runAtUtc: '2099-01-01T09:00:00.000Z' },
          target: {
            type: 'new-chat', executorId, agentId: 'codex', projectPath: fixture.executionDirs.project,
            model: 'model-not-exposed-by-endpoint', apiProviderId: agent.provider.providerId,
            modelEndpointId: agent.provider.endpointId, modelProtocol: agent.provider.protocol,
            permissionMode: 'default', thinkingMode: 'persistent', agentSettingsById: {}, tags: [],
            preambleChoice: { mode: 'defaults' },
          },
          prompt: 'Synthetic refused schedule',
        }), '--json']);
        expect(refusedSchedule).toMatchObject({ exitCode: 3, stdout: '' });
        expect(refusedSchedule.stderr).toContain(
          `Model is not exposed by endpoint ${agent.provider.endpointId}: model-not-exposed-by-endpoint (HTTP 422, MODEL_SELECTION_ERROR)`);
        const started = await runCli(fixture, ['start', '--cwd', fixture.executionDirs.project, '--agent', agent.agentId,
          '--provider', agent.provider.providerId, '--endpoint', agent.provider.endpointId, '--model', agent.provider.model, 'Synthetic remote CLI task.']);
        expect(started).toMatchObject({ exitCode: 0, stderr: '' });
        const chatId = /^chat id: (\d{16})/m.exec(started.stdout)?.[1];
        expect(chatId).toBeDefined();
        for (const [command, expected] of [
          [['archive', chatId!], { orderGroup: 'archived' }],
          [['unarchive', chatId!], { orderGroup: 'normal' }],
          [['pin', chatId!], { orderGroup: 'pinned' }],
          [['unpin', chatId!], { orderGroup: 'normal' }],
          [['rename', chatId!, 'Synthetic review'], { title: 'Synthetic review' }],
        ] as const) {
          const args = [...command, '--json'];
          const changed = await runCli(fixture, args, 'controller');
          expect(changed, changed.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          expect(JSON.parse(changed.stdout)).toMatchObject({ chatId, changed: true, ...expected });
          const repeated = await runCli(fixture, args, 'controller');
          expect(repeated, repeated.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          expect(JSON.parse(repeated.stdout)).toMatchObject({ chatId, changed: false, ...expected });
          expect(await runCli(fixture, args, 'executor')).toEqual(repeated);
        }
        const tagged = await runCli(fixture, ['set-tags', chatId!, '--tag', 'Review', '--json']);
        expect(tagged, tagged.stderr).toMatchObject({ exitCode: 0 });
        expect(JSON.parse(tagged.stdout)).toMatchObject({ tags: ['review'], changed: true });
        const sameTags = await runCli(fixture, ['set-tags', chatId!, '--tag', 'review', '--json']);
        expect(sameTags, sameTags.stderr).toMatchObject({ exitCode: 0 });
        expect(JSON.parse(sameTags.stdout)).toMatchObject({ tags: ['review'], changed: false });
        expect(await runCli(fixture, ['set-tags', chatId!, '--tag', 'review', '--json'], 'controller'))
          .toEqual(sameTags);
        const parentArgs = ['set-parent', chatId!, '--clear', '--json'];
        const directParent = await runCli(fixture, parentArgs, 'controller');
        expect(directParent, directParent.stderr).toMatchObject({ exitCode: 0 });
        expect(JSON.parse(directParent.stdout)).toMatchObject({ chatId, parentChatId: null, changed: false });
        expect(await runCli(fixture, parentArgs, 'executor')).toEqual(directParent);
        const appendRow = async (runtime: 'controller' | 'executor') => {
          const result = await runCli(fixture, ['add-row', chatId!, '--color', '0ea5e9,7dd3fc',
            '--markdown', '--collapsible', '--json', 'Synthetic status note'], runtime);
          expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          const { response } = JSON.parse(result.stdout);
          expect(response).toMatchObject({
            chatId, status: 'appended', format: 'markdown', disclosure: 'collapsed',
            presentation: { style: 'custom', customStyle: { lightAccent: '#0ea5e9', darkAccent: '#7dd3fc' } },
          });
          expect(Number.isSafeInteger(response.ordinal)).toBeTrue();
          return response;
        };
        const directRow = await appendRow('controller');
        const forwardedRow = await appendRow('executor');
        expect(forwardedRow.transcriptViewId).toBe(directRow.transcriptViewId);
        expect(forwardedRow.ordinal).toBe(directRow.ordinal + 1);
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
        expect(await nativeProbe.release()).toMatchObject({ kind: 'http', status: 409, errorCode: 'CLI_CONTROLLER_CHANGED' });
        const restarted = await inspectCliContext(fixture, 'executor');
        expect(restarted.endpointGeneration).toBe(nativeProbe.snapshot.endpointGeneration);
        expect(restarted.controllerInstance).not.toBe(nativeProbe.snapshot.controllerInstance);
        const retryId = /^Request: (.+)$/m.exec(created.stderr)?.[1];
        expect(retryId).toBeDefined();
        const retry = await runCli(fixture, ['ticket', 'create', '--title', 'Synthetic executor ticket', '--project', ticket.ticket.project,
          '--request-id', retryId!, '--expected-store-id', ticket.storeId, '--json'], 'executor');
        expect(retry, retry.stderr).toMatchObject({ exitCode: 0 });
        expect(parseTicketWriteResult(JSON.parse(retry.stdout))).toEqual(ticket);
        attachment = await attach(client, terminal.terminalId, await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`));
        expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain(`"id": "${chatId}"`);
        await setExecutorCliPolicy(client, executorId, { mode: 'off' });
        expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain('HTTP 403');
        await setExecutorCliPolicy(client, executorId, { mode: 'full' });
        expect(await shellCommand(client, terminal.terminalId, attachment, command)).toContain(`"id": "${chatId}"`);
        await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'cli-shell-end' });
      } finally {
        await nativeProbe.close();
      }
    }, { executionBackend: backend, projectRoots: 'separate', namedWorkspace: 'cli-executor-integration',
      serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
  }, 90_000);
}

test.each(backendsForTrace(['remote-controller-dials']).length ? [{ named: true }, { named: false }] : [])('shared-root roles require explicit selection while children and retry prefixes retain their origin: named=$named', async ({ named }) => {
  await withIntegrationFixture('cli-controller-child-context', async (fixture) => {
    await setExecutorCliPolicy(fixture.client, fixture.client.executorId, { mode: 'full' });
    const checkAmbiguous = async () => {
      const ambiguous = await runCli(fixture, ['list', 'agents', '--json']);
      expect(ambiguous).toMatchObject({ exitCode: 3, stdout: '' });
      expect(ambiguous.stderr).toContain('both controller and executor endpoints are present');
    };
    await checkAmbiguous();
    const created = await runCli(fixture, ['ticket', 'create', '--title', 'Synthetic worker ticket', '--project', 'Synthetic project', '--json'],
      'executor');
    expect(created.exitCode).toBe(0);
    const savedTicket = parseTicketWriteResult(JSON.parse(created.stdout));
    expect(savedTicket.ticket.createdBy).toMatchObject({ kind: 'executor', executorId: fixture.client.executorId });
    const retryPrefix = /^Retry command prefix: garcon-cli (.+)$/m.exec(created.stderr)![1]!;
    const requestId = /^Request: (.+)$/m.exec(created.stderr)![1]!;
    const inventory = await fixture.client.get<TerminalListResponse>('/api/v1/terminals?executorId=local');
    const { terminal } = await fixture.client.post<TerminalCreateResponse>('/api/v1/terminals', {
      executorId: 'local', expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'controller-cli-shell',
      requestedInitialWorkingDirectory: fixture.dirs.project,
    });
    const attachment = await attach(fixture.client, terminal.terminalId, inventory);
    fixture.client.sendTerminal({ type: 'terminal-input', terminalId: terminal.terminalId, attachmentId: attachment, data: 'stty -echo\r' });
    const command = `${CONTROLLER_CLI} ticket create --title 'Synthetic controller ticket' --project 'Synthetic project' --json`;
    const output = await shellCommand(fixture.client, terminal.terminalId, attachment, command);
    expect(output).toContain('"principalMode":"local"');
    expect(output).not.toContain('"kind":"executor"');
    const retarget = `${CLI} --config-dir ${shellQuote(fixture.executionDirs.config)} --runtime executor list agents --json`;
    expect(await shellCommand(fixture.client, terminal.terminalId, attachment, retarget)).toContain('"agents":');
    await fixture.client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'controller-cli-shell-end' });
    await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true });
    await checkAmbiguous();
    const afterRestart = await runCli(fixture, ['list', 'agents', '--json'], 'controller');
    expect(afterRestart).toMatchObject({ exitCode: 0 });
    expect(JSON.parse(afterRestart.stdout).agents.length).toBeGreaterThan(0);
    const retry = await runWorkerCommand(fixture, ['bash', '-c', `${CLI} ${retryPrefix} ticket create --title 'Synthetic worker ticket' --project 'Synthetic project' --request-id ${shellQuote(requestId)} --expected-store-id ${shellQuote(savedTicket.storeId)} --json`]);
    expect(retry.exitCode).toBe(0);
    expect(parseTicketWriteResult(JSON.parse(retry.stdout))).toEqual(savedTicket);
  }, { executionBackend: 'remote-controller-dials', projectRoots: 'separate', sharedConfigRoot: true,
    ...(named ? { namedWorkspace: 'controller-child-context' } : {}), serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
}, 30_000);

test.skipIf(!backendsForTrace(['remote-executor-dials']).length)('a real permission-approved Claude tool inherits worker CLI discovery and calls back over the same channel', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('execution-cli-provider', async (fixture) => {
      const executorId = fixture.client.executorId;
      await setExecutorCliPolicy(fixture.client, executorId, { mode: 'full' });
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

test.skipIf(!backendsForTrace(['remote-controller-dials']).length)('a missing worker CLI endpoint keeps execution and terminals available without falling back to Local CLI', async () => {
  await withIntegrationFixture('execution-cli-unavailable', async (fixture) => {
    const client = fixture.client;
    const executorId = client.executorId;
    const local = await inspectCliContext(fixture, 'controller');
    expect(local.target).toBe('local');
    await checkPublication(fixture);
    await rm(join(fixture.executionDirs.workspace, '.ipc'));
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
    expect(output).toContain('CLI endpoint is absent');
    expect(output).toContain('<config-root>/executor/.ipc/cli.sock');
    expect(output).not.toContain('"agents":');
    await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'cli-unavailable-shell-end' });
  }, { executionBackend: 'remote-controller-dials', projectRoots: 'separate', namedWorkspace: 'cli-no-gateway', sharedConfigRoot: true,
    serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' },
    prepareWorkspace: ({ workspace }) => Bun.write(join(workspace, '.ipc'), 'Synthetic non-directory').then(() => undefined),
  });
}, 60_000);
