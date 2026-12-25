import { expect, test } from 'bun:test';
import { mkdir, readFile, readdir, rename, rmdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { userContents } from '../../support/chat-assertions.js';
import {
  type CodexLedgerObservation,
  codexLedgerPath,
} from '../../support/codex-ledger-probe.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  type IntegrationFixtureOptions,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { type ChatRegistrySnapshot, waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  type ScriptedCodexTestEnvironment,
  startScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';

const PROBE_MODULE = fileURLToPath(new URL('../../support/codex-ledger-probe.ts', import.meta.url));
const INITIAL_MODEL = 'integration-codex-model';
const CHANGED_MODEL = 'registry-save-failure-model';
const INITIAL_SETTINGS = { model: INITIAL_MODEL, thinkingMode: 'low', permissionMode: 'default' } as const;
const CHANGED_PERMISSION = { ...INITIAL_SETTINGS, permissionMode: 'bypassPermissions' } as const;

type ExpectedSettings = typeof INITIAL_SETTINGS | typeof CHANGED_PERMISSION;

interface RegistryFault {
  readonly committedPath: string;
  restore(): Promise<void>;
}

function codexSettingsProbe(environment: ScriptedCodexTestEnvironment): IntegrationFixtureOptions & {
  setLedger(path: string): Promise<void>;
  observed(): Promise<CodexLedgerObservation[]>;
} {
  const binary = environment.serverEnvironment.GARCON_CODEX_CLI;
  if (!binary) throw new Error('Scripted Codex did not resolve the pinned CLI.');
  let root = '';
  return {
    serverEnvironment: environment.serverEnvironment,
    resolveServerEnvironment(directories) {
      root = join(directories.root, 'registry-save-codex-probe');
      return { GARCON_CODEX_CLI: join(root, 'codex') };
    },
    async prepareWorkspace(directories) {
      await environment.prepareWorkspace(directories);
      const catalogPath = join(directories.home, '.codex', 'live-models.json');
      const catalog = JSON.parse(await readFile(catalogPath, 'utf8')) as {
        models: Array<Record<string, unknown>>;
      };
      const template = catalog.models[0];
      if (!template) throw new Error('Scripted Codex model catalog is empty.');
      catalog.models = [INITIAL_MODEL, CHANGED_MODEL].map((slug, priority) => ({
        ...template,
        slug,
        display_name: `Synthetic ${slug}`,
        default_reasoning_level: 'low',
        supported_reasoning_levels: [
          { effort: 'low', description: 'Synthetic low effort' },
          { effort: 'high', description: 'Synthetic high effort' },
        ],
        priority,
      }));
      await writeFile(catalogPath, JSON.stringify(catalog), { mode: 0o600 });
      await mkdir(root);
      await writeFile(join(root, 'codex'), [
        `#!${process.execPath}`,
        `import { runCodexLedgerProbe } from ${JSON.stringify(PROBE_MODULE)};`,
        `process.exit(await runCodexLedgerProbe(${JSON.stringify(binary)}, ${JSON.stringify(root)}));`,
        '',
      ].join('\n'), { mode: 0o700 });
    },
    setLedger(path) {
      return writeFile(join(root, 'ledger-address'), path);
    },
    async observed() {
      return (await readFile(join(root, 'ledger-observations.jsonl'), 'utf8'))
        .trim().split('\n').filter(Boolean).map(line => JSON.parse(line) as CodexLedgerObservation);
    },
  };
}

async function registryEntry(path: string, chatId: string) {
  const registry = JSON.parse(await readFile(path, 'utf8')) as ChatRegistrySnapshot;
  const entry = registry.sessions[chatId];
  if (!entry) throw new Error(`Chat ${chatId} is missing from the committed registry.`);
  return entry;
}

async function expectClientDiskAgreement(
  client: GarconTestClient,
  chatId: string,
  registryPath: string,
  expected: ExpectedSettings,
): Promise<void> {
  expect((await client.getChatSnapshot(chatId, 0)).chat).toMatchObject(expected);
  expect((await client.listChats()).sessions.find(chat => chat.id === chatId)).toMatchObject(expected);
  expect(await registryEntry(registryPath, chatId)).toMatchObject(expected);
}

async function makeRegistryUnwritable(fixture: IntegrationFixture): Promise<RegistryFault> {
  const registryPath = join(fixture.dirs.workspace, 'chats.json');
  const committedPath = join(fixture.dirs.root, 'committed-chats.json');
  await rename(registryPath, committedPath);
  await mkdir(registryPath);
  return {
    committedPath,
    async restore() {
      await rmdir(registryPath);
      await rename(committedPath, registryPath);
    },
  };
}

async function expectNoRegistryWriteLeftovers(fixture: IntegrationFixture): Promise<void> {
  const names = await readdir(fixture.dirs.workspace);
  expect(names.filter(name => name.startsWith('.chats.json.') || name.startsWith('chats.json.corrupt-')))
    .toEqual([]);
}

function expectNoSettingsPublication(
  observer: GarconTestClient,
  chatId: string,
  eventIndex: number,
): void {
  expect(observer.eventsSince(eventIndex).filter(event => event.type === 'chat-list-refresh-requested'
    && event.chatId === chatId && event.reason === 'execution-settings-updated')).toEqual([]);
}

async function expectRejectedSettingsPatch(
  observer: GarconTestClient,
  chatId: string,
  request: Promise<unknown>,
  eventIndex: number,
): Promise<void> {
  expect(await rejectionOf(request)).toMatchObject({
    status: 500,
    body: { success: false, errorCode: 'INTERNAL_ERROR', retryable: true },
  });
  await observer.ping();
  expectNoSettingsPublication(observer, chatId, eventIndex);
}

function providerTurns(observations: readonly CodexLedgerObservation[]): CodexLedgerObservation[] {
  return observations.filter(observation => observation.method === 'turn/start');
}

function providerActivations(observations: readonly CodexLedgerObservation[]): CodexLedgerObservation[] {
  return observations.filter(observation => observation.method === 'thread/start'
    || observation.method === 'thread/resume');
}

function expectProviderActivation(
  observation: CodexLedgerObservation | undefined,
  expected: ExpectedSettings,
): void {
  expect(observation?.params).toMatchObject({
    model: expected.model,
    approvalPolicy: 'never',
    sandbox: expected.permissionMode === 'bypassPermissions' ? 'danger-full-access' : 'workspace-write',
  });
}

function carriesAccessUpdate(observation: CodexLedgerObservation): boolean {
  const params = observation.params;
  return observation.method === 'thread/settings/update' && params !== null
    && typeof params === 'object'
    && (Object.hasOwn(params, 'sandboxPolicy') || Object.hasOwn(params, 'permissions'));
}

function expectSameDefaultProviderThread(
  initial: CodexLedgerObservation | undefined,
  trace: readonly CodexLedgerObservation[],
): void {
  if (!initial?.threadId) throw new Error('The initial Codex turn has no thread identity.');
  const turns = providerTurns(trace);
  expect(turns).toHaveLength(1);
  expect(turns[0]?.threadId).toBe(initial.threadId);
  expect(turns[0]?.pid).toBe(initial.pid);
  expect(trace.filter(observation => observation.method === 'process/spawn')).toEqual([]);
  for (const activation of providerActivations(trace)) {
    expectProviderActivation(activation, INITIAL_SETTINGS);
  }
  expect(providerActivations(trace)).toEqual([]);
  expect(trace.filter(carriesAccessUpdate)).toEqual([]);
}

function expectProviderTurn(
  observation: CodexLedgerObservation | undefined,
  expected: ExpectedSettings,
  command: string,
): void {
  expect(observation?.params).toMatchObject({
    model: expected.model,
    effort: expected.thinkingMode,
    approvalPolicy: 'never',
  });
  expect(observation?.params).not.toHaveProperty('sandboxPolicy');
  expect(observation?.params).not.toHaveProperty('permissions');
  expect(JSON.stringify(observation?.params)).toContain(command);
}

async function startInitialTurn(
  fixture: IntegrationFixture,
  environment: ScriptedCodexTestEnvironment,
  probe: ReturnType<typeof codexSettingsProbe>,
  chatId: string,
): Promise<void> {
  const command = 'Establish the initial scripted registry settings.';
  const reply = 'Synthetic initial registry settings reply.';
  await probe.setLedger(codexLedgerPath(fixture.dirs.workspace, chatId));
  environment.model.scriptTurn([codexAssistantMessage(reply)]);
  const cursor = fixture.client.markEvents();
  const started = await fixture.client.startChat({
    ...liveCodexStartRequest({
      chatId,
      projectPath: fixture.executionDirs.project,
      command,
      permissionMode: INITIAL_SETTINGS.permissionMode,
    }),
    model: INITIAL_SETTINGS.model,
    thinkingMode: INITIAL_SETTINGS.thinkingMode,
  });
  await waitForVisibleResponse({
    fixture, chatId, turnId: started.turnId, marker: reply, afterIndex: cursor,
  });
  await fixture.client.waitForProcessing(chatId, false);
  await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'codex' });
  const observations = await probe.observed();
  expectProviderTurn(providerTurns(observations).at(-1), INITIAL_SETTINGS, command);
  expectProviderActivation(providerActivations(observations).at(-1), INITIAL_SETTINGS);
  expect(environment.model.requests().at(-1)?.body).toMatchObject({
    model: INITIAL_SETTINGS.model,
    reasoning: { effort: INITIAL_SETTINGS.thinkingMode },
  });
  await expectClientDiskAgreement(
    fixture.client,
    chatId,
    join(fixture.dirs.workspace, 'chats.json'),
    INITIAL_SETTINGS,
  );
}

async function runInheritedTurn(
  fixture: IntegrationFixture,
  environment: ScriptedCodexTestEnvironment,
  probe: ReturnType<typeof codexSettingsProbe>,
  chatId: string,
  command: string,
  reply: string,
  registryPath: string,
  expected: ExpectedSettings,
): Promise<{ observations: CodexLedgerObservation[]; turnId: string }> {
  const requestIndex = environment.model.markRequests();
  const observationIndex = (await probe.observed()).length;
  environment.model.scriptTurn([codexAssistantMessage(reply)]);
  const cursor = fixture.client.markEvents();
  const started = await fixture.client.runChat({
    chatId,
    command,
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
  });
  await waitForVisibleResponse({
    fixture, chatId, turnId: started.turnId, marker: reply, afterIndex: cursor,
  });
  await fixture.client.waitForProcessing(chatId, false);
  const requests = environment.model.requestsSince(requestIndex);
  expect(requests).toHaveLength(1);
  expect(requests[0]?.body).toMatchObject({
    model: expected.model,
    reasoning: { effort: expected.thinkingMode },
  });
  expect(requests[0]?.lastUserText).toContain(command);
  const observations = (await probe.observed()).slice(observationIndex);
  const turns = providerTurns(observations);
  expect(turns).toHaveLength(1);
  expectProviderTurn(turns[0], expected, command);
  await expectClientDiskAgreement(fixture.client, chatId, registryPath, expected);
  return { observations, turnId: started.turnId };
}

test('a failed model save fences the next turn and restart restores the last published settings', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const probe = codexSettingsProbe(environment);
  try {
    await withIntegrationFixture('registry-save-failure-model', async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await startInitialTurn(fixture, environment, probe, chatId);
      const observer = await fixture.connectObserver('registry-save-model-observer');
      const eventIndex = observer.markEvents();
      const beforeFault = await probe.observed();
      const initialTurn = providerTurns(beforeFault).at(-1);
      if (!initialTurn?.threadId) throw new Error('The initial Codex turn has no thread identity.');
      const observationIndex = beforeFault.length;
      const fault = await makeRegistryUnwritable(fixture);
      try {
        await expectRejectedSettingsPatch(
          observer,
          chatId,
          client.patch('/api/v1/chats/model', { chatId, model: CHANGED_MODEL }),
          eventIndex,
        );
        await expectNoRegistryWriteLeftovers(fixture);
        await expectClientDiskAgreement(client, chatId, fault.committedPath, INITIAL_SETTINGS);
        await expectClientDiskAgreement(observer, chatId, fault.committedPath, INITIAL_SETTINGS);
        const updates = (await probe.observed()).slice(observationIndex)
          .filter(observation => observation.method === 'thread/settings/update');
        expect(updates).toHaveLength(1);
        expect(updates[0]?.params).toMatchObject({
          threadId: initialTurn.threadId,
          model: CHANGED_MODEL,
          effort: INITIAL_SETTINGS.thinkingMode,
        });

        const requestCount = environment.model.requests().length;
        const turnCount = providerTurns(await probe.observed()).length;
        const blockedCommand = 'This turn must wait for confirmed registry settings.';
        expect(await rejectionOf(client.runChat({
          chatId,
          command: blockedCommand,
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
        }))).toMatchObject({
          status: 409,
          body: {
            errorCode: 'SESSION_BUSY',
            error: expect.stringContaining('Re-select the permission mode'),
            retryable: false,
          },
        });
        expect(environment.model.requests()).toHaveLength(requestCount);
        expect(providerTurns(await probe.observed())).toHaveLength(turnCount);
        expect(userContents((await client.getMessages(chatId)).messages)).not.toContain(blockedCommand);
        await expectClientDiskAgreement(client, chatId, fault.committedPath, INITIAL_SETTINGS);
        await observer.ping();
        expectNoSettingsPublication(observer, chatId, eventIndex);
        await expectNoRegistryWriteLeftovers(fixture);
      } finally {
        await fault.restore();
      }

      await fixture.restartGarcon();
      await expectClientDiskAgreement(
        fixture.client,
        chatId,
        join(fixture.dirs.workspace, 'chats.json'),
        INITIAL_SETTINGS,
      );
      const restarted = await runInheritedTurn(
        fixture,
        environment,
        probe,
        chatId,
        'Run with the last published model after restart.',
        'Synthetic restarted model settings reply.',
        join(fixture.dirs.workspace, 'chats.json'),
        INITIAL_SETTINGS,
      );
      expectProviderActivation(providerActivations(restarted.observations).at(-1), INITIAL_SETTINGS);
      environment.model.assertSettled();
    }, probe);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('a failed permission save keeps the next turn and restart on the published mode', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const probe = codexSettingsProbe(environment);
  try {
    await withIntegrationFixture('registry-save-failure-permission', async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await startInitialTurn(fixture, environment, probe, chatId);
      const observer = await fixture.connectObserver('registry-save-permission-observer');
      const eventIndex = observer.markEvents();
      const beforeFault = await probe.observed();
      const initialTurn = providerTurns(beforeFault).at(-1);
      const observationIndex = beforeFault.length;
      const fault = await makeRegistryUnwritable(fixture);
      try {
        await expectRejectedSettingsPatch(
          observer,
          chatId,
          client.patch('/api/v1/chats/execution-settings', {
            chatId,
            permissionMode: CHANGED_PERMISSION.permissionMode,
          }),
          eventIndex,
        );
        await expectNoRegistryWriteLeftovers(fixture);
        await expectClientDiskAgreement(client, chatId, fault.committedPath, INITIAL_SETTINGS);
        await expectClientDiskAgreement(observer, chatId, fault.committedPath, INITIAL_SETTINGS);
        expect((await probe.observed()).slice(observationIndex)
          .filter(observation => observation.method === 'thread/settings/update')).toEqual([]);
        const continued = await runInheritedTurn(
          fixture,
          environment,
          probe,
          chatId,
          'Run with the last published permission mode.',
          'Synthetic unchanged permission mode reply.',
          fault.committedPath,
          INITIAL_SETTINGS,
        );
        expectSameDefaultProviderThread(
          initialTurn,
          (await probe.observed()).slice(observationIndex),
        );
        expect((await observer.waitForTurnTerminal(chatId, continued.turnId, { afterIndex: eventIndex })).type)
          .toBe('agent-run-finished');
        await observer.ping();
        expectNoSettingsPublication(observer, chatId, eventIndex);
        await expectNoRegistryWriteLeftovers(fixture);
      } finally {
        await fault.restore();
      }

      await fixture.restartGarcon();
      await expectClientDiskAgreement(
        fixture.client,
        chatId,
        join(fixture.dirs.workspace, 'chats.json'),
        INITIAL_SETTINGS,
      );
      const restarted = await runInheritedTurn(
        fixture,
        environment,
        probe,
        chatId,
        'Run with the published permission mode after restart.',
        'Synthetic restarted permission mode reply.',
        join(fixture.dirs.workspace, 'chats.json'),
        INITIAL_SETTINGS,
      );
      expectProviderActivation(providerActivations(restarted.observations).at(-1), INITIAL_SETTINGS);
      environment.model.assertSettled();
    }, probe);
  } finally {
    await environment.dispose();
  }
}, 120_000);
