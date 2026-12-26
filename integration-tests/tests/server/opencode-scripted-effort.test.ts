import { readFile, writeFile } from 'node:fs/promises';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { ThinkingMode } from '../../../contract/chat-modes.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import {
  withIntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  expectFinished,
  LIVE_TURN_TIMEOUT_MS,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  OPENCODE_TEST_REASONING_MODEL,
  OPENCODE_TEST_REASONING_MODEL_ID,
  OPENCODE_TEST_PROVIDER,
  openCodePaths,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

const describeOnLinux = process.platform === 'linux' ? describe : describe.skip;

describeOnLinux('scripted OpenCode thinking effort', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment({ reasoningModel: true });
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('carries a declared effort mode onto the provider request', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('EFFORT_HIGH_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-effort-declared', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('EFFORT_HIGH_PROMPT'),
        model: OPENCODE_TEST_REASONING_MODEL,
        thinkingMode: 'high',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(1);
      expect(requests[0]?.body.model).toBe('fake-reasoning');
      expect(requests[0]?.body.reasoning_effort).toBe('high');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('steps an above-ceiling effort down to the highest declared variant', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('EFFORT_MAX_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-effort-downgrade', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('EFFORT_MAX_PROMPT'),
        model: OPENCODE_TEST_REASONING_MODEL,
        thinkingMode: 'max',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(1);
      expect(requests[0]?.body.reasoning_effort).toBe('high');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('omits the reasoning control for the default none mode', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('EFFORT_NONE_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-effort-none', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('EFFORT_NONE_PROMPT'),
        model: OPENCODE_TEST_REASONING_MODEL,
        thinkingMode: 'none',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(1);
      expect('reasoning_effort' in (requests[0]?.body ?? {})).toBe(false);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  const configuredReasoningCases: {
    name: string;
    modelConfig: Record<string, unknown>;
    thinkingMode: ThinkingMode;
    reasoningEffort: string | undefined;
  }[] = [
    {
      name: 'uses the configured effort ceiling instead of default variants',
      modelConfig: { capabilities: { reasoning: { supported: true, effort: ['low'] } } },
      thinkingMode: 'max',
      reasoningEffort: 'low',
    },
    {
      name: 'preserves configured variant overrides over generated reasoning options',
      modelConfig: {
        capabilities: { reasoning: { supported: true, effort: ['low', 'medium'] } },
        variants: [{ id: 'medium', body: { reasoning_effort: 'low' } }],
      },
      thinkingMode: 'high',
      reasoningEffort: 'low',
    },
    {
      name: 'omits effort when model reasoning is disabled',
      modelConfig: { capabilities: { reasoning: { supported: false } } },
      thinkingMode: 'high',
      reasoningEffort: undefined,
    },
    {
      name: 'selects the explicit none variant from the native effort list',
      modelConfig: { capabilities: { reasoning: { supported: true, effort: ['none', 'low'] } } },
      thinkingMode: 'none',
      reasoningEffort: 'none',
    },
  ];

  for (const scenario of configuredReasoningCases) {
    test(scenario.name, async () => {
      const testEnvironment = requireEnvironment();
      const reply = marker('CONFIGURED_EFFORT_REPLY');
      testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

      await withIntegrationFixture('opencode-effort-configured', async (fixture) => {
        if (scenario.thinkingMode === 'none') {
          const catalog = await fixture.client.listAgentCatalog();
          expect(catalog.agents.find((agent) => agent.id === 'opencode')?.models
            .some((model) => model.value === OPENCODE_TEST_REASONING_MODEL)).toBe(true);
        }
        const requestCursor = testEnvironment.model.markRequests();
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: marker('CONFIGURED_EFFORT_PROMPT'),
          model: OPENCODE_TEST_REASONING_MODEL,
          thinkingMode: scenario.thinkingMode,
        }));
        await waitForVisibleResponse({
          fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor,
        });
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);

        const requests = testEnvironment.model.requestsSince(requestCursor);
        expect(requests).toHaveLength(1);
        expect(requests[0]?.body.model).toBe(OPENCODE_TEST_REASONING_MODEL_ID);
        expect(requests[0]?.body.reasoning_effort).toBe(scenario.reasoningEffort);
        testEnvironment.model.assertSettled();
      }, withScriptedOpenCode(scenario.modelConfig));
    }, 120_000);
  }
});

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(modelConfig?: Record<string, unknown>): IntegrationFixtureOptions {
  const testEnvironment = requireEnvironment();
  return {
    ...testEnvironment,
    async prepareWorkspace(directories) {
      await testEnvironment.prepareWorkspace(directories);
      if (!modelConfig) return;
      const configPath = openCodePaths(directories).config;
      const config = JSON.parse(await readFile(configPath, 'utf8'));
      const provider = config.provider[OPENCODE_TEST_PROVIDER];
      const configured = {
        agents: { title: { disabled: true }, summary: { disabled: true } },
        providers: {
          [OPENCODE_TEST_PROVIDER]: {
            name: provider.name,
            package: provider.npm,
            settings: provider.options,
            models: {
              [OPENCODE_TEST_REASONING_MODEL_ID]: {
                name: 'Garcon Fake Reasoning',
                limit: { context: 100_000, output: 10_000 },
                ...modelConfig,
              },
            },
          },
        },
      };
      await writeFile(configPath, JSON.stringify(configured), { mode: 0o600 });
    },
  };
}

function marker(label: string): string {
  return `${label}-${crypto.randomUUID()}`;
}
