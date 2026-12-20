import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import type { ChatTitleUpdatedMessage } from '../../../contract/ws-events.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import {
  type IntegrationDirectories,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { type ChatRegistrySnapshot, restartWithSeededChat, waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

const SCRIPTED_MODEL_DEFAULTS = {
  'gpt-6.3-astra': 'low',
  'gpt-6.2-sol': 'low',
  'gpt-6.2-astra': 'low',
  'gpt-6-astra': 'low',
  'gpt-6.1-sol': 'low',
  'gpt-6-sol': 'medium',
  'gpt-6-luna': 'medium',
  'gpt-5.6-sol': 'low',
  'gpt-5.6-terra': 'medium',
  'gpt-5.6-luna': 'medium',
  'gpt-5.5': 'medium',
  'gpt-5.4': 'medium',
} as const;

describe('Codex scripted default effort model switching', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment();
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test.each([
    ['catalog', undefined],
    ['configured high', 'high'],
  ] as const)('preserves %s provider defaults', async (_label, configuredEffort) => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;

    await withIntegrationFixture('codex-scripted-default-switch', async (fixture) => {
      const chatId = fixture.newChatId();
      await runScriptedTurn({
        fixture,
        testEnvironment,
        chatId,
        model: 'gpt-6-astra',
        command: 'Start with the Astra default.',
        start: true,
        expectedEffort: configuredEffort ?? SCRIPTED_MODEL_DEFAULTS['gpt-6-astra'],
      });

      for (const model of [
        'gpt-6.2-sol', 'gpt-6.2-astra', 'gpt-6.3-astra',
        'gpt-5.5', 'gpt-6.1-sol', 'gpt-6-sol', 'gpt-6-luna', 'gpt-5.6-sol',
        'gpt-5.4', 'gpt-5.6-terra', 'gpt-5.6-luna', 'gpt-6-astra',
      ] as const) {
        const response = await fixture.client.fetch(`/api/v1/chats/model`, {
          method: 'PATCH',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ chatId, model }),
        });
        const body = await response.json();
        expect({ status: response.status, body }).toMatchObject({
          status: 200,
          body: { success: true, chatId, model },
        });

        await runScriptedTurn({
          fixture,
          testEnvironment,
          chatId,
          model,
          command: `Continue with the ${model} default.`,
          expectedEffort: configuredEffort ?? SCRIPTED_MODEL_DEFAULTS[model],
        });
      }

      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: async (directories) => {
        await testEnvironment.prepareWorkspace(directories);
        await overlayScriptedModelDefaults(directories);
        if (configuredEffort) {
          await configureReasoningEffort(directories, configuredEffort);
        }
      },
    });
  }, 120_000);

  test.each([
    ['catalog', 'turn', undefined],
    ['configured medium', 'turn', 'medium'],
    ['catalog', 'settings update', undefined],
    ['configured medium', 'settings update', 'medium'],
  ] as const)('restores %s Default after an explicit %s', async (_label, writer, configuredEffort) => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;

    await withIntegrationFixture('codex-scripted-explicit-default-switch', async (fixture) => {
      const chatId = fixture.newChatId();
      await runScriptedTurn({
        fixture,
        testEnvironment,
        chatId,
        model: 'gpt-6-astra',
        command: 'Use an explicit effort.',
        start: true,
        thinkingMode: writer === 'turn' ? 'high' : 'none',
        expectedEffort: writer === 'turn'
          ? 'high'
          : configuredEffort ?? SCRIPTED_MODEL_DEFAULTS['gpt-6-astra'],
      });
      if (writer === 'settings update') {
        for (const thinkingMode of ['high', 'none'] as const) {
          const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
            method: 'PATCH',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ chatId, thinkingMode }),
          });
          expect({ status: response.status, body: await response.json() }).toMatchObject({
            status: 200,
            body: { success: true, chatId, thinkingMode },
          });
        }
      }
      await runScriptedTurn({
        fixture,
        testEnvironment,
        chatId,
        model: 'gpt-6-astra',
        command: 'Return to the provider default.',
        thinkingMode: 'none',
        expectedEffort: configuredEffort ?? SCRIPTED_MODEL_DEFAULTS['gpt-6-astra'],
      });

      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: async (directories) => {
        await testEnvironment.prepareWorkspace(directories);
        await overlayScriptedModelDefaults(directories);
        if (configuredEffort) {
          await configureReasoningEffort(directories, configuredEffort);
        }
      },
    });
  }, 120_000);

  test('limits Persistent to Astra 6.3 and restores Default on the next turn', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    await withIntegrationFixture('codex-scripted-persistent', async (fixture) => {
      const chatId = fixture.newChatId();
      const before = testEnvironment.model.requests().length;
      expect(await rejectionOf(fixture.client.startChat({
        ...liveCodexStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'Invalid effort.' }),
        model: 'gpt-6.2-astra',
        thinkingMode: 'persistent',
      }))).toMatchObject({ status: 422, body: { errorCode: 'VALIDATION_FAILED' } });
      expect(await rejectionOf(fixture.client.getChatSnapshot(chatId))).toMatchObject({ status: 404 });
      expect(testEnvironment.model.requests()).toHaveLength(before);

      const turn = { fixture, testEnvironment, chatId, model: 'gpt-6.3-astra' } as const;
      await runScriptedTurn({
        ...turn,
        command: 'Work on this task.',
        start: true,
        thinkingMode: 'persistent',
        expectedEffort: 'disabled',
        expectedRequestText: 'Be extremely persistent.',
      });
      const rejected = await fixture.client.fetch('/api/v1/chats/model', {
        method: 'PATCH',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ chatId, model: 'gpt-6.2-astra' }),
      });
      expect(rejected.status).toBe(422);
      expect((await fixture.client.listChats()).sessions.find(({ id }) => id === chatId))
        .toMatchObject({ model: turn.model, thinkingMode: 'persistent' });
      await runScriptedTurn({ ...turn, command: 'Use the default.', expectedEffort: 'low' });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: { ...testEnvironment.serverEnvironment, OPENAI_API_KEY: 'garcon-scripted-catalog-key' },
      prepareWorkspace: (directories) => testEnvironment.prepareWorkspace(directories, {
        useFixtureModelCatalog: false,
      }),
    });
  }, 120_000);

  test.each(['handoff', 'resume', 'fork', 'schedule', 'generation'] as const)(
    'rejects incompatible Persistent %s before committing changes', async (operation) => {
      if (!environment) throw new Error('Scripted Codex environment was not initialized.');
      const testEnvironment = environment;
      await withIntegrationFixture(`codex-persistent-${operation}`, async (fixture) => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const projectPath = fixture.executionDirs.project;
        const valid = { executorId: client.executorId, agentId: 'codex', model: 'gpt-6.3-astra', thinkingMode: 'persistent' } as const;
        const invalid = { ...valid, model: 'gpt-6.2-astra' };
        const rejected = async (request: Promise<unknown>) => {
          expect(await rejectionOf(request)).toMatchObject({ status: 422 });
        };
        if (operation === 'generation') {
          await client.updateSettings({ ui: { chatTitle: valid } });
          const file = join(fixture.dirs.workspace, 'project-settings.json');
          const before = await readFile(file, 'utf8');
          await rejected(client.updateSettings({ ui: { chatTitle: invalid } }));
          expect(await readFile(file, 'utf8')).toBe(before);
          return;
        }
        if (operation === 'schedule') {
          const start = liveCodexStartRequest({ chatId, projectPath, command: 'Seed.' });
          const firstRunAtUtc = new Date(Math.ceil((Date.now() + 3_600_000) / 60_000) * 60_000).toISOString();
          await rejected(client.createScheduledPrompt({ expectedRevision: 0, scheduledPrompt: {
            schedule: { type: 'recurring', firstRunAtUtc, intervalMinutes: 60, endAtUtc: null },
            target: { type: 'new-chat', ...invalid, projectPath, permissionMode: 'default',
              apiProviderId: null, modelEndpointId: null, modelProtocol: null,
              agentSettingsById: { codex: start.agentSettings! }, tags: [], preambleChoice: { mode: 'defaults' } },
            prompt: 'Invalid schedule.',
          } }));
          expect((await client.getScheduledPrompts()).prompts).toEqual([]);
          return;
        }
        for (const inherited of operation === 'handoff' ? [false] : [false, true]) {
          const source = inherited ? fixture.newChatId() : chatId;
          const agent = fixture.directAgents.openAi;
          if (operation === 'handoff') {
            const seed = await client.startDirectChat({ chatId: source, content: 'Seed.', projectPath, agent });
            await client.waitForTurnTerminal(source, seed.turnId);
            await client.waitForProcessing(source, false);
          } else {
            await runScriptedTurn({ fixture, testEnvironment, chatId: source, start: true, command: 'Seed.',
              model: inherited ? valid.model : 'gpt-6.2-sol', thinkingMode: inherited ? 'persistent' : 'none',
              expectedEffort: inherited ? 'disabled' : 'low' });
          }
          const binding = () => waitForPersistedNativeSession({ directories: fixture.dirs, chatId: source,
            agentId: operation === 'handoff' ? agent.agentId : 'codex' });
          const override = inherited ? { model: invalid.model } : { thinkingMode: valid.thinkingMode };
          if (operation === 'fork') {
            await binding();
            const registry: ChatRegistrySnapshot = await Bun.file(join(fixture.dirs.workspace, 'chats.json')).json();
            await restartWithSeededChat(fixture, source, {
              ...registry.sessions[source]!, ...override,
            });
          }
          const before = await binding();
          const history = await fixture.client.getMessages(source);
          const turn = { command: 'Must not run.', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID() };
          if (operation === 'handoff') {
            const { chat } = await client.getChatSnapshot(source);
            await rejected(client.runChat({ ...turn, chatId: source, handoff: {
              expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch, target: { ...invalid, projectPath },
            } }));
          } else if (operation === 'fork') {
            const forkId = fixture.newChatId();
            await rejected(fixture.client.forkRunChat({
              ...turn, sourceChatId: source, chatId: forkId, expectedSource: await fixture.client.captureForkSource(source),
            }));
            expect(await rejectionOf(fixture.client.getChatSnapshot(forkId))).toMatchObject({ status: 404 });
          } else {
            await rejected(client.runChat({ ...turn, ...override, chatId: source }));
          }
          expect(await binding()).toEqual(before);
          expect((await fixture.client.getMessages(source)).messages).toEqual(history.messages);
        }
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment: { ...testEnvironment.serverEnvironment, OPENAI_API_KEY: 'garcon-scripted-catalog-key' },
        prepareWorkspace: (dirs) => testEnvironment.prepareWorkspace(dirs, { useFixtureModelCatalog: false }),
      });
    }, 120_000,
  );

  test('uses bundled metadata to preserve Sol, Astra and Terra Ultra semantics', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;

    await withIntegrationFixture('codex-scripted-sol-ultra', async (fixture) => {
      for (const [model, ultraEffort] of [
        ['gpt-6.3-astra', 'xhigh'],
        ['gpt-6.2-sol', 'xhigh'],
        ['gpt-6.2-astra', 'xhigh'],
        ['gpt-6.1-sol', 'xhigh'],
        ['gpt-6.1-terra', 'xhigh'],
        ['gpt-6-sol', 'max'],
      ] as const) {
        await runScriptedTurn({
          fixture,
          testEnvironment,
          chatId: fixture.newChatId(),
          model,
          command: 'Use maximum reasoning without automatic delegation.',
          start: true,
          thinkingMode: 'max',
          expectedEffort: 'max',
          unexpectedRequestText: 'Proactive multi-agent delegation is active.',
        });
        await runScriptedTurn({
          fixture,
          testEnvironment,
          chatId: fixture.newChatId(),
          model,
          command: 'Use the highest effort.',
          start: true,
          observeStartupPreferences: model === 'gpt-6-sol',
          thinkingMode: 'ultra',
          expectedEffort: ultraEffort,
          expectedRequestText: 'Proactive multi-agent delegation is active.',
        });
      }

      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: {
        ...testEnvironment.serverEnvironment,
        OPENAI_API_KEY: 'garcon-scripted-catalog-key',
      },
      prepareWorkspace: (directories) => testEnvironment.prepareWorkspace(directories, {
        useFixtureModelCatalog: false,
      }),
    });
  }, 120_000);

  test.each([
    ['gpt-6.3-astra', 'catalog', undefined],
    ['gpt-6.3-astra', 'configured medium', 'medium'],
    ['gpt-6.1-terra', 'catalog', undefined],
    ['gpt-6.1-terra', 'configured medium', 'medium'],
    ['gpt-6.2-sol', 'catalog', undefined],
    ['gpt-6.2-sol', 'configured medium', 'medium'],
    ['gpt-6.2-astra', 'catalog', undefined],
    ['gpt-6.2-astra', 'configured medium', 'medium'],
  ] as const)('preserves %s %s Default with published metadata', async (nativeModel, _label, configuredEffort) => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;

    await withIntegrationFixture('codex-scripted-native-model-default', async (fixture) => {
      const chatId = fixture.newChatId();
      const defaultEffort = configuredEffort ?? 'low';
      const turnOptions = {
        fixture,
        testEnvironment,
        chatId,
        model: nativeModel,
      };
      const runNativeTurn = (thinkingMode: 'none' | 'max') => runScriptedTurn({
        ...turnOptions,
        command: `Continue with ${nativeModel} ${thinkingMode}.`,
        thinkingMode,
        expectedEffort: thinkingMode === 'max' ? 'max' : defaultEffort,
      });

      await runScriptedTurn({
        ...turnOptions,
        command: `Start with ${nativeModel} Default.`,
        start: true,
        expectedEffort: defaultEffort,
      });
      await runNativeTurn('max');
      await runNativeTurn('none');

      for (const thinkingMode of ['high', 'none'] as const) {
        const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
          method: 'PATCH',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ chatId, thinkingMode }),
        });
        expect({ status: response.status, body: await response.json() }).toMatchObject({
          status: 200,
          body: { success: true, chatId, thinkingMode },
        });
      }
      await runNativeTurn('none');

      for (const [model, expectedEffort] of [
        ['gpt-6-sol', configuredEffort ?? 'medium'],
        [nativeModel, defaultEffort],
      ] as const) {
        const response = await fixture.client.fetch('/api/v1/chats/model', {
          method: 'PATCH',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ chatId, model }),
        });
        expect(response.status).toBe(200);
        await runScriptedTurn({
          fixture,
          testEnvironment,
          chatId,
          model,
          command: `Continue with ${model} Default.`,
          expectedEffort,
        });
      }
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: {
        ...testEnvironment.serverEnvironment,
        OPENAI_API_KEY: 'garcon-scripted-native-catalog-key',
      },
      prepareWorkspace: async (directories) => {
        await testEnvironment.prepareWorkspace(directories, { useFixtureModelCatalog: false });
        if (configuredEffort) await configureReasoningEffort(directories, configuredEffort);
      },
    });
  }, 120_000);

  test('uses CODEX_API_KEY metadata for one-shot GPT-6 Sol Ultra queries', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const title = `SCRIPTED_SOL_TITLE_${crypto.randomUUID()}`;

    await withIntegrationFixture('codex-scripted-sol-ultra-title', async (fixture) => {
      await fixture.client.updateSettings({
        ui: {
          chatTitle: {
            executorId: fixture.client.executorId,
            enabled: false,
            agentId: 'codex',
            model: 'gpt-6-sol',
            apiProviderId: null,
            modelEndpointId: null,
            modelProtocol: null,
            thinkingMode: 'ultra',
          },
        },
      });
      const chatId = fixture.newChatId();
      await runScriptedTurn({
        fixture,
        testEnvironment,
        chatId,
        model: 'gpt-5.4',
        command: 'Create a source conversation for title generation.',
        start: true,
        thinkingMode: 'high',
        expectedEffort: 'high',
      });

      const requestIndex = testEnvironment.model.requests().length;
      testEnvironment.model.scriptTurn([codexAssistantMessage(title)]);
      const titleCursor = fixture.client.markEvents();
      expect(await fixture.client.generateChatTitle({
        chatId,
        message: 'A conversation about one-shot Codex metadata.',
      })).toMatchObject({ success: true, title });
      if (process.env.GARCON_TEST_TRACE_DIR) {
        await fixture.client.waitForEvent(
          (event): event is ChatTitleUpdatedMessage =>
            event.type === 'chat-title-updated' && event.chatId === chatId && event.title === title,
          'generated chat title publication', { afterIndex: titleCursor },
        );
      }

      const request = testEnvironment.model.requests()[requestIndex]?.body;
      expect(readReasoningEffort(request)).toBe('max');
      expect(JSON.stringify(request)).toContain('Proactive multi-agent delegation is active.');
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: {
        ...testEnvironment.serverEnvironment,
        CODEX_API_KEY: 'garcon-scripted-codex-exec-key',
      },
      prepareWorkspace: (directories) => testEnvironment.prepareWorkspace(directories, {
        useFixtureModelCatalog: false,
      }),
    });
  }, 120_000);
});

async function runScriptedTurn(options: {
  fixture: Parameters<Parameters<typeof withIntegrationFixture>[1]>[0];
  testEnvironment: ScriptedCodexTestEnvironment;
  chatId: string;
  model: keyof typeof SCRIPTED_MODEL_DEFAULTS | 'gpt-6.1-terra';
  command: string;
  start?: boolean;
  observeStartupPreferences?: boolean;
  thinkingMode?: 'none' | 'high' | 'max' | 'ultra' | 'persistent';
  expectedEffort: string;
  expectedRequestText?: string;
  unexpectedRequestText?: string;
}): Promise<void> {
  const {
    fixture,
    testEnvironment,
    chatId,
    model,
    command,
    start = false,
    thinkingMode = 'none',
  } = options;
  const reply = `SCRIPTED_${model}_${crypto.randomUUID()}`;
  const requestIndex = testEnvironment.model.requests().length;
  testEnvironment.model.scriptTurn([codexAssistantMessage(reply)]);
  const cursor = fixture.client.markEvents();
  let turn;
  if (start) {
    const request = {
      ...liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command,
      }),
      model,
      thinkingMode,
    };
    turn = options.observeStartupPreferences && process.env.GARCON_TEST_TRACE_DIR
      ? await startAndObserveStartupPreferences(fixture.client, request)
      : await fixture.client.startChat(request);
  } else {
    turn = await fixture.client.runChat({ ...liveCodexRunRequest({ chatId, command }), model, thinkingMode });
  }
  await waitForVisibleResponse({
    fixture,
    chatId,
    turnId: turn.turnId,
    marker: reply,
    afterIndex: cursor,
  });

  const request = testEnvironment.model.requests()[requestIndex]?.body;
  expect(request?.model).toBe(model);
  expect(readReasoningEffort(request)).toBe(options.expectedEffort);
  if (options.expectedRequestText) {
    expect(JSON.stringify(testEnvironment.model.requests()[requestIndex]?.body)).toContain(
      options.expectedRequestText,
    );
  }
  if (options.unexpectedRequestText) {
    expect(JSON.stringify(testEnvironment.model.requests()[requestIndex]?.body)).not.toContain(
      options.unexpectedRequestText,
    );
  }
}

function readReasoningEffort(body: unknown): unknown {
  if (body === null || typeof body !== 'object') return undefined;
  const reasoning = Reflect.get(body, 'reasoning');
  if (reasoning === null || typeof reasoning !== 'object') return undefined;
  return Reflect.get(reasoning, 'effort');
}

async function overlayScriptedModelDefaults(directories: IntegrationDirectories): Promise<void> {
  const catalogPath = join(directories.home, '.codex', 'live-models.json');
  const catalog = JSON.parse(await readFile(catalogPath, 'utf8')) as {
    models: Array<Record<string, unknown>>;
  };
  const template = catalog.models[0];
  if (!template) throw new Error('Scripted Codex model catalog is empty.');
  catalog.models = Object.entries(SCRIPTED_MODEL_DEFAULTS).map(([slug, effort], priority) => ({
    ...template,
    slug,
    display_name: slug,
    description: `Scripted ${slug} model.`,
    default_reasoning_level: effort,
    supported_reasoning_levels: ['low', 'medium', 'high', 'xhigh', 'max', 'ultra'].map((supportedEffort) => ({
      effort: supportedEffort,
      description: `${supportedEffort} effort`,
    })),
    priority,
  }));
  await writeFile(catalogPath, JSON.stringify(catalog), { mode: 0o600 });
}

async function configureReasoningEffort(
  directories: IntegrationDirectories,
  effort: string,
): Promise<void> {
  const configPath = join(directories.home, '.codex', 'config.toml');
  const config = await readFile(configPath, 'utf8');
  await writeFile(configPath, `model_reasoning_effort = "${effort}"\n${config}`);
}
