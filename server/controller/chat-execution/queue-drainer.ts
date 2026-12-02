import crypto from 'crypto';
import type { RunAgentTurnOptions } from '../agents/session-types.ts';
import {
  hasPendingTurnInput,
  nextQueuedTurn,
  type StoredChatExecutionControlState,
  type StoredControlInputEntry,
  type StoredQueueEntry,
} from './control-state.ts';
import { isSameAgentOwner } from '../../../common/agent-owner.ts';
import { createLogger } from '../../common/log.ts';
import { DomainError, ProjectUnavailableError } from '../../common/domain-error.ts';
import { isRecoverablePreambleAdmissionError } from '../preambles/selection.js';
import { QueueExecutionAttempt } from './execution-attempt.ts';
import type { ChatExecutionControlOperations } from './chat-execution-control-operations.ts';
import type { DequeuedTurnInput } from './chat-execution-control-transitions.ts';
import type { ExecutionOwnership } from './execution-ownership.ts';
import {
  executionTurnIdentity,
  type AgentTurnRunnerPort,
  type ProjectAdmissionPort,
  type QueueDrainOptionsResolver,
  type QueuedAgentHandoffPort,
  type QueuedAttachmentAdmissionPort,
} from './types.ts';

const logger = createLogger('queue-dispatch');

export interface QueueDispatchCallbacks {
  canDispatch?(chatId: string): boolean;
  isShuttingDown(): boolean;
  triggerDrain(chatId: string): Promise<void>;
  trackTask(task: Promise<void>): void;
  registerQueued(chatId: string, content: string, options: RunAgentTurnOptions): boolean;
  appendControlReceipt(chatId: string, entry: StoredControlInputEntry): void;
  isControlInputViewCurrent(chatId: string, viewId: string): boolean;
  discardPreparedInput(chatId: string, clientMessageId: string | null | undefined): void;
  publishIdle(chatId: string): void;
  publishProjectUnavailable(chatId: string, error: ProjectUnavailableError): void;
  publishTurnFailed(chatId: string, message: string, options: RunAgentTurnOptions): void;
  publishTurnStarted(chatId: string, runId: string): void;
  retireAttempt(chatId: string, attempt: QueueExecutionAttempt): void;
}

// The drain stops before an entry queued for another owner; the coordinator hands the chat off
// through commitQueuedHandoff once the drain no longer owns the chat.
export interface QueueDrainYield {
  readonly kind: 'agent-handoff';
  readonly entryId: string;
}

export interface QueueDispatchDeps {
  ownership: ExecutionOwnership;
  queuedAgentHandoff: QueuedAgentHandoffPort;
  controls: ChatExecutionControlOperations;
  turnRunner: AgentTurnRunnerPort;
  getDrainOptions: QueueDrainOptionsResolver;
  // Shared with selection Save and direct admission; held around the dequeue
  // transition so a queued input resolves selection at admission, never before
  // a Save's update-notice attempt. Expressed as a function port so the lock
  // type itself stays inside the coordinator.
  runSelectionAdmissionExclusive<T>(chatId: string, operation: () => Promise<T>): Promise<T>;
  projectAdmission: ProjectAdmissionPort;
  attachmentAdmission: QueuedAttachmentAdmissionPort;
  callbacks: QueueDispatchCallbacks;
}

function optionsForTurn(
  options: RunAgentTurnOptions,
  input: DequeuedTurnInput,
): RunAgentTurnOptions & { createdAt: string } {
  const submission = input.kind === 'user' ? input.entry.submission : null;
  return {
    ...options,
    clientRequestId: crypto.randomUUID(),
    clientMessageId: submission?.clientMessageId ?? crypto.randomUUID(),
    turnId: crypto.randomUUID(),
    ...(input.kind === 'control'
      ? { transcriptViewId: input.entry.transcriptViewId, commandType: 'agent-run' as const }
      : submission ? { transcriptViewId: submission.transcriptViewId } : {}),
    ...(submission?.excludedResendOrdinals?.length
      ? { excludedResendOrdinals: [...submission.excludedResendOrdinals] }
      : {}),
    ...(input.kind === 'user' && input.entry.images.length > 0
      ? { images: input.entry.images.map((image) => ({ ...image })) }
      : {}),
    createdAt: input.entry.createdAt,
  };
}

export class QueueDrainer {
  constructor(private readonly deps: QueueDispatchDeps) {}

  #shouldHalt(chatId: string): boolean {
    return this.deps.callbacks.canDispatch?.(chatId) === false || this.#mustStop(chatId);
  }

  // A handoff is ledger-based and does not need the current owner's executor, so only these
  // stop a drain before it can hand the chat off.
  #mustStop(chatId: string): boolean {
    const { ownership, turnRunner, callbacks } = this.deps;
    return callbacks.isShuttingDown()
      || ownership.hasSuppression(chatId, 'abort')
      || ownership.hasSuppression(chatId, 'deletion')
      || ownership.hasSuppression(chatId, 'manual-stop')
      || ownership.hasDirect(chatId)
      || turnRunner.isChatRunning(chatId);
  }

  // Hands the chat off to the owner of the entry that stopped a drain, then drains again. The commit is
  // tracked but not awaited: drains run under callers that may hold the chat's mutation lock,
  // which the handoff takes.
  commitQueuedHandoff(chatId: string, entryId: string): void {
    const { callbacks } = this.deps;
    const task = this.deps.queuedAgentHandoff.commit({
      chatId,
      entryId,
      pauseOnFailure: (error, entry) => this.#pauseAtEntry(chatId, entry.id, error,
        optionsForTurn(this.deps.getDrainOptions(chatId), { kind: 'user', entry })),
    }).then(async (outcome) => {
      if (outcome === 'committed' || outcome === 'superseded') await callbacks.triggerDrain(chatId);
    }).catch((error: unknown) => {
      logger.error('queue: queued agent handoff failed', {
        chatId,
        entryId,
        message: error instanceof Error ? error.message : String(error),
      });
    });
    callbacks.trackTask(task);
  }

  // Keeps the entry queued behind a pause and reports why it could not run.
  async #pauseAtEntry(chatId: string, entryId: string, error: unknown, options: RunAgentTurnOptions): Promise<void> {
    await this.deps.controls.pauseAfterFailure(chatId, { kind: 'queued-turn-failed', entryId });
    this.deps.callbacks.publishTurnFailed(chatId, error instanceof Error ? error.message : String(error), options);
  }

  handsOffNext(chatId: string, control: StoredChatExecutionControlState): boolean {
    const next = nextQueuedTurn(control);
    return next !== null && this.#awaitsHandoff(chatId, next);
  }

  #awaitsHandoff(chatId: string, entry: StoredQueueEntry): boolean {
    if (!entry.owner) return false;
    const current = this.deps.queuedAgentHandoff.currentOwner(chatId);
    return current !== null && !isSameAgentOwner(entry.owner, current);
  }

  async run(chatId: string): Promise<QueueDrainYield | void> {
    const { ownership, controls, callbacks } = this.deps;
    const halted = new Error('Queue dispatch halted before admission');
    const handoffFirst = new Error('Queued entry hands off before dispatch');
    while (!this.#mustStop(chatId)) {
      const lingering = ownership.attempt(chatId);
      if (lingering) {
        const control = await controls.read(chatId);
        if (!hasPendingTurnInput(control)) return;
        await lingering.waitUntilSettled();
        continue;
      }

      const pending = await controls.read(chatId);
      if (!hasPendingTurnInput(pending) || pending.pause) {
        callbacks.publishIdle(chatId);
        return;
      }
      if (
        pending.entries.some((entry) => entry.status === 'steering')
        || this.#mustStop(chatId)
      ) return;
      const next = nextQueuedTurn(pending);
      if (next && this.#awaitsHandoff(chatId, next)) return { kind: 'agent-handoff', entryId: next.id };
      if (this.#shouldHalt(chatId)) return;
      if (pending.entries.length > 0) {
        try {
          await this.deps.projectAdmission.assertAvailable(chatId, null);
        } catch (error) {
          if (!(error instanceof ProjectUnavailableError)) throw error;
          if (this.#shouldHalt(chatId)) return;
          const paused = await controls.pauseForUnavailableProject(chatId);
          if (!paused.changed) continue;
          callbacks.publishProjectUnavailable(chatId, error);
          return;
        }
      }
      if (this.#shouldHalt(chatId)) return;

      let options: RunAgentTurnOptions | undefined;
      let inputInserted = false;
      const admission = {
        failure: null as DomainError | null,
        attachmentEntryId: null as string | null,
      };
      let result: Awaited<ReturnType<ChatExecutionControlOperations['dequeueNextTurn']>>;
      try {
        // The dequeue transition and its synchronous registerQueued() callback
        // run inside the selection/admission lock; the callback itself stays
        // synchronous, so it never awaits inside the dequeue.
        result = await this.deps.runSelectionAdmissionExclusive(
          chatId,
          () => controls.dequeueNextTurn(chatId, (input) => {
            if (this.#shouldHalt(chatId)) throw halted;
            // A reorder since the read above can bring an entry for another owner to the head.
            if (input.kind === 'user' && this.#awaitsHandoff(chatId, input.entry)) throw handoffFirst;
            options = optionsForTurn(this.deps.getDrainOptions(chatId), input);
            callbacks.publishTurnStarted(chatId, options.turnId!);
            if (input.kind === 'control') {
              if (!callbacks.isControlInputViewCurrent(chatId, input.entry.transcriptViewId)) {
                logger.debug('queue: discarded stale control input', {
                  chatId,
                  entryId: input.entry.id,
                  transcriptViewId: input.entry.transcriptViewId,
                });
                return 'discarded';
              }
              callbacks.appendControlReceipt(chatId, input.entry);
              inputInserted = true;
              return 'inserted';
            }
            // The selection may have changed since enqueue. Throwing aborts the
            // dequeue uncommitted, so the entry and its attachments stay queued.
            if (input.entry.images.length > 0) {
              admission.attachmentEntryId = input.entry.id;
              this.deps.attachmentAdmission.assertSupported(chatId, input.entry.images);
              admission.attachmentEntryId = null;
            }
            try {
              inputInserted = callbacks.registerQueued(chatId, input.entry.content, options);
            } catch (error) {
              if (!isRecoverablePreambleAdmissionError(error)) throw error;
              admission.failure = error;
              return 'discarded';
            }
            return inputInserted ? 'inserted' : 'already-committed';
          }),
        );
      } catch (error) {
        if (error === halted) return;
        if (error === handoffFirst) continue;
        if (admission.attachmentEntryId && options) {
          // Readiness triggers a new drain after a retryable admission failure.
          if (error instanceof DomainError && error.retryable) return;
          logger.warn('queue: queued attachments unsupported by the current selection', {
            chatId,
            entryId: admission.attachmentEntryId,
            message: error instanceof Error ? error.message : String(error),
          });
          await this.#pauseAtEntry(chatId, admission.attachmentEntryId, error, options);
          return;
        }
        if (inputInserted) callbacks.discardPreparedInput(chatId, options?.clientMessageId);
        throw error;
      }
      if (!result) {
        const control = await controls.read(chatId);
        if (!hasPendingTurnInput(control)) callbacks.publishIdle(chatId);
        return;
      }
      if (!options) throw new Error('Queued input admission did not produce dispatch options');
      if (admission.failure) {
        logger.warn('queue: queued turn rejected before admission', {
          chatId,
          entryId: result.input.entry.id,
          code: admission.failure.code,
        });
        callbacks.publishTurnFailed(chatId, admission.failure.message, options);
        continue;
      }
      if (!result.inserted) continue;
      try {
        const input = result.input;
        const turn = executionTurnIdentity(options)!;
        const attempt = new QueueExecutionAttempt(
          turn,
          input.kind === 'user' ? input.entry.id : undefined,
        );
        const dispatchOptions = {
          ...options,
          executionAdmission: ownership.installAttempt(chatId, attempt),
        };
        const finalization = ownership.beginFinalization(chatId, turn.turnId!);
        if (input.kind === 'user') ownership.setActiveDrainEntry(chatId, input.entry.id);

        if (callbacks.isShuttingDown()) {
          finalization.settle('not-committed');
          callbacks.retireAttempt(chatId, attempt);
          return;
        }

        finalization.settle('committed');
        attempt.markLaunching();
        const shouldContinue = await this.#runEntry(chatId, input, dispatchOptions, attempt);
        if (!shouldContinue) return;
      } finally {
        if (result.input.kind === 'user') {
          callbacks.discardPreparedInput(chatId, options.clientMessageId);
        }
      }
    }
  }

  async #runEntry(
    chatId: string,
    input: DequeuedTurnInput,
    options: RunAgentTurnOptions,
    attempt: QueueExecutionAttempt,
  ): Promise<boolean> {
    const result = await this.#runProvider(chatId, input.entry, options, attempt);
    if (result.kind !== 'failed' || attempt.isSettled) return true;
    if (attempt.hasTerminalCommit) return false;

    const message = result.error instanceof Error ? result.error.message : String(result.error);
    logger.error('queue: queued turn failed:', {
      chatId,
      entryId: input.entry.id,
      inputKind: input.kind,
      message,
    });
    if (input.kind === 'user') await this.deps.controls.pauseAfterFailure(chatId, { kind: 'queued-turn-failed', entryId: input.entry.id });
    this.deps.callbacks.publishTurnFailed(chatId, message, options);
    if (!attempt.isSettled && !this.deps.turnRunner.isChatRunning(chatId)) this.deps.callbacks.retireAttempt(chatId, attempt);
    return input.kind === 'control';
  }

  async #runProvider(
    chatId: string,
    entry: StoredQueueEntry | StoredControlInputEntry,
    options: RunAgentTurnOptions,
    attempt: QueueExecutionAttempt,
  ): Promise<ProviderDispatchResult> {
    try {
      return await Promise.race([
        this.deps.turnRunner.runAgentTurn(chatId, entry.content, options)
          .then<ProviderDispatchResult, ProviderDispatchResult>(
            () => ({ kind: 'completed' }),
            (error) => ({ kind: 'failed', error }),
          ),
        attempt.waitUntilSettled().then((): ProviderDispatchResult => ({ kind: 'retired' })),
      ]);
    } catch (error) {
      return { kind: 'failed', error };
    }
  }
}

type ProviderDispatchResult =
  | { readonly kind: 'completed' }
  | { readonly kind: 'retired' }
  | { readonly kind: 'failed'; readonly error: unknown };
