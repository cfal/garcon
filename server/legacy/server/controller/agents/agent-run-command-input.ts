import type {
  AgentHandoffRequest,
  AgentRunCommandRequest,
  ForkRunCommandRequest,
} from '../../../../../common/chat-command-contracts.js';
import type { RunAgentTurnOptions } from './session-types.js';
import type { UserMessagePresentation } from '../../../../../common/chat-types.js';

export interface NormalizedAgentRunCommandInput {
  readonly chatId: string;
  readonly transcriptViewId?: string;
  readonly command: string;
  readonly images?: RunAgentTurnOptions['images'];
  readonly options: RunAgentTurnOptions;
  readonly expectedAgentId?: string;
  readonly expectedAgentOwnershipEpoch?: string;
  readonly tagsToAdd?: string[];
  readonly permissionFallbackPolicy?: 'require-explicit-bypass';
  readonly handoff?: AgentHandoffRequest;
  readonly userMessagePresentation?: UserMessagePresentation;
}

export function runOptionsForCommand(
  input: AgentRunCommandRequest | ForkRunCommandRequest,
): RunAgentTurnOptions {
  return {
    ...('questionReply' in input && input.questionReply ? { questionReply: input.questionReply } : {}),
    ...(input.model === undefined ? {} : { model: input.model }),
    ...(input.permissionMode === undefined ? {} : { permissionMode: input.permissionMode }),
    ...(input.thinkingMode === undefined ? {} : { thinkingMode: input.thinkingMode }),
    ...(input.agentSettings === undefined ? {} : { agentSettings: input.agentSettings }),
    ...(input.apiProviderId === undefined ? {} : { apiProviderId: input.apiProviderId }),
    ...(input.modelEndpointId === undefined ? {} : { modelEndpointId: input.modelEndpointId }),
    ...(input.modelProtocol === undefined ? {} : { modelProtocol: input.modelProtocol }),
  };
}

export function agentRunCommandPayload(
  input: NormalizedAgentRunCommandInput,
  clientMessageId: string,
): Record<string, unknown> {
  const options = input.handoff ? undefined : input.options;
  return {
    chatId: input.chatId,
    transcriptViewId: input.transcriptViewId,
    excludedResendOrdinals: input.options.excludedResendOrdinals,
    clientMessageId,
    command: input.command,
    images: input.images,
    permissionMode: options?.permissionMode,
    thinkingMode: options?.thinkingMode,
    agentSettings: options?.agentSettings,
    model: options?.model,
    apiProviderId: options?.apiProviderId,
    modelEndpointId: options?.modelEndpointId,
    modelProtocol: options?.modelProtocol,
    expectedAgentId: input.expectedAgentId,
    expectedAgentOwnershipEpoch: input.expectedAgentOwnershipEpoch,
    tagsToAdd: input.tagsToAdd,
    permissionFallbackPolicy: input.permissionFallbackPolicy,
    handoff: input.handoff,
    userMessagePresentation: input.userMessagePresentation ?? null,
    questionReply: options?.questionReply ?? null,
  };
}
