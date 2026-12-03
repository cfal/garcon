import crypto from 'node:crypto';
import { nextRunOrSteerRoute, RUN_OR_STEER_MAX_ATTEMPTS, RUN_OR_STEER_RETRY_DELAY_MS } from '@garcon/contract/run-or-steer';
import type {
  AgentRunCommandRequest,
  AgentStopCommandRequest,
  AgentStopResponse,
  AgentTurnCommandResponse,
  SteerCommandRequest,
  SteerCommandResponse,
} from '@garcon/contract/chat-command-contracts';
import type { ChatSnapshotResponse } from '@garcon/contract/chat-snapshot';
import type { UserMessagePresentation } from '@garcon/contract/chat-types';
import { abortableDelay } from './abortable-delay.js';
import { CliError } from './errors.js';
import { GarconHttpError } from './garcon-client.js';
import type { AsyncDelivery } from './output.js';

export interface ChatControlClient {
  getChatSnapshot(
    chatId: string,
    messageLimit: number,
    signal?: AbortSignal,
  ): Promise<ChatSnapshotResponse>;
  runChat(
    request: AgentRunCommandRequest,
    signal?: AbortSignal,
  ): Promise<AgentTurnCommandResponse>;
  steerChat(
    request: SteerCommandRequest,
    signal?: AbortSignal,
  ): Promise<SteerCommandResponse>;
  stopChat(
    request: AgentStopCommandRequest,
    signal?: AbortSignal,
  ): Promise<AgentStopResponse>;
}

export interface ChatControlDependencies {
  createId?: () => string;
  delay?: (milliseconds: number, signal?: AbortSignal) => Promise<void>;
}

// Alternates between the run and steer endpoints for at most three logical
// dispatch attempts, switching routes only after a server response that proves
// the message was not delivered. The normal run request is allocated once and
// reused byte-for-byte when returning to /run, because the server's pre-schedule
// failure replay path resets an exact failed run identity.
export async function resumeChatAsync(
  input: {
    chatId: string;
    content: string;
    allowSteer: boolean;
    userMessagePresentation?: UserMessagePresentation;
  },
  client: ChatControlClient,
  signal?: AbortSignal,
  dependencies: ChatControlDependencies = {},
): Promise<ResumeChatAsyncResult> {
  const createId = dependencies.createId ?? crypto.randomUUID;
  const delay = dependencies.delay ?? abortableDelay;
  const transcriptViewId = await currentTranscriptViewId(client, input.chatId, signal);
  const runRequest: AgentRunCommandRequest = {
    clientRequestId: createId(),
    clientMessageId: createId(),
    chatId: input.chatId,
    transcriptViewId,
    command: input.content,
    ...(input.userMessagePresentation === undefined
      ? {}
      : { userMessagePresentation: input.userMessagePresentation }),
  };
  let operation: 'run' | 'steer' = 'run';
  let lastStateFlip: GarconHttpError | undefined;

  for (let attempt = 0; attempt < RUN_OR_STEER_MAX_ATTEMPTS; attempt += 1) {
    try {
      if (operation === 'run') {
        const response = await client.runChat(runRequest, signal);
        return { delivery: 'new-turn', response };
      }

      // A steer attempt gets a fresh identity; a later logical steer must never
      // reuse the identity of a definitively rejected prior steer.
      const request: SteerCommandRequest = {
        clientRequestId: createId(),
        clientMessageId: createId(),
        chatId: input.chatId,
        transcriptViewId,
        content: input.content,
        ...(input.userMessagePresentation === undefined
          ? {}
          : { userMessagePresentation: input.userMessagePresentation }),
      };
      const response = await client.steerChat(request, signal);
      return { delivery: 'steer', response };
    } catch (error) {
      if (!(error instanceof GarconHttpError)) throw error;
      const next = nextRunOrSteerRoute(operation, error.status, error.errorCode);
      if (!next) throw error;
      if (next === 'steer' && !input.allowSteer) {
        throw new CliError(
          'submission',
          `chat ${input.chatId} cannot accept a new turn: ${error.message}; `
            + 'wait for the active turn, pass --allow-steer to steer it, '
            + 'or resolve paused or queued work in Garcon',
          3,
          { cause: error },
        );
      }
      lastStateFlip = error;
      operation = next;

      if (attempt === RUN_OR_STEER_MAX_ATTEMPTS - 1) break;
      await delay(RUN_OR_STEER_RETRY_DELAY_MS, signal);
    }
  }

  throw new CliError(
    'submission',
    `chat ${input.chatId} could not find a valid delivery route; the message was not sent after `
      + `${RUN_OR_STEER_MAX_ATTEMPTS} attempts; inspect its active turn and paused or queued work `
      + `in Garcon before retrying; last result: ${lastStateFlip?.message ?? 'execution state conflict'}`,
    3,
    { cause: lastStateFlip },
  );
}

async function currentTranscriptViewId(
  client: ChatControlClient,
  chatId: string,
  signal?: AbortSignal,
): Promise<string> {
  const snapshot = await client.getChatSnapshot(chatId, 1, signal);
  if (snapshot.transcript.availability !== 'available') {
    throw new CliError(
      'submission',
      `chat ${chatId} transcript is unavailable; retry after transcript access is restored`,
      3,
    );
  }
  return snapshot.transcript.transcriptViewId;
}

export async function stopChat(
  chatId: string,
  client: ChatControlClient,
  signal?: AbortSignal,
  dependencies: Pick<ChatControlDependencies, 'createId'> = {},
): Promise<StopChatResult> {
  const response = await client.stopChat({
    clientRequestId: (dependencies.createId ?? crypto.randomUUID)(),
    chatId,
  }, signal);
  if (response.outcome === 'failed') {
    throw new CliError('submission', `Garcon could not stop chat ${chatId}`, 3);
  }
  return { response: { ...response, outcome: response.outcome } };
}

export interface ResumeChatAsyncResult {
  readonly delivery: AsyncDelivery;
  readonly response: AgentTurnCommandResponse | SteerCommandResponse;
}

export interface StopChatResult {
  readonly response: AgentStopResponse & {
    readonly outcome: Exclude<AgentStopResponse['outcome'], 'failed'>;
  };
}
