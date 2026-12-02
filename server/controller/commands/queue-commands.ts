import crypto from 'crypto';
import { isSameAgentOwner } from '../../../common/agent-owner.js';
import { hasLeadingSlashCommand, scheduledPromptSelectionMatches } from '../../../common/scheduled-prompts.js';
import type {
  QueueEntryCommandResponse,
  QueueEntryCreateCommandRequest,
  QueueEntryDeleteCommandRequest,
  QueueEntryDeleteResponse,
  QueueEntryMoveCommandRequest,
  QueueEntryReplaceCommandRequest,
  QueueMutationResponse,
} from '../../../common/chat-command-contracts.js';
import { QueueEntryMutationError } from '../chat-execution/chat-execution-coordinator.js';
import {
  hasPendingTurnInput,
  toClientChatExecutionControlState,
  type QueuedTurnOwner,
} from '../chat-execution/control-state.ts';
import type { CommandLedgerRecord, LedgerAcceptInput } from './command-ledger.js';
import {
  CommandSupport,
  CommandValidationError,
  commandResultFromRecord,
  type QueueMutationInput,
  type ScheduledExistingChatInput,
  type ScheduledExistingChatOutcome,
} from './command-support.js';

export class QueueCommands {
  constructor(private readonly support: CommandSupport) {}

  private get deps() {
    return this.support.deps;
  }

  async submitQueueEntryCreate(input: QueueEntryCreateCommandRequest): Promise<QueueEntryCommandResponse> {
    this.support.requireChat(input.chatId);
    this.support.assertContent(input.content, input.images);
    return this.support.withChatMutationLock(input.chatId, async (deadline) => {
      await this.support.assertCurrentTranscriptView(input.chatId, input.transcriptViewId);
      return this.submitQueueEntryCreateLocked(input, deadline);
    });
  }

  async submitQueueEntryReplace(input: QueueEntryReplaceCommandRequest): Promise<QueueEntryCommandResponse> {
    this.support.requireChat(input.chatId);
    const entryId = this.support.requireQueueEntryId(input.entryId);
    if (!Number.isInteger(input.expectedRevision) || input.expectedRevision < 1) {
      throw new CommandValidationError('VALIDATION_FAILED', 'expectedRevision must be a positive integer');
    }
    return this.support.withChatMutationLock(input.chatId, async () => {
      const content = input.content;
      const ledger = await this.deps.ledger.accept({
        commandType: 'queue-entry-replace',
        chatId: input.chatId,
        clientRequestId: this.support.requireClientRequestId(input.clientRequestId),
        payload: {
          chatId: input.chatId,
          entryId,
          content,
          expectedRevision: input.expectedRevision,
        },
        entryId,
      });
      this.support.throwOnConflict(ledger, 'clientRequestId was reused with different payload');
      const recoveringAcceptedCommand = ledger.kind === 'duplicate' && ledger.record.status === 'accepted';
      if (ledger.kind === 'duplicate' && !recoveringAcceptedCommand) {
        await this.throwRecordedQueueMutationFailure(ledger.record);
        return {
          ...commandResultFromRecord(ledger.record, 'duplicate'),
          entryId: ledger.record.entryId ?? entryId,
          control: toClientChatExecutionControlState(
            await this.deps.queue.readChatExecutionControl(input.chatId),
          ),
        };
      }

      const result = await this.deps.queue.replaceAccepted({
        command: {
          key: ledger.record.key,
          chatId: input.chatId,
          clientRequestId: ledger.record.clientRequestId,
          entryId,
        },
        content,
        expectedRevision: input.expectedRevision,
        settlement: this.support.settlement,
      });
      return {
        ...commandResultFromRecord(
          ledger.record,
          recoveringAcceptedCommand || result.duplicate ? 'duplicate' : 'accepted',
        ),
        entryId,
        control: toClientChatExecutionControlState(result.control),
      };
    });
  }

  async submitQueueEntryDelete(input: QueueEntryDeleteCommandRequest): Promise<QueueEntryDeleteResponse> {
    this.support.requireChat(input.chatId);
    const entryId = this.support.requireQueueEntryId(input.entryId);
    return this.support.withChatMutationLock(input.chatId, async () => {
      const ledger = await this.deps.ledger.accept({
        commandType: 'queue-entry-delete',
        chatId: input.chatId,
        clientRequestId: this.support.requireClientRequestId(input.clientRequestId),
        payload: { chatId: input.chatId, entryId },
        entryId,
      });
      this.support.throwOnConflict(ledger, 'clientRequestId was reused with different payload');
      const recoveringAcceptedCommand = ledger.kind === 'duplicate' && ledger.record.status === 'accepted';
      if (ledger.kind === 'duplicate' && !recoveringAcceptedCommand) {
        await this.throwRecordedQueueMutationFailure(ledger.record);
        return {
          ...commandResultFromRecord(ledger.record, 'duplicate'),
          entryId: ledger.record.entryId ?? entryId,
          control: toClientChatExecutionControlState(
            await this.deps.queue.readChatExecutionControl(input.chatId),
          ),
        };
      }

      const result = await this.deps.queue.deleteAccepted({
        command: {
          key: ledger.record.key,
          chatId: input.chatId,
          clientRequestId: ledger.record.clientRequestId,
          entryId,
        },
        settlement: this.support.settlement,
      });
      return {
        ...commandResultFromRecord(
          ledger.record,
          recoveringAcceptedCommand || result.duplicate ? 'duplicate' : 'accepted',
        ),
        entryId,
        control: toClientChatExecutionControlState(result.control),
      };
    });
  }

  async submitQueueEntryMove(
    input: QueueEntryMoveCommandRequest,
  ): Promise<QueueEntryCommandResponse> {
    this.support.requireChat(input.chatId);
    const entryId = this.support.requireQueueEntryId(input.entryId);
    const targetEntryId = this.support.requireQueueEntryId(input.targetEntryId, 'targetEntryId');
    if (entryId === targetEntryId) {
      throw new CommandValidationError(
        'VALIDATION_FAILED',
        'entryId and a different targetEntryId are required',
      );
    }
    if (input.placement !== 'before' && input.placement !== 'after') {
      throw new CommandValidationError('VALIDATION_FAILED', 'placement must be before or after');
    }
    if (
      !Number.isSafeInteger(input.expectedReorderRevision)
      || input.expectedReorderRevision < 0
      || !Number.isSafeInteger(input.expectedSourceRevision)
      || input.expectedSourceRevision < 1
      || !Number.isSafeInteger(input.expectedTargetRevision)
      || input.expectedTargetRevision < 1
    ) {
      throw new CommandValidationError('VALIDATION_FAILED', 'Move revisions are invalid');
    }

    return this.support.withChatMutationLock(input.chatId, async () => {
      const ledger = await this.deps.ledger.accept({
        commandType: 'queue-entry-move',
        chatId: input.chatId,
        clientRequestId: this.support.requireClientRequestId(input.clientRequestId),
        payload: {
          chatId: input.chatId,
          entryId,
          targetEntryId,
          placement: input.placement,
          expectedReorderRevision: input.expectedReorderRevision,
          expectedSourceRevision: input.expectedSourceRevision,
          expectedTargetRevision: input.expectedTargetRevision,
        },
        entryId,
      });
      this.support.throwOnConflict(ledger, 'clientRequestId was reused with different payload');
      const recoveringAcceptedCommand = ledger.kind === 'duplicate'
        && ledger.record.status === 'accepted';
      if (ledger.kind === 'duplicate' && !recoveringAcceptedCommand) {
        await this.throwRecordedQueueMutationFailure(ledger.record);
        return {
          ...commandResultFromRecord(ledger.record, 'duplicate'),
          entryId: ledger.record.entryId ?? entryId,
          control: toClientChatExecutionControlState(
            await this.deps.queue.readChatExecutionControl(input.chatId),
          ),
        };
      }

      const result = await this.deps.queue.moveAccepted({
        command: {
          key: ledger.record.key,
          chatId: input.chatId,
          clientRequestId: ledger.record.clientRequestId,
          entryId,
        },
        targetEntryId,
        placement: input.placement,
        expectedReorderRevision: input.expectedReorderRevision,
        expectedSourceRevision: input.expectedSourceRevision,
        expectedTargetRevision: input.expectedTargetRevision,
        settlement: this.support.settlement,
      });
      return {
        ...commandResultFromRecord(
          ledger.record,
          recoveringAcceptedCommand || result.duplicate ? 'duplicate' : 'accepted',
        ),
        entryId,
        control: toClientChatExecutionControlState(result.control),
      };
    });
  }

  async submitScheduledExistingChat(input: ScheduledExistingChatInput): Promise<ScheduledExistingChatOutcome> {
    const chatId = input.chatId.trim();
    this.support.assertContent(input.command);
    return this.support.withChatMutationLock(chatId, async (deadline) => {
      const session = this.deps.chats.getChat(chatId);
      if (!session) {
        throw new CommandValidationError('SESSION_NOT_FOUND', 'Session not found', 404);
      }
      if (input.expectedSelection && !scheduledPromptSelectionMatches(input.expectedSelection, session)) {
        throw new CommandValidationError('VALIDATION_FAILED', 'Scheduled input was not sent because the chat execution mode or owner changed. Recreate the schedule for the intended mode.', 409);
      }
      const policy = this.deps.agents.executionPolicy(session.agentId, session.executorId);
      if (policy === 'literal' && !input.expectedSelection) {
        throw new CommandValidationError('VALIDATION_FAILED', 'Scheduled input has no captured execution mode. Recreate the schedule before sending it to a literal agent.', 409);
      }
      const command = policy === 'conversation' ? input.command.trim() : input.command;
      if (policy === 'conversation' && hasLeadingSlashCommand(command)) {
        throw new CommandValidationError('VALIDATION_FAILED', 'Scheduled prompts cannot start with a slash command');
      }
      const transcriptViewId = input.transcriptViewId
        ?? await this.deps.agents.currentTranscriptViewId(chatId);
      await this.support.assertCurrentTranscriptView(chatId, transcriptViewId);
      const busy = this.deps.queue.ownsExecution(chatId);
      const control = await this.deps.queue.readChatExecutionControl(chatId);
      const queueBlocksDirectRun = hasPendingTurnInput(control)
        || control.pause !== null;
      if ((busy || queueBlocksDirectRun) && input.busyBehavior === 'skip') {
        return { type: 'skipped-busy', chatId };
      }
      if (busy || queueBlocksDirectRun) {
        // A captured selection names the current owner, which any queued handoff ahead replaces.
        if (input.expectedSelection && control.entries.some((entry) => entry.owner && !isSameAgentOwner(entry.owner, session))) {
          throw new CommandValidationError('VALIDATION_FAILED', 'Scheduled input was not sent because the chat execution mode or owner changed. Recreate the schedule for the intended mode.', 409);
        }
        const result = await this.submitQueueEntryCreateLocked({
          chatId,
          content: command,
          clientRequestId: input.clientRequestId,
          clientMessageId: input.clientMessageId,
          transcriptViewId,
        }, deadline);
        return { type: 'queued', chatId, entryId: result.entryId };
      }
      await this.support.submitHttpRun({
        chatId,
        transcriptViewId,
        command,
        clientRequestId: input.clientRequestId,
        clientMessageId: input.clientMessageId,
        options: {},
      }, deadline);
      return { type: 'sent', chatId };
    });
  }

  async mutateQueue(input: QueueMutationInput): Promise<QueueMutationResponse> {
    this.support.requireChat(input.chatId);
    return this.support.withChatMutationLock(input.chatId, () => this.mutateQueueLocked(input));
  }

  private async submitQueueEntryCreateLocked(
    input: QueueEntryCreateCommandRequest,
    deadline: number,
  ): Promise<QueueEntryCommandResponse> {
    const content = input.content;
    const preparedEntryId = crypto.randomUUID();
    const acceptance: LedgerAcceptInput = {
      commandType: 'queue-entry-create',
      chatId: input.chatId,
      clientRequestId: this.support.requireClientRequestId(input.clientRequestId),
      payload: {
        chatId: input.chatId,
        transcriptViewId: input.transcriptViewId,
        clientMessageId: input.clientMessageId,
        excludedResendOrdinals: input.excludedResendOrdinals,
        content,
        images: input.images,
        expectedModel: input.expectedModel,
        expectedAgentId: input.expectedAgentId,
        expectedAgentOwnershipEpoch: input.expectedAgentOwnershipEpoch,
        handoff: input.handoff,
      },
      entryId: preparedEntryId,
    };
    const observed = await this.deps.ledger.observe(acceptance);
    let owner: QueuedTurnOwner | undefined;
    // A retry whose entry is already queued resolves to that entry without revalidating it.
    const alreadyQueued = (await this.deps.queue.readChatExecutionControl(input.chatId)).entries.some((entry) => (
      entry.submission?.clientMessageId === input.clientMessageId && entry.submission.transcriptViewId === input.transcriptViewId
    ));
    if (!alreadyQueued && (!observed || (observed.kind === 'duplicate' && observed.record.status === 'accepted'))) {
      this.assertQueueSelection(input);
      owner = await this.queuedTurnOwner(input, deadline);
    }
    const ledger = observed ?? await this.deps.ledger.accept(acceptance);
    this.support.throwOnConflict(ledger, 'clientRequestId was reused with different payload');
    const recoveringAcceptedCommand = ledger.kind === 'duplicate' && ledger.record.status === 'accepted';
    if (ledger.kind === 'duplicate' && !recoveringAcceptedCommand) {
      return {
        ...commandResultFromRecord(ledger.record, 'duplicate'),
        entryId: ledger.record.entryId ?? preparedEntryId,
        control: toClientChatExecutionControlState(
          await this.deps.queue.readChatExecutionControl(input.chatId),
        ),
      };
    }

    const result = await this.deps.queue.enqueueAccepted({
      command: {
        key: ledger.record.key,
        chatId: input.chatId,
        clientRequestId: ledger.record.clientRequestId,
        entryId: ledger.record.entryId ?? preparedEntryId,
      },
      content,
      images: input.images ?? [],
      clientMessageId: input.clientMessageId,
      transcriptViewId: input.transcriptViewId,
      excludedResendOrdinals: input.excludedResendOrdinals,
      ...(owner ? { owner } : {}),
      settlement: this.support.settlement,
      admissionDeadline: deadline,
    });
    return {
      ...commandResultFromRecord(
        ledger.record,
        recoveringAcceptedCommand || result.duplicate ? 'duplicate' : 'accepted',
      ),
      entryId: result.entryId,
      control: toClientChatExecutionControlState(result.control),
    };
  }

  private async mutateQueueLocked(input: QueueMutationInput): Promise<QueueMutationResponse> {
    let queue;
    if (input.action === 'clear') {
      queue = await this.deps.queue.clearChatQueue(input.chatId);
    } else if (input.action === 'pause') {
      queue = await this.deps.queue.pauseChatQueue(input.chatId);
    } else {
      if (!input.pauseId) {
        throw new CommandValidationError('VALIDATION_FAILED', 'pauseId is required', 400);
      }
      queue = await this.deps.queue.resumeAndDrain(input.chatId, input.pauseId);
    }
    return {
      success: true,
      chatId: input.chatId,
      control: toClientChatExecutionControlState(queue),
    };
  }

  private assertQueueSelection(input: QueueEntryCreateCommandRequest): void {
    const chat = this.deps.chats.getChat(input.chatId);
    if (!chat) throw new CommandValidationError('SESSION_NOT_FOUND', 'Session not found', 404);
    if (input.expectedAgentOwnershipEpoch !== undefined && input.expectedAgentOwnershipEpoch !== chat.agentOwnershipEpoch) {
      throw new CommandValidationError('STALE_CHAT_OWNERSHIP', 'Chat ownership changed before the message was queued.', 409);
    }
    if (input.expectedAgentId !== undefined && input.expectedAgentId !== chat.agentId) {
      throw new CommandValidationError('EXPECTED_AGENT_MISMATCH', 'Chat agent changed before the message was queued.', 409);
    }
    if (input.expectedModel !== undefined && input.expectedModel !== chat.model
      && this.deps.agents.executionPolicy(chat.agentId, chat.executorId) === 'literal') {
      throw new CommandValidationError('VALIDATION_FAILED', 'Execution mode changed before the message was queued.', 409);
    }
  }

  private async queuedTurnOwner(
    input: QueueEntryCreateCommandRequest,
    deadline: number,
  ): Promise<QueuedTurnOwner> {
    const chat = this.deps.chats.getChat(input.chatId);
    if (!chat) throw new CommandValidationError('SESSION_NOT_FOUND', 'Session not found', 404);
    const { owner, resolved } = await this.deps.queuedHandoffs.ownerFor({
      chatId: input.chatId, chat, handoff: input.handoff, clientMessageId: input.clientMessageId, deadline,
    });
    if (!isSameAgentOwner(owner, chat)) {
      this.support.assertAttachmentsSupported({ ...(resolved ?? owner), attachments: input.images ?? [] });
    }
    return owner;
  }

  private async throwRecordedQueueMutationFailure(record: CommandLedgerRecord): Promise<void> {
    if (record.status !== 'rejected') return;
    if (
      record.errorCode !== 'QUEUE_ENTRY_NOT_FOUND'
      && record.errorCode !== 'QUEUE_ENTRY_ALREADY_SENT'
      && record.errorCode !== 'QUEUE_ENTRY_IN_FLIGHT'
      && record.errorCode !== 'QUEUE_ENTRY_REVISION_CONFLICT'
      && record.errorCode !== 'QUEUE_ENTRY_REORDER_CONFLICT'
    ) {
      return;
    }

    throw new QueueEntryMutationError(
      record.errorCode,
      record.error ?? 'The queued message could not be changed',
      await this.deps.queue.readChatExecutionControl(record.chatId),
    );
  }
}
