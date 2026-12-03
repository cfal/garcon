import { performance } from 'node:perf_hooks';
import {
  generationModelTestConfigurationKey,
  type GenerationModelTestResponse,
  type GenerationTestTarget,
} from '../../../../../common/generation-test-contracts.js';
import { AgentCallError, isUnsupportedSingleQueryThinkingMode } from '@garcon/server-agent-interface';
import type { AgentRegistryServiceContract } from '../agents/registry.js';
import { DomainError } from '../../common/domain-error.js';
import { createLogger } from '../../common/log.js';
import type { SettingsStore } from './store.js';
import { resolveGenerationContextForSelection } from './generation-config-source.ts';
import { resolveEffectiveGenerationConfig } from './generation-effective.js';
import {
  createGenerationRequestSignal,
  GENERATION_PROVIDER_TIMEOUT_MS,
  isGenerationTimeoutError,
} from './generation-limits.js';

const GENERATION_TEST_PROMPT = 'Reply with exactly OK. Do not use tools.';
const logger = createLogger('settings:generation-model-test');

type GenerationModelTestErrorCode =
  | 'GENERATION_TEST_UNAVAILABLE'
  | 'GENERATION_TEST_CONFIGURATION_CHANGED'
  | 'GENERATION_TEST_UNSUPPORTED_EFFORT'
  | 'GENERATION_TEST_UNSAFE_AGENT'
  | 'GENERATION_TEST_EMPTY_RESPONSE'
  | 'GENERATION_TEST_TIMEOUT'
  | 'GENERATION_TEST_FAILED';

export class GenerationModelTestError extends DomainError {
  constructor(
    code: GenerationModelTestErrorCode,
    message: string,
    status: number,
    retryable = false,
    options?: ErrorOptions,
  ) {
    super(code, message, status, retryable, options);
    this.name = 'GenerationModelTestError';
  }
}

function classifyGenerationModelTestError(error: unknown): GenerationModelTestError {
  if (error instanceof GenerationModelTestError) return error;
  // A reconnecting executor holds the query, which fails undispatched if the
  // executor does not return in time.
  if ((error instanceof DomainError && error.code === 'EXECUTOR_UNAVAILABLE')
    || (error instanceof AgentCallError && error.outcome === 'not-dispatched'
      && (error.code === 'UNAVAILABLE' || error.code === 'EXECUTOR_BUSY'))) {
    return new GenerationModelTestError('GENERATION_TEST_UNAVAILABLE', 'The selected executor is unavailable.', 503, true, { cause: error });
  }
  if (isUnsupportedSingleQueryThinkingMode(error)) {
    return new GenerationModelTestError(
      'GENERATION_TEST_UNSUPPORTED_EFFORT',
      'This agent cannot use the selected effort for one-shot generation.',
      422,
      false,
      { cause: error },
    );
  }
  if (isGenerationTimeoutError(error)) {
    return new GenerationModelTestError(
      'GENERATION_TEST_TIMEOUT',
      'The model test timed out.',
      504,
      true,
      { cause: error },
    );
  }
  return new GenerationModelTestError(
    'GENERATION_TEST_FAILED',
    'Model test failed. Check the provider, model, protocol, and effort.',
    502,
    true,
    { cause: error },
  );
}

export async function testGenerationModel(input: {
  target: GenerationTestTarget;
  configurationKey: string;
  settings: Pick<SettingsStore, 'getUiSettings'>;
  agents: AgentRegistryServiceContract;
  signal?: AbortSignal;
}): Promise<GenerationModelTestResponse> {
  const startedAt = performance.now();
  const generationSignal = createGenerationRequestSignal(input.signal);
  let config: ReturnType<typeof resolveEffectiveGenerationConfig> | null = null;
  try {
    const ui = input.settings.getUiSettings() ?? {};
    const persisted = ui[input.target];
    const persistedConfigurationKey = generationModelTestConfigurationKey(
      persisted && typeof persisted === 'object' ? persisted : {},
    );
    const generationContext = await resolveGenerationContextForSelection(
      input.agents,
      persisted,
      generationSignal,
    );
    config = resolveEffectiveGenerationConfig({ persisted, ...generationContext });

    const currentUi = input.settings.getUiSettings() ?? {};
    const currentPersisted = currentUi[input.target];
    if (generationModelTestConfigurationKey(
      currentPersisted && typeof currentPersisted === 'object' ? currentPersisted : {},
    ) !== persistedConfigurationKey) {
      throw new GenerationModelTestError(
        'GENERATION_TEST_CONFIGURATION_CHANGED',
        'Generation settings changed before the test started.',
        409,
      );
    }

    if (!config.agentId || !config.model || (config.source === 'auto' && !config.enabled)) {
      throw new GenerationModelTestError(
        'GENERATION_TEST_UNAVAILABLE',
        'No generation model is configured or ready.',
        409,
      );
    }
    if (generationModelTestConfigurationKey(config) !== input.configurationKey) {
      throw new GenerationModelTestError(
        'GENERATION_TEST_CONFIGURATION_CHANGED',
        'Generation settings changed before the test started.',
        409,
      );
    }
    if (
      input.target === 'promptRefinement'
      && input.agents.singleQueryRunsToolsWithoutPermission(config.agentId, config.executorId)
    ) {
      throw new GenerationModelTestError(
        'GENERATION_TEST_UNSAFE_AGENT',
        'This agent cannot safely refine untrusted prompt text.',
        422,
      );
    }

    generationSignal.throwIfAborted();
    const output = await input.agents.runSingleQuery(GENERATION_TEST_PROMPT, {
      executorId: config.executorId,
      agentId: config.agentId,
      model: config.model,
      permissionMode: 'plan',
      thinkingMode: config.thinkingMode,
      apiProviderId: config.apiProviderId,
      modelEndpointId: config.modelEndpointId,
      modelProtocol: config.modelProtocol,
      timeoutMs: GENERATION_PROVIDER_TIMEOUT_MS,
      signal: generationSignal,
    });

    if (!output.trim()) {
      throw new GenerationModelTestError(
        'GENERATION_TEST_EMPTY_RESPONSE',
        'The model returned an empty response.',
        502,
        true,
      );
    }

    const durationMs = Math.round(performance.now() - startedAt);
    logger.info('generation model test completed', {
      target: input.target,
      agentId: config.agentId,
      model: config.model,
      thinkingMode: config.thinkingMode,
      durationMs,
      outcome: 'success',
    });
    return { success: true, target: input.target, durationMs };
  } catch (error) {
    const durationMs = Math.round(performance.now() - startedAt);
    const failure = classifyGenerationModelTestError(error);
    const outcome = failure.code
      .toLowerCase()
      .replace('generation_test_', '')
      .replaceAll('_', '-');
    logger.warn('generation model test failed', {
      target: input.target,
      agentId: config?.agentId ?? 'unresolved',
      model: config?.model ?? 'unresolved',
      thinkingMode: config?.thinkingMode ?? 'none',
      durationMs,
      outcome,
    });
    throw failure;
  }
}
