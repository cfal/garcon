import crypto from 'node:crypto';
import type { AgentHandoffRequest } from '../../../common/chat-command-contracts.js';
import { effectiveExecutorId } from '../../../common/executors.js';
import { interactiveDeadline } from '../../common/interactive-deadline.js';
import type { KeyedPromiseLock } from '../../common/keyed-lock.js';
import { createLogger } from '../../common/log.js';
import {
  isSameAgentOwner,
  queuedHandoffAtHead,
  type QueuedHandoffTarget,
  type StoredChatExecutionControlState,
} from '../chat-execution/control-state.js';
import type {
  ChatExecutionCommands,
  QueuedAgentHandoffOutcome,
  QueuedAgentHandoffPort,
} from '../chat-execution/types.js';
import type { ChatRegistryEntry } from '../chats/registry-contracts.js';
import { CommandValidationError } from '../lib/command-validation-error.js';
import type { AgentHandoffService } from './agent-handoff-service.js';
import type { ResolvedAgentHandoffTarget } from './agent-handoff-types.js';

const logger = createLogger('agents:queued-handoff');

type HandoffExecution = Pick<
  ChatExecutionCommands,
  'ownsExecution' | 'reserveTranscriptSnapshot' | 'releaseTranscriptSnapshot'
  | 'readChatExecutionControl' | 'withChatExecutionControl'
>;

export interface ReservedHandoffDeps {
  readonly handoffs: Pick<AgentHandoffService, 'resolveTarget' | 'createPreparation'>;
  readonly execution: Pick<HandoffExecution, 'withChatExecutionControl'>;
  readonly currentTranscriptViewId: (chatId: string, signal: AbortSignal) => Promise<string>;
}

// Commits a promptless in-place handoff. The caller holds the chat's mutation lock and
// transcript-snapshot reservation; `assertAdmissible` re-checks queue state just before the
// durable decision.
export async function commitReservedHandoff(deps: ReservedHandoffDeps, input: {
  readonly chatId: string;
  readonly clientRequestId: string;
  readonly handoff: AgentHandoffRequest;
  readonly source: ChatRegistryEntry;
  readonly signal: AbortSignal;
  readonly deadline: number;
  readonly assertAdmissible: (control: StoredChatExecutionControlState) => void;
}): Promise<void> {
  const { chatId, signal } = input;
  await deps.currentTranscriptViewId(chatId, signal);
  const target = await deps.handoffs.resolveTarget({
    chat: input.source, handoff: input.handoff, signal, deadline: input.deadline,
  });
  const preparation = deps.handoffs.createPreparation({
    chatId, clientRequestId: input.clientRequestId,
    handoff: input.handoff, source: input.source, target, command: null,
    guardDecision: (decide) => deps.execution.withChatExecutionControl(chatId, async (control) => {
      signal.throwIfAborted();
      input.assertAdmissible(control);
      return decide();
    }),
  });
  await preparation.prepare({ signal, assertAdmissionActive: () => signal.throwIfAborted() });
}

class QueuedHandoffSupersededError extends Error {
  constructor() {
    super('The queued handoff is no longer at the head of the queue');
    this.name = 'QueuedHandoffSupersededError';
  }
}

// A queued entry may carry an in-place handoff that commits when the entry heads the queue.
// Entries without one run on the owner in effect at their position, so each handoff is checked
// against the owner its entry follows rather than the current one.
export class QueuedAgentHandoffs {
  constructor(private readonly deps: ReservedHandoffDeps & {
    readonly handoffs: Pick<AgentHandoffService, 'resolveTarget' | 'createPreparation' | 'validateQueuedTarget'>;
    readonly execution: HandoffExecution;
    readonly chats: { getChat(chatId: string): ChatRegistryEntry | null };
    readonly chatMutationLock: KeyedPromiseLock;
  }) {}

  // An omitted executor or project follows the owner the entry hands off from. The executor is
  // fixed now so that a handoff committed later cannot move it.
  async validateTarget(input: {
    readonly chatId: string;
    readonly chat: ChatRegistryEntry;
    readonly handoff: AgentHandoffRequest;
    readonly clientMessageId: string;
    readonly deadline: number;
  }): Promise<{ target: QueuedHandoffTarget; resolved: ResolvedAgentHandoffTarget }> {
    const { chat, handoff } = input;
    if (handoff.expectedAgentOwnershipEpoch !== chat.agentOwnershipEpoch) {
      throw new CommandValidationError('STALE_CHAT_OWNERSHIP', 'Chat ownership changed before the message was queued.', 409);
    }
    const preceding = (await this.deps.execution.readChatExecutionControl(input.chatId)).entries
      .filter((entry) => entry.submission?.clientMessageId !== input.clientMessageId);
    const source = preceding.findLast((entry) => entry.handoffTarget)?.handoffTarget ?? chat;
    const target: QueuedHandoffTarget = {
      ...handoff.target,
      executorId: effectiveExecutorId(handoff.target.executorId === undefined ? source.executorId : handoff.target.executorId),
    };
    if (isSameAgentOwner(target, source)) {
      throw new CommandValidationError(
        'VALIDATION_FAILED',
        'A queued handoff target must differ from the agent the message would otherwise run on.',
        400,
      );
    }
    const projectPath = preceding.findLast((entry) => entry.handoffTarget?.projectPath)?.handoffTarget?.projectPath
      ?? chat.projectPath;
    const resolved = await this.deps.handoffs.validateQueuedTarget({
      chat: { ...chat, projectPath }, target, deadline: input.deadline,
    });
    return { target, resolved };
  }

  // Anything that changed the head or took execution since the drain stopped supersedes the
  // handoff; the next drain looks again.
  commit(input: Parameters<QueuedAgentHandoffPort['commit']>[0]): Promise<QueuedAgentHandoffOutcome> {
    const deadline = interactiveDeadline();
    return this.deps.chatMutationLock.runExclusive(`chat:${input.chatId}`, async () => {
      const { execution } = this.deps;
      const source = this.deps.chats.getChat(input.chatId);
      if (!source || execution.ownsExecution(input.chatId)) return 'superseded';
      const reservation = execution.reserveTranscriptSnapshot(input.chatId);
      try {
        const entry = queuedHandoffAtHead(await execution.readChatExecutionControl(input.chatId), input.entryId);
        if (!entry?.handoffTarget || isSameAgentOwner(entry.handoffTarget, source)) return 'superseded';
        try {
          await commitReservedHandoff(this.deps, {
            chatId: input.chatId,
            clientRequestId: crypto.randomUUID(),
            handoff: { target: entry.handoffTarget, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch },
            source,
            signal: new AbortController().signal,
            deadline,
            assertAdmissible: (control) => {
              if (!queuedHandoffAtHead(control, input.entryId)) throw new QueuedHandoffSupersededError();
            },
          });
          return 'committed';
        } catch (error) {
          if (error instanceof QueuedHandoffSupersededError) return 'superseded';
          logger.warn('Queued agent handoff failed', {
            chatId: input.chatId,
            entryId: input.entryId,
            message: error instanceof Error ? error.message : String(error),
          });
          await input.pauseOnFailure(error);
          return 'failed';
        }
      } finally {
        await execution.releaseTranscriptSnapshot(reservation);
      }
    });
  }
}
