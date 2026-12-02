import type { AutomaticQueuePauseKind, QueueEntry } from '../../../common/queue-state.ts';
import type { QueueEntryPlacement } from '../../../common/chat-command-contracts.ts';
import type { AgentCommandImage } from '../../../common/ws-requests.ts';
import {
  cloneStoredChatExecutionControl,
  type StoredChatExecutionControlState,
  type StoredControlInputEntry,
  type StoredQueueSubmissionIdentity,
  type StoredQueueEntry,
  type QueuedTurnOwner,
} from './control-state.ts';
import { isSameAgentOwner, type AgentOwnerIdentity } from '../../../common/agent-owner.ts';
import { DomainError } from '../../common/domain-error.ts';
import { createLogger } from '../../common/log.ts';
import type { ChatExecutionControlRepository } from './chat-execution-control-repository.ts';
import {
  clearQueue,
  discardPendingInput,
  createQueueEntry,
  createQueuedSteer,
  deleteQueueEntry,
  moveQueueEntry,
  pauseQueue,
  dequeueNextTurn,
  enqueueControlInput,
  consumeQueueSteer,
  markQueueEntrySteer,
  releaseQueueSteer,
  replaceQueueEntry,
  reservePendingSteer,
  reserveQueueSteer,
  requeueAndPause,
  pauseAfterFailure,
  type FailurePauseCause,
  resumeQueue,
  type ObservedQueueEntry,
  type ControlTransition,
  type DequeuedTurnInput,
  type QueueCommandIdentity,
} from './chat-execution-control-transitions.ts';
import {
  transitionContext,
  transitionError,
  type ProjectAdmissionPort,
  type QueueCommandMutationResult,
  type QueuedAttachmentAdmissionPort,
} from './types.ts';

const logger = createLogger('chat-execution-control');

export interface ChatExecutionControlOperationsHost {
  runExclusive<T>(chatId: string, operation: () => Promise<T>): Promise<T>;
  chatExists(chatId: string): boolean;
  unsettledQueueReceiptKeys(chatId: string): ReadonlySet<string>;
  publish(chatId: string, control: StoredChatExecutionControlState): void;
  inputAccepted(chatId: string): void;
  currentOwner(chatId: string): AgentOwnerIdentity | null;
}

type ControlChangeResult = { control: StoredChatExecutionControlState; changed: boolean };
type ReservedSteer = { entry: StoredQueueEntry; control: StoredChatExecutionControlState };

export class ChatExecutionControlOperations {
  constructor(
    private readonly repository: ChatExecutionControlRepository,
    private readonly host: ChatExecutionControlOperationsHost,
    private readonly projectAdmission: ProjectAdmissionPort,
    private readonly attachmentAdmission: QueuedAttachmentAdmissionPort,
  ) {}

  async read(chatId: string): Promise<StoredChatExecutionControlState> {
    return this.host.runExclusive(chatId, async () => (
      cloneStoredChatExecutionControl(await this.repository.load(chatId))
    ));
  }

  // An unlocked snapshot for synchronous dispatch decisions that later locked steps check again.
  peek(chatId: string): StoredChatExecutionControlState {
    return this.repository.load(chatId);
  }

  withControl<T>(chatId: string, operation: (control: StoredChatExecutionControlState) => Promise<T>): Promise<T> {
    return this.host.runExclusive(chatId, () => operation(cloneStoredChatExecutionControl(this.repository.load(chatId))));
  }

  async create(
    chatId: string,
    input: {
      content: string;
      images: readonly AgentCommandImage[];
      command?: QueueCommandIdentity;
      submission?: StoredQueueSubmissionIdentity;
      owner?: QueuedTurnOwner;
    },
    admissionDeadline: number | null = null,
  ): Promise<QueueCommandMutationResult & { entry: QueueEntry | null }> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const transition = createQueueEntry(
        current,
        input,
        this.#transitionContext(chatId),
      );
      // An entry for another owner runs in that owner's project with its selection, which the
      // caller validated before enqueueing.
      if (transition.outcome.status === 'ok' && !transition.outcome.value.duplicate && this.#forCurrentOwner(chatId, input.owner)) {
        await this.projectAdmission.assertAvailable(chatId, admissionDeadline);
        if (input.images.length > 0) {
          this.attachmentAdmission.assertSupported(chatId, input.images);
        }
      }
      const committed = await this.#commitTransition(chatId, current, transition);
      const result = committed.value;
      if (!result.duplicate) {
        this.host.inputAccepted(chatId);
        this.#logMutation('create', chatId, result.entryId, committed.control, result.entry?.revision);
      }
      return { ...result, control: committed.control };
    });
  }

  #forCurrentOwner(chatId: string, owner: QueuedTurnOwner | undefined): boolean {
    const current = owner && this.host.currentOwner(chatId);
    return !owner || !current || isSameAgentOwner(owner, current);
  }

  async createSteer(
    chatId: string,
    content: string,
    command: QueueCommandIdentity,
    submission: StoredQueueSubmissionIdentity,
  ): Promise<QueueCommandMutationResult> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        createQueuedSteer(current, { content, command, submission }, this.#transitionContext(chatId)),
      );
      const result = committed.value;
      if (!result.duplicate) {
        this.host.inputAccepted(chatId);
        this.#logMutation('create-steer', chatId, result.entryId, committed.control);
      }
      return { entryId: result.entryId, control: committed.control, duplicate: result.duplicate };
    });
  }

  async markSteer(chatId: string, input: ObservedQueueEntry): Promise<StoredChatExecutionControlState> {
    return this.host.runExclusive(chatId, async () => {
      this.#assertChatExists(chatId);
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        markQueueEntrySteer(current, input, transitionContext()),
      );
      if (committed.changed) this.#logMutation('mark-steer', chatId, input.entryId, committed.control);
      return committed.control;
    });
  }

  async replace(
    chatId: string,
    entryId: string,
    content: string,
    expectedRevision: number,
    command?: QueueCommandIdentity,
  ): Promise<QueueCommandMutationResult & { entry: QueueEntry | null }> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const transition = replaceQueueEntry(current, {
        entryId,
        content,
        expectedRevision,
        command,
      }, this.#transitionContext(chatId));
      if (transition.outcome.status === 'rejected') {
        this.#logMutation(
          'replace',
          chatId,
          entryId,
          current,
          current.entries.find((entry) => entry.id === entryId)?.revision,
          transition.outcome.rejection.code,
        );
      }
      const committed = await this.#commitTransition(chatId, current, transition);
      const result = committed.value;
      if (!result.duplicate) {
        this.host.inputAccepted(chatId);
        this.#logMutation('replace', chatId, entryId, committed.control, result.entry?.revision);
      }
      return { ...result, control: committed.control };
    });
  }

  async delete(
    chatId: string,
    entryId: string,
    command?: QueueCommandIdentity,
  ): Promise<QueueCommandMutationResult> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const transition = deleteQueueEntry(
        current,
        { entryId, command },
        this.#transitionContext(chatId),
      );
      if (transition.outcome.status === 'rejected') {
        this.#logMutation(
          'delete',
          chatId,
          entryId,
          current,
          current.entries.find((entry) => entry.id === entryId)?.revision,
          transition.outcome.rejection.code,
        );
      }
      const committed = await this.#commitTransition(chatId, current, transition);
      if (!committed.value.duplicate) this.#logMutation('delete', chatId, entryId, committed.control);
      return {
        entryId: committed.value.entryId,
        control: committed.control,
        duplicate: committed.value.duplicate,
      };
    });
  }

  async move(
    chatId: string,
    input: {
      entryId: string;
      targetEntryId: string;
      placement: QueueEntryPlacement;
      expectedReorderRevision: number;
      expectedSourceRevision: number;
      expectedTargetRevision: number;
    },
    command?: QueueCommandIdentity,
  ): Promise<QueueCommandMutationResult & { rebased: boolean | null }> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const transition = moveQueueEntry(
        current,
        { ...input, command },
        this.#transitionContext(chatId),
      );
      if (transition.outcome.status === 'rejected') {
        this.#logMove(
          chatId,
          input,
          current,
          null,
          transition.outcome.rejection.code,
        );
      }
      const committed = await this.#commitTransition(chatId, current, transition);
      if (!committed.value.duplicate) {
        this.#logMove(chatId, input, committed.control, committed.value.rebased);
      }
      const { entryId, duplicate, rebased } = committed.value;
      return { entryId, duplicate, rebased, control: committed.control };
    });
  }

  async clear(chatId: string): Promise<StoredChatExecutionControlState> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      return (await this.#commitTransition(
        chatId,
        current,
        clearQueue(current, transitionContext()),
      )).control;
    });
  }

  async discardPendingInput(chatId: string): Promise<StoredChatExecutionControlState> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      return (await this.#commitTransition(
        chatId,
        current,
        discardPendingInput(current, transitionContext()),
      )).control;
    });
  }

  async enqueueControl(
    chatId: string,
    input: Omit<StoredControlInputEntry, 'id'>,
  ): Promise<{ entry: StoredControlInputEntry; control: StoredChatExecutionControlState }> {
    return this.host.runExclusive(chatId, async () => {
      this.#assertChatExists(chatId);
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        enqueueControlInput(current, input, transitionContext()),
      );
      this.#logControlMutation('enqueue', chatId, committed.value, committed.control);
      this.host.inputAccepted(chatId);
      return { entry: committed.value, control: committed.control };
    });
  }

  async pause(chatId: string): Promise<ControlChangeResult> {
    return this.#pause(chatId);
  }

  async pauseForUnavailableProject(chatId: string): Promise<ControlChangeResult> {
    return this.#pause(chatId, (current) =>
      current.entries.length > 0 && current.entries.every((entry) => entry.status === 'queued'));
  }

  async #pause(
    chatId: string,
    eligible: (control: StoredChatExecutionControlState) => boolean = () => true,
  ): Promise<ControlChangeResult> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      if (!eligible(current)) return { control: cloneStoredChatExecutionControl(current), changed: false };
      const committed = await this.#commitTransition(
        chatId,
        current,
        pauseQueue(current, transitionContext()),
      );
      if (committed.changed) this.#logPauseMutation('pause', chatId, committed.control);
      return { control: committed.control, changed: committed.changed };
    });
  }

  async resume(
    chatId: string,
    pauseId: string,
  ): Promise<ControlChangeResult> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        resumeQueue(current, pauseId, transitionContext()),
      );
      if (committed.changed) this.#logPauseMutation('resume', chatId, committed.control);
      return { control: committed.control, changed: committed.changed };
    });
  }

  async dequeueNextTurn(
    chatId: string,
    admit: (input: DequeuedTurnInput) => 'inserted' | 'already-committed' | 'discarded',
  ): Promise<{
    input: DequeuedTurnInput;
    control: StoredChatExecutionControlState;
    inserted: boolean;
  } | null> {
    return this.host.runExclusive(chatId, () => {
      const current = this.repository.load(chatId);
      const transition = dequeueNextTurn(current, transitionContext());
      if (transition.outcome.status === 'rejected') {
        throw transitionError(transition.outcome.rejection, current);
      }
      const input = transition.outcome.value;
      if (!input) return Promise.resolve(null);
      const admission = admit(input);
      if (admission === 'discarded') {
        // A rejected input leaves the queue without a transcript echo or a dispatch receipt.
        transition.next.recentlyDispatched = current.recentlyDispatched;
      }
      const control = this.#commitNow(chatId, transition.next, transition.publicChanged);
      if (input.kind === 'control') {
        this.#logControlMutation('dequeue', chatId, input.entry, control);
      } else {
        this.#logMutation('pop', chatId, input.entry.id, control, input.entry.revision);
      }
      return Promise.resolve({ input, control, inserted: admission === 'inserted' });
    });
  }

  reserveSteer(chatId: string, input: ObservedQueueEntry): Promise<ReservedSteer> {
    return this.#reserveSteer(chatId, input, reserveQueueSteer);
  }

  // Reserves the head steer for automatic delivery, which a paused queue holds back.
  reservePendingSteer(chatId: string, input: ObservedQueueEntry): Promise<ReservedSteer> {
    return this.#reserveSteer(chatId, input, reservePendingSteer);
  }

  #reserveSteer(
    chatId: string,
    input: ObservedQueueEntry,
    reserve: typeof reserveQueueSteer,
  ): Promise<ReservedSteer> {
    return this.host.runExclusive(chatId, async () => {
      this.#assertChatExists(chatId);
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        reserve(current, input, transitionContext()),
      );
      const entry = committed.control.entries.find((candidate) => candidate.id === input.entryId)!;
      this.#logMutation('steer-reserve', chatId, entry.id, committed.control, entry.revision);
      return { entry, control: committed.control };
    });
  }

  async releaseSteer(
    chatId: string,
    entryId: string,
  ): Promise<StoredChatExecutionControlState> {
    return this.#settleSteer(chatId, entryId, releaseQueueSteer, 'steer-release');
  }

  async consumeSteer(
    chatId: string,
    entryId: string,
  ): Promise<StoredChatExecutionControlState> {
    return this.#settleSteer(chatId, entryId, consumeQueueSteer, 'steer-consume');
  }

  #settleSteer(
    chatId: string,
    entryId: string,
    transition: typeof releaseQueueSteer,
    operation: 'steer-release' | 'steer-consume',
  ): Promise<StoredChatExecutionControlState> {
    return this.host.runExclusive(chatId, async () => {
      this.#assertChatExists(chatId);
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        transition(current, entryId, transitionContext()),
      );
      if (committed.changed) this.#logMutation(operation, chatId, entryId, committed.control);
      return committed.control;
    });
  }

  async requeueAndPause(
    chatId: string,
    entryId: string,
    kind: AutomaticQueuePauseKind,
  ): Promise<StoredChatExecutionControlState> {
    return this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const priorEntry = current.entries.find((entry) => entry.id === entryId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        requeueAndPause(current, { entryId, kind }, transitionContext()),
      );
      if (priorEntry) {
        this.#logMutation('requeue', chatId, entryId, committed.control, priorEntry.revision);
      }
      this.#logPauseMutation('pause', chatId, committed.control, entryId);
      return committed.control;
    });
  }

  async pauseAfterFailure(chatId: string, cause: FailurePauseCause): Promise<void> {
    await this.host.runExclusive(chatId, async () => {
      const current = await this.repository.load(chatId);
      const committed = await this.#commitTransition(
        chatId,
        current,
        pauseAfterFailure(current, cause, transitionContext()),
      );
      if (committed.changed) {
        this.#logPauseMutation('pause', chatId, committed.control, cause.kind === 'queued-turn-failed' ? cause.entryId : undefined);
      }
    });
  }

  deleteStored(chatId: string): Promise<void> {
    this.repository.delete(chatId);
    return Promise.resolve();
  }

  #transitionContext(chatId: string) {
    return transitionContext(() => this.host.unsettledQueueReceiptKeys(chatId));
  }

  #commitNow(
    chatId: string,
    control: StoredChatExecutionControlState,
    publish = true,
  ): StoredChatExecutionControlState {
    this.#assertChatExists(chatId);
    const result = this.repository.save(chatId, control);
    if (publish) {
      try {
        this.host.publish(chatId, result);
      } catch (error) {
        logger.warn(`execution-control publication failed after commit for ${chatId}:`, error);
      }
    }
    return result;
  }

  #assertChatExists(chatId: string): void {
    if (!this.host.chatExists(chatId)) {
      throw new DomainError('SESSION_NOT_FOUND', 'Chat queue owner no longer exists', 404);
    }
  }

  async #commitTransition<T>(
    chatId: string,
    current: StoredChatExecutionControlState,
    transition: ControlTransition<T>,
  ): Promise<{ value: T; control: StoredChatExecutionControlState; changed: boolean }> {
    if (transition.outcome.status === 'rejected') {
      throw transitionError(transition.outcome.rejection, current);
    }
    if (!transition.changed) {
      return {
        value: transition.outcome.value,
        control: cloneStoredChatExecutionControl(current),
        changed: false,
      };
    }
    return {
      value: transition.outcome.value,
      control: this.#commitNow(chatId, transition.next, transition.publicChanged),
      changed: true,
    };
  }

  #logMutation(
    operation:
      | 'create'
      | 'create-steer'
      | 'mark-steer'
      | 'replace'
      | 'delete'
      | 'pop'
      | 'requeue'
      | 'steer-reserve'
      | 'steer-release'
      | 'steer-consume',
    chatId: string,
    entryId: string,
    control: StoredChatExecutionControlState,
    revision?: number,
    errorCode?: string,
  ): void {
    logger.debug('queue mutation', {
      chatId,
      operation,
      entryId,
      ...(revision === undefined ? {} : { revision }),
      queueVersion: control.version,
      queuedCount: control.entries.filter(isPendingQueueEntry).length,
      ...(errorCode ? { errorCode } : {}),
    });
  }

  #logMove(
    chatId: string,
    input: {
      entryId: string;
      targetEntryId: string;
      placement: QueueEntryPlacement;
      expectedReorderRevision: number;
    },
    control: StoredChatExecutionControlState,
    rebased: boolean | null,
    errorCode?: string,
  ): void {
    logger.debug('queue mutation', {
      chatId,
      operation: 'move',
      entryId: input.entryId,
      targetEntryId: input.targetEntryId,
      placement: input.placement,
      expectedReorderRevision: input.expectedReorderRevision,
      reorderRevision: control.reorderRevision,
      queueVersion: control.version,
      queuedCount: control.entries.filter(isPendingQueueEntry).length,
      ...(rebased === null ? {} : { rebased }),
      ...(errorCode ? { errorCode } : {}),
    });
  }

  #logPauseMutation(
    operation: 'pause' | 'resume',
    chatId: string,
    control: StoredChatExecutionControlState,
    entryId?: string,
  ): void {
    logger.debug('queue pause mutation', {
      chatId,
      operation,
      ...(entryId ? { entryId } : {}),
      ...(control.pause ? { pauseId: control.pause.id, pauseKind: control.pause.kind } : {}),
      queueVersion: control.version,
      queuedCount: control.entries.filter(isPendingQueueEntry).length,
    });
  }

  #logControlMutation(
    operation: 'enqueue' | 'dequeue',
    chatId: string,
    entry: StoredControlInputEntry,
    control: StoredChatExecutionControlState,
  ): void {
    logger.debug('control input lane mutation', {
      chatId,
      operation,
      entryId: entry.id,
      laneDepth: control.controlEntries.length,
    });
  }
}

function isPendingQueueEntry(entry: StoredQueueEntry): boolean {
  return entry.status === 'queued' || entry.status === 'steering';
}
