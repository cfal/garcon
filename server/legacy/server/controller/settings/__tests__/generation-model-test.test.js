import { beforeEach, describe, expect, it, mock } from 'bun:test';
import {
  AGENT_UNSUPPORTED_SINGLE_QUERY_THINKING_MODE,
  AgentCallError,
  AgentIntegrationError,
} from '@garcon/server-agent-interface';

import {
  GenerationModelTestError,
  testGenerationModel,
} from '../generation-model-test.js';
import { generationModelTestConfigurationKey } from '../../../../../../common/generation-test-contracts.js';

const titleConfigurationKey = generationModelTestConfigurationKey({
  agentId: 'direct-openai-compatible',
  model: 'glm-5.2',
  apiProviderId: 'alibaba',
  modelEndpointId: 'alibaba-openai',
  modelProtocol: 'openai-compatible',
  thinkingMode: 'max',
});

const commitConfigurationKey = generationModelTestConfigurationKey({
  agentId: 'codex',
  model: 'gpt-5.5',
  thinkingMode: 'low',
});

const refinementConfigurationKey = generationModelTestConfigurationKey({
  agentId: 'amp',
  model: 'smart',
  thinkingMode: 'none',
});

function createHarness() {
  const runSingleQuery = mock(() => Promise.resolve('OK'));
  return {
    settings: {
      getUiSettings: mock(() => ({
        chatTitle: {
          agentId: 'direct-openai-compatible',
          model: 'glm-5.2',
          apiProviderId: 'alibaba',
          modelEndpointId: 'alibaba-openai',
          modelProtocol: 'openai-compatible',
          thinkingMode: 'max',
        },
        commitMessage: {
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'low',
        },
        promptRefinement: {
          agentId: 'amp',
          model: 'smart',
          thinkingMode: 'none',
        },
      })),
    },
    agents: {
      getAgentAuthStatusMap: mock(() => Promise.resolve({})),
      getAgentReadinessMap: mock(() => Promise.resolve({})),
      getAgentCatalogEntries: mock(() => Promise.resolve([
        {
          id: 'direct-openai-compatible',
          models: [{ value: 'glm-5.2', label: 'GLM 5.2' }],
        },
        {
          id: 'codex',
          models: [{ value: 'gpt-5.5', label: 'GPT-5.5' }],
        },
      ])),
      runSingleQuery,
      singleQueryRunsToolsWithoutPermission: mock(() => false),
    },
    runSingleQuery,
  };
}

describe('testGenerationModel', () => {
  let harness;

  beforeEach(() => {
    harness = createHarness();
  });

  it('tests title settings with exact routing, effort, prompt, and timeout', async () => {
    const result = await testGenerationModel({
      target: 'chatTitle',
      configurationKey: titleConfigurationKey,
      settings: harness.settings,
      agents: harness.agents,
    });

    expect(result).toMatchObject({ success: true, target: 'chatTitle' });
    expect(result.durationMs).toBeGreaterThanOrEqual(0);
    expect(harness.runSingleQuery).toHaveBeenCalledWith('Reply with exactly OK. Do not use tools.', {
      executorId: 'local',
      agentId: 'direct-openai-compatible',
      model: 'glm-5.2',
      permissionMode: 'plan',
      thinkingMode: 'max',
      apiProviderId: 'alibaba',
      modelEndpointId: 'alibaba-openai',
      modelProtocol: 'openai-compatible',
      timeoutMs: 110_000,
      signal: expect.any(AbortSignal),
    });
    const [, options] = harness.runSingleQuery.mock.calls[0];
    expect(options).not.toHaveProperty('cwd');
    expect(options).not.toHaveProperty('projectPath');
    expect(harness.agents.getAgentAuthStatusMap).not.toHaveBeenCalled();
    expect(harness.agents.getAgentReadinessMap).not.toHaveBeenCalled();
    expect(harness.agents.getAgentCatalogEntries).not.toHaveBeenCalled();
  });

  it('resolves commit settings independently', async () => {
    await testGenerationModel({
      target: 'commitMessage',
      configurationKey: commitConfigurationKey,
      settings: harness.settings,
      agents: harness.agents,
    });

    expect(harness.runSingleQuery).toHaveBeenCalledWith(
      'Reply with exactly OK. Do not use tools.',
      expect.objectContaining({
        agentId: 'codex',
        model: 'gpt-5.5',
        thinkingMode: 'low',
      }),
    );
  });

  it.each(['chatTitle', 'agentSwitchCompaction', 'commitMessage', 'promptRefinement'])('tests %s on the explicit executor without discovery or fallback', async (target) => {
    const executorId = '22222222-2222-4222-8222-222222222222';
    const config = { executorId, agentId: 'codex', model: 'synthetic-model', thinkingMode: 'none' };
    harness.settings.getUiSettings.mockImplementation(() => ({ [target]: config }));
    const input = { target, configurationKey: generationModelTestConfigurationKey(config), settings: harness.settings, agents: harness.agents };
    await testGenerationModel(input);
    expect(harness.runSingleQuery.mock.calls[0][1]).toMatchObject({ executorId, agentId: 'codex', model: 'synthetic-model' });
    harness.runSingleQuery.mockImplementationOnce(async () => { throw new Error('Executor offline'); });
    await expect(testGenerationModel(input)).rejects.toMatchObject({ code: 'GENERATION_TEST_FAILED' });
    expect(harness.runSingleQuery.mock.calls.map(([, options]) => options.executorId)).toEqual([executorId, executorId]);
    expect(harness.agents.getAgentCatalogEntries).not.toHaveBeenCalled();
    expect(harness.agents.getAgentAuthStatusMap).not.toHaveBeenCalled();
  });

  it('Auto discovers and invokes only Local', async () => {
    harness.settings.getUiSettings.mockImplementation(() => ({}));
    harness.agents.getAgentAuthStatusMap.mockImplementation(async () => ({ codex: { authenticated: true } }));
    harness.agents.getAgentCatalogEntries.mockImplementation(async () => [{
      id: 'codex', models: [{ value: 'synthetic-model', label: 'Synthetic' }], generation: { priority: 1, model: 'synthetic-model' },
    }]);
    await testGenerationModel({
      target: 'chatTitle', configurationKey: generationModelTestConfigurationKey({ agentId: 'codex', model: 'synthetic-model' }),
      settings: harness.settings, agents: harness.agents,
    });
    expect(harness.agents.getAgentCatalogEntries.mock.calls).toEqual([[]]);
    expect(harness.agents.getAgentAuthStatusMap.mock.calls).toEqual([[]]);
    expect(harness.runSingleQuery.mock.calls[0][1].executorId).toBe('local');
  });

  it('tests a safe prompt refinement target independently', async () => {
    await testGenerationModel({
      target: 'promptRefinement',
      configurationKey: refinementConfigurationKey,
      settings: harness.settings,
      agents: harness.agents,
    });

    expect(harness.runSingleQuery).toHaveBeenCalledWith(
      'Reply with exactly OK. Do not use tools.',
      expect.objectContaining({ agentId: 'amp', model: 'smart' }),
    );
  });

  it('rejects an unsafe prompt refinement target before provider invocation', async () => {
    harness.agents.singleQueryRunsToolsWithoutPermission.mockImplementation(() => true);

    await expect(testGenerationModel({
      target: 'promptRefinement',
      configurationKey: refinementConfigurationKey,
      settings: harness.settings,
      agents: harness.agents,
    })).rejects.toMatchObject({
      code: 'GENERATION_TEST_UNSAFE_AGENT',
      status: 422,
      retryable: false,
    });
    expect(harness.runSingleQuery).not.toHaveBeenCalled();
  });

  it('reports unavailable when automatic resolution finds no ready agent', async () => {
    harness.settings.getUiSettings.mockImplementation(() => ({}));

    await expect(testGenerationModel({
      target: 'chatTitle',
      configurationKey: '',
      settings: harness.settings,
      agents: harness.agents,
    })).rejects.toMatchObject({
      code: 'GENERATION_TEST_UNAVAILABLE',
      status: 409,
      retryable: false,
    });
    expect(harness.runSingleQuery).not.toHaveBeenCalled();
  });

  it('classifies request cancellation during automatic discovery as a timeout', async () => {
    harness.settings.getUiSettings.mockImplementation(() => ({}));
    let markDiscoveryStarted;
    const discoveryStarted = new Promise((resolve) => {
      markDiscoveryStarted = resolve;
    });
    harness.agents.getAgentAuthStatusMap.mockImplementation(() => {
      markDiscoveryStarted();
      return new Promise(() => {});
    });
    harness.agents.getAgentCatalogEntries.mockImplementation(() => new Promise(() => {}));
    const controller = new AbortController();

    const test = testGenerationModel({
      target: 'chatTitle',
      configurationKey: '',
      settings: harness.settings,
      agents: harness.agents,
      signal: controller.signal,
    });
    await discoveryStarted;
    controller.abort(new DOMException('request cancelled', 'AbortError'));

    await expect(test).rejects.toMatchObject({
      code: 'GENERATION_TEST_TIMEOUT',
      status: 504,
    });
    expect(harness.runSingleQuery).not.toHaveBeenCalled();
  });

  it('maps empty, unsupported-effort, timeout, and provider failures safely', async () => {
    const cases = [
      {
        failure: '',
        code: 'GENERATION_TEST_EMPTY_RESPONSE',
        status: 502,
      },
      {
        failure: new AgentIntegrationError(
          'OPERATION_UNSUPPORTED',
          'amp does not support explicit one-shot effort high.',
          false,
          AGENT_UNSUPPORTED_SINGLE_QUERY_THINKING_MODE,
        ),
        code: 'GENERATION_TEST_UNSUPPORTED_EFFORT',
        status: 422,
      },
      {
        failure: new DOMException('aborted with provider details', 'AbortError'),
        code: 'GENERATION_TEST_TIMEOUT',
        status: 504,
      },
      {
        failure: new Error('secret provider response'),
        code: 'GENERATION_TEST_FAILED',
        status: 502,
      },
      {
        failure: new AgentCallError('not-dispatched', 'The executor did not reconnect in time.'),
        code: 'GENERATION_TEST_UNAVAILABLE',
        status: 503,
      },
      {
        failure: new AgentCallError('not-dispatched', 'Executor busy', 'EXECUTOR_BUSY'),
        code: 'GENERATION_TEST_UNAVAILABLE',
        status: 503,
      },
    ];

    for (const testCase of cases) {
      harness.runSingleQuery.mockImplementationOnce(() => {
        if (typeof testCase.failure === 'string') return Promise.resolve(testCase.failure);
        return Promise.reject(testCase.failure);
      });

      try {
        await testGenerationModel({
          target: 'chatTitle',
          configurationKey: titleConfigurationKey,
          settings: harness.settings,
          agents: harness.agents,
        });
        throw new Error('Expected generation model test to fail');
      } catch (error) {
        expect(error).toBeInstanceOf(GenerationModelTestError);
        expect(error.code).toBe(testCase.code);
        expect(error.status).toBe(testCase.status);
        expect(error.message).not.toContain('secret');
        expect(error.message).not.toContain('provider details');
      }
    }
  });

  it('does not classify provider messages containing timeout as transport timeouts', async () => {
    harness.runSingleQuery.mockImplementationOnce(() =>
      Promise.reject(new Error('Provider rejected the timeout option')),
    );

    await expect(testGenerationModel({
      target: 'chatTitle',
      configurationKey: titleConfigurationKey,
      settings: harness.settings,
      agents: harness.agents,
    })).rejects.toMatchObject({
      code: 'GENERATION_TEST_FAILED',
      status: 502,
    });
  });

  it('classifies a Direct Anthropic effort rejection as a provider failure', async () => {
    const config = {
      agentId: 'direct-anthropic-compatible',
      model: 'reasoning-model',
      apiProviderId: 'acme',
      modelEndpointId: 'acme-anthropic',
      modelProtocol: 'anthropic-messages',
      thinkingMode: 'max',
    };
    harness.settings.getUiSettings.mockImplementation(() => ({ chatTitle: config }));
    harness.runSingleQuery.mockImplementationOnce(() =>
      Promise.reject(new Error('provider rejected output_config.effort')),
    );

    await expect(testGenerationModel({
      target: 'chatTitle',
      configurationKey: generationModelTestConfigurationKey(config),
      settings: harness.settings,
      agents: harness.agents,
    })).rejects.toMatchObject({
      code: 'GENERATION_TEST_FAILED',
      status: 502,
    });
  });

  it('rejects a stale displayed configuration before sending a provider request', async () => {
    await expect(testGenerationModel({
      target: 'chatTitle',
      configurationKey: 'stale-configuration',
      settings: harness.settings,
      agents: harness.agents,
    })).rejects.toMatchObject({
      code: 'GENERATION_TEST_CONFIGURATION_CHANGED',
      status: 409,
    });
    expect(harness.runSingleQuery).not.toHaveBeenCalled();
  });

  it('rejects settings that change while automatic discovery is running', async () => {
    let currentUi = {};
    harness.settings.getUiSettings.mockImplementation(() => currentUi);
    let resolveAuth;
    let markDiscoveryStarted;
    const discoveryStarted = new Promise((resolve) => {
      markDiscoveryStarted = resolve;
    });
    harness.agents.getAgentAuthStatusMap.mockImplementation(() => {
      markDiscoveryStarted();
      return new Promise((resolve) => {
        resolveAuth = resolve;
      });
    });
    harness.agents.getAgentCatalogEntries.mockImplementation(() => Promise.resolve([]));

    const test = testGenerationModel({
      target: 'chatTitle',
      configurationKey: generationModelTestConfigurationKey({
        agentId: 'codex',
        model: 'gpt-5.5',
        thinkingMode: 'none',
      }),
      settings: harness.settings,
      agents: harness.agents,
    });
    await discoveryStarted;
    currentUi = {
      chatTitle: {
        agentId: 'claude',
        model: 'opus',
        thinkingMode: 'high',
      },
    };
    resolveAuth({ codex: { authenticated: true } });

    await expect(test).rejects.toMatchObject({
      code: 'GENERATION_TEST_CONFIGURATION_CHANGED',
      status: 409,
    });
    expect(harness.runSingleQuery).not.toHaveBeenCalled();
  });
});
