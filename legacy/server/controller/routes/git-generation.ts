import type { AgentRegistryServiceContract } from '../agents/registry.js';
import type { SettingsStore } from '../settings/store.js';
import { isApiProviderId, type ApiProtocol } from '../../../../contract/api-providers.js';
import { isAgentId } from '../../../../contract/agents.js';
import { isThinkingMode } from '../../../../contract/chat-modes.js';
import { isExecutorId, LOCAL_EXECUTOR_ID } from '../../../../contract/executors.js';
import { validateGitRequest } from '../../../../contract/git-request-validation.js';
import { generateCommitMessageForFiles } from '../git/commit-generation.js';
import { resolveEffectiveGenerationUiConfig } from '../settings/generation-effective.js';
import { resolveGenerationContextForSelection } from '../settings/generation-config-source.js';
import { createGenerationRequestSignal } from '../settings/generation-limits.js';
import { DomainError } from '../../common/domain-error.js';
import { withJsonBody } from '../lib/json-route.js';
import { jsonError, jsonErrorFromUnknown } from '../../common/http-error.js';
import { asJsonBody, type JsonBody } from './route-helpers.js';
import { executorIdFromValue } from './executor-target.js';
import { gitRouteFailure, type GitServiceResolver } from './git-executor-service.js';
import { assertGitBodyUrl, validateGitHttpFields } from './git-request-fields.js';

const GENERATION_FIELDS = ['generationExecutorId', 'agentId', 'model', 'apiProviderId', 'modelEndpointId', 'modelProtocol', 'thinkingMode', 'customPrompt'];

function hasOwn(source: unknown, key: string): source is Record<string, unknown> {
  return Boolean(source) && Object.prototype.hasOwnProperty.call(source, key);
}

function optionalId(value: unknown): string | null {
  return isApiProviderId(value) ? value : null;
}

function optionalProtocol(value: unknown): ApiProtocol | null {
  return value === 'openai-compatible' || value === 'anthropic-messages' ? value : null;
}

function hasGenerationRoutingOverride(input: Record<string, unknown>): boolean {
  return ['generationExecutorId', 'agentId', 'model', 'apiProviderId', 'modelEndpointId', 'modelProtocol'].some((key) => hasOwn(input, key));
}

function completeGenerationOverride(input: Record<string, unknown>, executorId: string) {
  const { agentId, model, apiProviderId, modelEndpointId } = input;
  if (!isAgentId(agentId) || typeof model !== 'string' || !model.trim()
    || (apiProviderId != null && !isApiProviderId(apiProviderId))
    || (modelEndpointId != null && !isApiProviderId(modelEndpointId))
    || ((apiProviderId != null) !== (modelEndpointId != null))) {
    throw new DomainError(
      'VALIDATION_FAILED',
      'An explicit generation target requires an agent, a model, and both provider and endpoint IDs if either is set.',
      400,
    );
  }
  return {
    executorId, agentId, model,
    apiProviderId: apiProviderId ?? null,
    modelEndpointId: modelEndpointId ?? null,
    modelProtocol: optionalProtocol(input.modelProtocol),
    thinkingMode: 'none' as const,
  };
}

function nonEmptyString(value: unknown): string | null {
  return typeof value === 'string' && value.length > 0 ? value : null;
}

function stringArray(value: unknown): string[] | null {
  return Array.isArray(value) && value.every(item => typeof item === 'string' && item.length > 0) ? value : null;
}

function gitRouteError(error: string, status = 400): Response { return jsonError(error, status); }

export function createGitGenerationRoute(agents: AgentRegistryServiceContract, settings: SettingsStore, resolveGit: GitServiceResolver) {
  return withJsonBody(async (body: JsonBody, request: Request): Promise<Response> => {
    try {
      assertGitBodyUrl(request);
      const input = asJsonBody(body);
      const project = nonEmptyString(input.project);
      const files = stringArray(input.files);
      if (!project || !files || files.length === 0) {
        return gitRouteError('Missing required parameters: project and files.', 400);
      }
      validateGitHttpFields('collectCommitMessageContext', input, GENERATION_FIELDS);
      validateGitRequest('collectCommitMessageContext', { projectPath: project, files });
      const routingExecutor = hasGenerationRoutingOverride(input) ? executorIdFromValue(input.generationExecutorId) : null;
      const persisted = (await settings?.getUiSettings?.())?.commitMessage;
      const savedIsRemote = isExecutorId(persisted?.executorId) && persisted.executorId !== LOCAL_EXECUTOR_ID;
      const explicit = routingExecutor !== null && (routingExecutor !== LOCAL_EXECUTOR_ID || savedIsRemote)
        ? completeGenerationOverride(input, routingExecutor)
        : null;
      if (hasOwn(input, 'agentId') && !isAgentId(input.agentId)) {
        return gitRouteError('Invalid agent.', 400);
      }
      if (hasOwn(input, 'thinkingMode') && !isThinkingMode(input.thinkingMode)) {
        return gitRouteError('Invalid reasoning effort.', 400);
      }

      const generationSignal = createGenerationRequestSignal(request.signal);
      const modelConfig = explicit ?? resolveEffectiveGenerationUiConfig({
        persisted,
        ...await resolveGenerationContextForSelection(agents, persisted, generationSignal),
      });
      const executorId = routingExecutor ?? modelConfig.executorId;
      const agentId = hasOwn(input, 'agentId') && isAgentId(input.agentId) ? input.agentId : modelConfig.agentId;
      const model = hasOwn(input, 'model') ? (typeof input.model === 'string' ? input.model : '') : typeof modelConfig.model === 'string' ? modelConfig.model : '';
      const apiProviderId = hasOwn(input, 'apiProviderId') ? optionalId(input.apiProviderId) : (modelConfig.apiProviderId ?? null);
      const modelEndpointId = hasOwn(input, 'modelEndpointId') ? optionalId(input.modelEndpointId) : (modelConfig.modelEndpointId ?? null);
      const modelProtocol = hasOwn(input, 'modelProtocol') ? optionalProtocol(input.modelProtocol) : (modelConfig.modelProtocol ?? null);
      const customPrompt = hasOwn(input, 'customPrompt')
        ? typeof input.customPrompt === 'string'
          ? input.customPrompt
          : ''
        : typeof persisted?.customPrompt === 'string'
          ? persisted.customPrompt
          : '';
      const useCommonDirPrefix = persisted?.useCommonDirPrefix === true;
      const selectedThinkingMode = hasOwn(input, 'thinkingMode') && isThinkingMode(input.thinkingMode)
        ? input.thinkingMode
        : routingExecutor !== null
          ? 'none'
          : modelConfig.thinkingMode;
      let thinkingMode = selectedThinkingMode;
      if (agentId) {
        try {
          agents.assertAgentAvailable(agentId, executorId);
          if (hasOwn(input, 'thinkingMode')) {
            agents.assertExecutionModeSelectionSupported(agentId, { thinkingMode: selectedThinkingMode, executorId });
          }
          thinkingMode = agents.normalizeThinkingModeForAgent(agentId, selectedThinkingMode, executorId);
        } catch (error) {
          return jsonErrorFromUnknown(error);
        }
      }

      const repository = await resolveGit(executorIdFromValue(input.executorId));
      const result = await generateCommitMessageForFiles(agents, repository, {
        executorId,
        projectPath: project,
        files,
        agentId,
        model,
        apiProviderId,
        modelEndpointId,
        modelProtocol,
        thinkingMode,
        customPrompt,
        useCommonDirPrefix,
        signal: generationSignal,
      });
      return Response.json(result);
    } catch (error) { return gitRouteFailure(error); }
  });
}
