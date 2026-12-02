import crypto from 'node:crypto';
import type { AgentHandoffRequest } from '../../../common/chat-command-contracts.js';
import { effectiveExecutorId } from '../../../common/executors.js';
import { interactiveDeadline } from '../../common/interactive-deadline.js';
import type { KeyedPromiseLock } from '../../common/keyed-lock.js';
import { createLogger } from '../../common/log.js';
import { isSameAgentOwner } from '../../../common/agent-owner.js';
import { lastQueuedOwner } from '../../../common/queue-state.js';
import {
  nextQueuedTurn,
  type QueuedTurnOwner,
  type StoredChatExecutionControlState,
  type StoredQueueEntry,
} from '../chat-execution/control-state.js';
import { DomainError } from '../../common/domain-error.js';
import type {
  ChatExecutionCommands,
  ChatExecutionService,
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

// The owner a chat's next turn runs on now, with the selection a later handoff back to it needs.
export function currentQueuedTurnOwner(chat: ChatRegistryEntry): QueuedTurnOwner {
  const agentSettings = chat.agentSettingsById[chat.agentId];
  return {
    executorId: effectiveExecutorId(chat.executorId),
    projectPath: chat.projectPath,
    agentId: chat.agentId,
    model: chat.model,
    apiProviderId: chat.apiProviderId ?? null,
    modelEndpointId: chat.modelEndpointId ?? null,
    modelProtocol: chat.modelProtocol ?? null,
    permissionMode: chat.permissionMode,
    thinkingMode: chat.thinkingMode,
    ...(agentSettings ? { agentSettings } : {}),
  };
}

// Pins every queued turn to the owner it was written for, as T3 Code pins each message's
// model selection. When an entry heads the queue on another owner, the chat is handed off to
// that owner first, so deleting or reordering entries never retargets the ones left.
export class QueuedAgentHandoffs {
  // Chats whose next queued handoff waits on ownership recovery or on its executor's readiness.
  readonly #waiting = new Map<string, { kind: 'recovery' } | { kind: 'executor'; executorId: string }>();

  constructor(private readonly deps: ReservedHandoffDeps & {
    readonly handoffs: Pick<AgentHandoffService, 'resolveTarget' | 'createPreparation' | 'validateQueuedTarget'>;
    readonly execution: HandoffExecution & Pick<ChatExecutionService, 'triggerDrain'>;
    readonly chats: { getChat(chatId: string): ChatRegistryEntry | null };
    readonly chatMutationLock: KeyedPromiseLock;
    isExecutorReady(executorId: string): boolean;
    isExecutorConfigured(executorId: string): boolean;
    onExecutorReady(listener: (executorId: string) => void): void;
  }) {
    deps.onExecutorReady((executorId) => this.#resumeForExecutor(executorId));
  }

  // Without a handoff the entry keeps the owner of the entry before it, whose destination was
  // validated when that entry was queued, or else the current owner. A handoff target must
  // differ from that owner. Its omitted executor follows that owner and is fixed now, so a
  // handoff committed later cannot move it; a folder is required when the executor changes.
  async ownerFor(input: {
    readonly chatId: string;
    readonly chat: ChatRegistryEntry;
    readonly handoff?: AgentHandoffRequest;
    readonly clientMessageId: string;
    readonly deadline: number;
  }): Promise<{ owner: QueuedTurnOwner; resolved: ResolvedAgentHandoffTarget | null }> {
    const { chat, handoff } = input;
    const preceding = (await this.deps.execution.readChatExecutionControl(input.chatId)).entries
      .filter((entry) => entry.submission?.clientMessageId !== input.clientMessageId);
    const source = lastQueuedOwner(preceding) ?? currentQueuedTurnOwner(chat);
    if (!handoff) return { owner: source, resolved: null };
    if (handoff.expectedAgentOwnershipEpoch !== chat.agentOwnershipEpoch) {
      throw new CommandValidationError('STALE_CHAT_OWNERSHIP', 'Chat ownership changed before the message was queued.', 409);
    }
    const executorId = effectiveExecutorId(handoff.target.executorId === undefined ? source.executorId : handoff.target.executorId);
    if (handoff.target.projectPath === undefined && executorId !== effectiveExecutorId(source.executorId)) {
      throw new CommandValidationError('VALIDATION_FAILED', 'A queued handoff to another executor must name its folder.', 400);
    }
    const owner: QueuedTurnOwner = {
      ...handoff.target,
      executorId,
      projectPath: handoff.target.projectPath ?? source.projectPath,
    };
    if (isSameAgentOwner(owner, source)) {
      throw new CommandValidationError(
        'VALIDATION_FAILED',
        'A queued handoff target must differ from the agent the message would otherwise run on.',
        400,
      );
    }
    return { owner, resolved: await this.deps.handoffs.validateQueuedTarget({ chat, target: owner, deadline: input.deadline }) };
  }

  // Anything that changed the head or took execution since the drain stopped supersedes the
  // handoff; the next drain looks again. A decision whose roll-forward was left to recovery is
  // deferred rather than failed: resumeAfterRecovery drains the queue once it commits. So is a
  // retryable failure while the target executor is configured but not ready, which
  // resumeAfterExecutorReady drains. The commit holds the chat lock, so its executor reads keep
  // the interactive bound that lets a Stop or Delete queued behind the lock complete.
  commit(input: Parameters<QueuedAgentHandoffPort['commit']>[0]): Promise<QueuedAgentHandoffOutcome> {
    // A new attempt replaces whatever an earlier one was waiting on.
    this.#waiting.delete(input.chatId);
    return this.deps.chatMutationLock.runExclusive(`chat:${input.chatId}`, async () => {
      const { execution } = this.deps;
      const source = this.deps.chats.getChat(input.chatId);
      if (!source || execution.ownsExecution(input.chatId)) return 'superseded';
      const reservation = execution.reserveTranscriptSnapshot(input.chatId);
      try {
        const entry = queuedTurnAtHead(await execution.readChatExecutionControl(input.chatId), input.entryId);
        if (!entry?.owner || isSameAgentOwner(entry.owner, source)) return 'superseded';
        try {
          await commitReservedHandoff(this.deps, {
            chatId: input.chatId,
            clientRequestId: crypto.randomUUID(),
            handoff: { target: entry.owner, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch },
            source,
            signal: new AbortController().signal,
            // Background work: the lock wait does not count against the executor checks.
            deadline: interactiveDeadline(),
            assertAdmissible: (control) => {
              if (!queuedTurnAtHead(control, input.entryId)) throw new QueuedHandoffSupersededError();
            },
          });
          return 'committed';
        } catch (error) {
          // Ownership recovery may have moved the chat after its source was read.
          if (error instanceof QueuedHandoffSupersededError) return 'superseded';
          if (error instanceof DomainError && error.code === 'STALE_CHAT_OWNERSHIP') return 'superseded';
          if (error instanceof DomainError && error.code === 'OWNERSHIP_TRANSFER_PENDING') {
            this.#waiting.set(input.chatId, { kind: 'recovery' });
            return 'deferred';
          }
          const { executorId } = entry.owner;
          if (error instanceof DomainError && error.retryable
            && !this.deps.isExecutorReady(executorId) && this.deps.isExecutorConfigured(executorId)) {
            this.#waiting.set(input.chatId, { kind: 'executor', executorId });
            return 'deferred';
          }
          logger.warn('Queued agent handoff failed', {
            chatId: input.chatId,
            entryId: input.entryId,
            message: error instanceof Error ? error.message : String(error),
          });
          await input.pauseOnFailure(error, entry);
          return 'failed';
        }
      } finally {
        await execution.releaseTranscriptSnapshot(reservation);
      }
    });
  }

  resumeAfterRecovery(chatId: string): void {
    if (this.#waiting.get(chatId)?.kind === 'recovery') this.#resume(chatId);
  }

  #resumeForExecutor(executorId: string): void {
    for (const [chatId, waiting] of this.#waiting) {
      if (waiting.kind === 'executor' && waiting.executorId === executorId) this.#resume(chatId);
    }
  }

  #resume(chatId: string): void {
    this.#waiting.delete(chatId);
    void this.deps.execution.triggerDrain(chatId).catch((error: unknown) => {
      logger.warn('Queue drain after a deferred handoff failed', {
        chatId,
        message: error instanceof Error ? error.message : String(error),
      });
    });
  }
}

function queuedTurnAtHead(control: StoredChatExecutionControlState, entryId: string): StoredQueueEntry | null {
  const head = nextQueuedTurn(control);
  return head?.id === entryId ? head : null;
}
