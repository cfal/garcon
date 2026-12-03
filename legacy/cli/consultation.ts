import crypto from 'node:crypto';
import type { AgentTurnReceipt } from '@garcon/contract/agent-turn-receipt';
import type {
  AgentRunCommandRequest,
  AgentTurnCommandResponse,
  StartChatCommandResponse,
  StartChatCommandRequest,
} from '@garcon/contract/chat-command-contracts';
import { createClientChatId } from '@garcon/contract/client-chat-id';
import { effectiveExecutorId } from '@garcon/contract/executors';
import type { ChatSnapshotResponse } from '@garcon/contract/chat-snapshot';
import type {
  UpdateChatTitleRequest,
  UpdateChatTitleResponse,
} from '@garcon/contract/chat-title-contracts';
import type { ModelCatalogResponse } from '@garcon/contract/model-catalog';
import type { RemoteSettingsSnapshot } from '@garcon/contract/settings';
import type { CommandTagMutationOutcome } from '@garcon/contract/chat-tag-mutations';
import { normalizeTags } from '@garcon/contract/tags';
import type { CliInvocation, StartAsyncCliInvocation } from './args.js';
import {
  resolveModelSelection,
  resolveHandoffSelection,
  resolveStartSelection,
  validateExplicitModes,
} from './catalog-selection.js';
import { CliError } from './errors.js';
import { GarconHttpError } from './garcon-client.js';
import type { CliOutput } from './output.js';
import {
  pollTurnReceipt,
  type ReceiptClient,
  type ReceiptPollerDependencies,
} from './receipt-poller.js';
import { writeTerminalResult } from './terminal-receipt.js';

export interface ConsultationClient extends ReceiptClient {
  readonly defaultExecutorId: string;
  getChatSnapshot(
    chatId: string,
    messageLimit: number,
    signal?: AbortSignal,
  ): Promise<ChatSnapshotResponse>;
  getModelCatalog(agentId: string, signal?: AbortSignal, executorId?: string): Promise<ModelCatalogResponse>;
  getSettings(signal?: AbortSignal): Promise<RemoteSettingsSnapshot>;
  startChat(request: StartChatCommandRequest, signal?: AbortSignal): Promise<StartChatCommandResponse>;
  runChat(request: AgentRunCommandRequest, signal?: AbortSignal): Promise<AgentTurnCommandResponse>;
  updateChatTitle(
    request: UpdateChatTitleRequest,
    signal?: AbortSignal,
  ): Promise<UpdateChatTitleResponse>;
}

export interface ConsultationDependencies {
  createId?: () => string;
  createChatId?: () => string;
  poller?: ReceiptPollerDependencies;
}

const START_CHAT_ID_ATTEMPTS = 3;

// The cli tag records creation provenance only. Every started chat receives it;
// resumes, resume-async, steer, and stop never add it.
function startTags(additionalTags: readonly string[] | undefined): string[] {
  return normalizeTags(['cli', ...(additionalTags ?? [])]);
}

function resumeTags(additionalTags: readonly string[] | undefined): string[] | undefined {
  const tags = normalizeTags(additionalTags ?? []).filter((tag) => tag !== 'cli');
  return tags.length === 0 ? undefined : tags;
}

export function reportTagMutationOutcome(
  outcome: CommandTagMutationOutcome | undefined,
  output: CliOutput,
): void {
  if (!outcome || outcome.status === 'applied') return;
  if (outcome.status === 'not-applied') {
    output.diagnostic(
      'The run was accepted, but its requested tags were not saved. Add the tags separately; do not resubmit the run.',
    );
    return;
  }
  output.diagnostic(
    "The run was accepted, but its requested tags could not be confirmed. Check the chat's saved tags before adding them separately; do not resubmit the run.",
  );
}

export type ConsultationTitleUpdate =
  | { readonly status: 'not-requested' }
  | { readonly status: 'succeeded'; readonly response: UpdateChatTitleResponse }
  | { readonly status: 'failed'; readonly error: unknown };

export interface ConsultationResult {
  readonly accepted: AgentTurnCommandResponse | StartChatCommandResponse;
  readonly titleUpdate: ConsultationTitleUpdate;
  readonly turnReceipt: AgentTurnReceipt;
}

async function submitStart(
  invocation: Extract<CliInvocation, { kind: 'start' }> | StartAsyncCliInvocation,
  prompt: string,
  client: ConsultationClient,
  signal: AbortSignal | undefined,
  createId: () => string,
  createChatId: () => string,
): Promise<StartChatCommandResponse> {
  const executorId = invocation.executorId ?? client.defaultExecutorId;
  const [catalog, settings] = await Promise.all([
    client.getModelCatalog(invocation.agentId, signal, executorId),
    client.getSettings(signal),
  ]);
  const selection = resolveStartSelection(catalog, settings, {
    agentId: invocation.agentId,
    model: invocation.model,
    providerId: invocation.providerId,
    endpointId: invocation.endpointId,
    permissionMode: invocation.permissionMode,
    thinkingMode: invocation.thinkingMode,
  });
  let lastCollision: GarconHttpError | undefined;
  for (let attempt = 0; attempt < START_CHAT_ID_ATTEMPTS; attempt += 1) {
    const request: StartChatCommandRequest = {
      origin: 'cli',
      clientRequestId: createId(),
      clientMessageId: createId(),
      chatId: createChatId(),
      ...(invocation.parentChatId === undefined
        ? {}
        : { parentChatId: invocation.parentChatId }),
      agentId: invocation.agentId,
      executorId,
      projectPath: invocation.cwd,
      ...selection,
      command: prompt,
      tags: startTags(invocation.additionalTags),
      ...(invocation.orderedPreambleIds === undefined
        ? {}
        : { orderedPreambleIds: invocation.orderedPreambleIds }),
      ...(invocation.userMessagePresentation === undefined
        ? {}
        : { userMessagePresentation: invocation.userMessagePresentation }),
    };
    try {
      return await client.startChat(request, signal);
    } catch (error) {
      if (!(error instanceof GarconHttpError) || error.errorCode !== 'CHAT_ID_COLLISION') {
        throw error;
      }
      lastCollision = error;
    }
  }
  throw new CliError(
    'submission',
    `could not allocate a unique chat ID after ${START_CHAT_ID_ATTEMPTS} attempts`,
    3,
    { cause: lastCollision },
  );
}

async function updateRequestedTitle(
  invocation: Pick<CliInvocation | StartAsyncCliInvocation, 'title'>,
  chatId: string,
  client: ConsultationClient,
  signal?: AbortSignal,
): Promise<UpdateChatTitleResponse | null> {
  if (invocation.title !== undefined) {
    return client.updateChatTitle({ chatId, title: invocation.title }, signal);
  }
  return null;
}

async function settleRequestedTitle(
  invocation: Pick<CliInvocation | StartAsyncCliInvocation, 'title'>,
  chatId: string,
  client: ConsultationClient,
  signal?: AbortSignal,
): Promise<ConsultationTitleUpdate> {
  if (invocation.title === undefined) return { status: 'not-requested' };
  try {
    const response = await updateRequestedTitle(invocation, chatId, client, signal);
    if (!response) throw new Error('Requested title update returned no result');
    return { status: 'succeeded', response };
  } catch (error) {
    return { status: 'failed', error };
  }
}

async function acceptConsultation(
  invocation: CliInvocation,
  prompt: string,
  client: ConsultationClient,
  signal: AbortSignal | undefined,
  dependencies: ConsultationDependencies,
): Promise<AgentTurnCommandResponse | StartChatCommandResponse> {
  const createId = dependencies.createId ?? crypto.randomUUID;
  return invocation.kind === 'start'
    ? submitStart(
      invocation,
      prompt,
      client,
      signal,
      createId,
      dependencies.createChatId ?? createClientChatId,
    )
    : submitResume(invocation, prompt, client, signal, createId);
}

export async function settleConsultation(
  invocation: CliInvocation,
  prompt: string,
  client: ConsultationClient,
  signal?: AbortSignal,
  dependencies: ConsultationDependencies = {},
): Promise<ConsultationResult> {
  const accepted = await acceptConsultation(invocation, prompt, client, signal, dependencies);
  return settleAcceptedConsultation(invocation, accepted, client, signal, dependencies);
}

async function settleAcceptedConsultation(
  invocation: CliInvocation,
  accepted: AgentTurnCommandResponse | StartChatCommandResponse,
  client: ConsultationClient,
  signal: AbortSignal | undefined,
  dependencies: ConsultationDependencies,
): Promise<ConsultationResult> {
  const titleUpdate = await settleRequestedTitle(invocation, accepted.chatId, client, signal);
  const turnReceipt = await pollTurnReceipt(
    client,
    accepted.chatId,
    accepted.turnId,
    accepted.clientRequestId,
    signal,
    dependencies.poller,
  );
  return { accepted, titleUpdate, turnReceipt };
}

async function submitResume(
  invocation: Extract<CliInvocation, { kind: 'resume' }>,
  prompt: string,
  client: ConsultationClient,
  signal: AbortSignal | undefined,
  createId: () => string,
): Promise<AgentTurnCommandResponse> {
  const tagsToAdd = resumeTags(invocation.additionalTags);
  const snapshot = await client.getChatSnapshot(invocation.chatId, 1, signal);
  if (snapshot.transcript.availability !== 'available') {
    throw new CliError(
      'resume admission',
      `chat ${invocation.chatId} transcript is unavailable`,
      3,
    );
  }
  const request: AgentRunCommandRequest = {
    clientRequestId: createId(),
    clientMessageId: createId(),
    chatId: invocation.chatId,
    transcriptViewId: snapshot.transcript.transcriptViewId,
    command: prompt,
    ...(tagsToAdd === undefined ? {} : { tagsToAdd }),
    permissionFallbackPolicy: 'require-explicit-bypass',
    ...(invocation.userMessagePresentation === undefined
      ? {}
      : { userMessagePresentation: invocation.userMessagePresentation }),
  };
  const needsCatalog = invocation.model !== undefined
    || invocation.permissionMode !== undefined
    || invocation.thinkingMode !== undefined;
  const chat = snapshot.chat;
  const executorId = effectiveExecutorId(chat.executorId);
  if (invocation.agentId !== undefined && invocation.agentId !== chat.agentId) {
    const [catalog, settings] = await Promise.all([
      client.getModelCatalog(invocation.agentId, signal, executorId),
      client.getSettings(signal),
    ]);
    request.handoff = {
      target: { executorId, ...resolveHandoffSelection(catalog, settings, {
        agentId: invocation.agentId,
        model: invocation.model,
        providerId: invocation.providerId,
        endpointId: invocation.endpointId,
        permissionMode: invocation.permissionMode,
        thinkingMode: invocation.thinkingMode,
      }) },
      expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch,
    };
  } else {
    if (invocation.agentId !== undefined) request.expectedAgentId = invocation.agentId;
  }
  if (needsCatalog && !request.handoff) {
    const catalog = await client.getModelCatalog(chat.agentId, signal, executorId);
    request.expectedAgentOwnershipEpoch = chat.agentOwnershipEpoch;
    validateExplicitModes(catalog, chat.agentId, invocation);
    if (invocation.model !== undefined) {
      Object.assign(request, resolveModelSelection(catalog, chat.agentId, {
        model: invocation.model,
        providerId: invocation.providerId,
        endpointId: invocation.endpointId,
      }));
    }
    if (invocation.permissionMode !== undefined) request.permissionMode = invocation.permissionMode;
    if (invocation.thinkingMode !== undefined) request.thinkingMode = invocation.thinkingMode;
  }
  return client.runChat(request, signal);
}

export async function runConsultation(
  invocation: CliInvocation,
  prompt: string,
  client: ConsultationClient,
  output: CliOutput,
  signal?: AbortSignal,
  dependencies: ConsultationDependencies = {},
): Promise<void> {
  const accepted = await acceptConsultation(invocation, prompt, client, signal, dependencies);
  output.accepted(accepted);
  reportTagMutationOutcome(accepted.tagMutation, output);
  const result = await settleAcceptedConsultation(
    invocation,
    accepted,
    client,
    signal,
    dependencies,
  );
  writeTerminalResult(result.turnReceipt, output);
  const titleError = titleUpdateFailure(result);
  if (titleError !== undefined) throw titleError;
}

export async function startConsultationAsync(
  invocation: StartAsyncCliInvocation,
  prompt: string,
  client: ConsultationClient,
  signal?: AbortSignal,
  dependencies: ConsultationDependencies = {},
): Promise<StartConsultationAsyncResult> {
  const accepted = await submitStart(
    invocation,
    prompt,
    client,
    signal,
    dependencies.createId ?? crypto.randomUUID,
    dependencies.createChatId ?? createClientChatId,
  );
  if (invocation.title === undefined) {
    return { accepted, titleUpdate: { status: 'not-requested' } };
  }
  try {
    const response = await updateRequestedTitle(invocation, accepted.chatId, client, signal);
    if (!response) throw new Error('Requested title update returned no result');
    return { accepted, titleUpdate: { status: 'succeeded', response } };
  } catch (error) {
    return { accepted, titleUpdate: { status: 'failed', error } };
  }
}

export interface StartConsultationAsyncResult {
  readonly accepted: StartChatCommandResponse;
  readonly titleUpdate: ConsultationTitleUpdate;
}

export function titleUpdateFailure(
  result: Pick<ConsultationResult | StartConsultationAsyncResult, 'titleUpdate'>,
): unknown | undefined {
  return result.titleUpdate.status === 'failed' ? result.titleUpdate.error : undefined;
}
