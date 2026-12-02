import crypto from 'crypto';
import type {
  QueueEntryPlacement,
  SteerDeliveryOutcome,
} from '../../../common/chat-command-contracts.ts';
import type { AutomaticQueuePauseKind, QueueEntry } from '../../../common/queue-state.ts';
import type { AgentCommandImage } from '../../../common/ws-requests.ts';
import type {
  ChatStopIntent,
  ChatStopOutcome,
  UserMessagePresentation,
} from '../../../common/chat-types.ts';
import type {
  AgentSteerResult,
  AgentSteerTarget,
} from '@garcon/server-agent-interface';
import type {
  AgentExecutionCommandType,
  AgentExecutionAdmission,
  AgentSteerOptions,
  RunAgentTurnOptions,
} from '../agents/session-types.ts';
import {
  MAX_QUEUED_ATTACHMENT_BYTES,
  cloneStoredChatExecutionControl,
  type StoredChatExecutionControlState,
  type StoredControlInputEntry,
  type QueuedTurnOwner,
  type StoredQueueEntry,
} from './control-state.ts';
import type { AgentOwnerIdentity } from '../../../common/agent-owner.ts';
import { DomainError } from '../../common/domain-error.ts';
import type { TurnIdentity } from '../lib/turn-identity.ts';
import type { QueuedTurnFinalizationOutcome } from './turn-finalization-tracker.ts';
import type { QueueExecutionAttempt } from './execution-attempt.ts';
import type { WorkingDirectorySettlementPort } from '../projects/working-directory-settlement.js';
import type { QueuedSteerDeliveryOptions } from './queued-steer-delivery.ts';
import type {
  QueueCommandIdentity,
  TransitionContext,
  TransitionRejection,
} from './chat-execution-control-transitions.ts';

export type QueuedAgentHandoffOutcome = 'committed' | 'superseded' | 'deferred' | 'failed';

// Hands the chat off to the owner of the queued entry heading the queue. The
// implementation takes the chat's mutation lock and transcript-snapshot reservation, so the
// coordinator calls it only after the drain that found the entry has ended, and never awaits it
// from a caller that may hold that lock. `pauseOnFailure` runs before the reservation is
// released, so no drain can start the entry on the old owner in between.
export interface QueuedAgentHandoffPort {
  currentOwner(chatId: string): AgentOwnerIdentity | null;
  commit(input: {
    chatId: string;
    entryId: string;
    pauseOnFailure(error: unknown, entry: StoredQueueEntry): Promise<void>;
  }): Promise<QueuedAgentHandoffOutcome>;
}

export interface ChatExecutionCoordinatorOptions {
  queuedAgentHandoff: QueuedAgentHandoffPort;
  executionPolicy?: (chatId: string) => 'conversation' | 'literal';
  workingDirectorySettlement?: WorkingDirectorySettlementPort;
  projectAdmission: ProjectAdmissionPort;
  attachmentAdmission: QueuedAttachmentAdmissionPort;
  canDispatch: (chatId: string) => boolean;
  isControlInputViewCurrent: (chatId: string, viewId: string) => boolean;
  unsettledQueueReceiptKeys?: (chatId: string) => ReadonlySet<string>;
  appendControlReceipt?: (chatId: string, entry: StoredControlInputEntry) => void;
  resolveSteerContent?: QueuedSteerDeliveryOptions['resolveContent'];
}

export type UserInputAdmissionOptions = Pick<
  RunAgentTurnOptions,
  | 'clientRequestId'
  | 'clientMessageId'
  | 'transcriptViewId'
  | 'turnId'
  | 'model'
  | 'images'
  | 'excludedResendOrdinals'
  | 'questionReply'
> & {
  commandType?: AgentExecutionCommandType | 'steer';
  createdAt?: string; userMessagePresentation?: UserMessagePresentation;
};

export class QueueEntryMutationError extends DomainError {
  readonly control: StoredChatExecutionControlState;

  constructor(
    code:
      | 'QUEUE_ENTRY_NOT_FOUND'
      | 'QUEUE_ENTRY_ALREADY_SENT'
      | 'QUEUE_ENTRY_IN_FLIGHT'
      | 'QUEUE_ENTRY_REVISION_CONFLICT'
      | 'QUEUE_ENTRY_REORDER_CONFLICT',
    message: string,
    control: StoredChatExecutionControlState,
  ) {
    super(code, message, code === 'QUEUE_ENTRY_NOT_FOUND' ? 404 : 409);
    this.name = 'QueueEntryMutationError';
    this.control = cloneStoredChatExecutionControl(control);
  }
}

export class QueuePauseChangedError extends DomainError {
  readonly control: StoredChatExecutionControlState;

  constructor(control: StoredChatExecutionControlState) {
    super('QUEUE_PAUSE_CHANGED', 'The queue pause changed before it could be resumed', 409);
    this.name = 'QueuePauseChangedError';
    this.control = cloneStoredChatExecutionControl(control);
  }
}

export interface QueueCommandMutationResult {
  entryId: string;
  control: StoredChatExecutionControlState;
  duplicate: boolean;
}

export interface StopActiveTurnResult {
  outcome: ChatStopOutcome;
  control: StoredChatExecutionControlState;
}

export interface AcceptedExecutionCommand {
  key: string;
  chatId: string;
  clientRequestId: string;
  turnId?: string;
  entryId?: string;
}

export interface PreScheduleFailure {
  error: unknown;
  retryable: boolean;
  preserveForkPreparation?: boolean;
}

export interface CommandSettlementPort {
  markScheduled(
    command: AcceptedExecutionCommand,
    turnId: string,
  ): Promise<void>;
  markPreScheduleFailure(
    command: AcceptedExecutionCommand,
    failure: PreScheduleFailure,
  ): Promise<void>;
  settleQueueMutation(command: AcceptedExecutionCommand, entryId: string): Promise<void>;
  settleQueueMutationFailure(command: AcceptedExecutionCommand, error: unknown): Promise<void>;
  settleSteerSuccess(command: AcceptedExecutionCommand, turnId: string): Promise<void>;
  settleSteerFailure(
    command: AcceptedExecutionCommand,
    error: unknown,
    deliveryOutcome?: SteerDeliveryOutcome,
  ): Promise<void>;
  settleOperationFailure(command: AcceptedExecutionCommand, error: unknown): Promise<void>;
  settleDuplicateInput(command: AcceptedExecutionCommand): Promise<void>;
}

export interface DirectInputPreparation {
  operation: 'chat-start' | 'fork-run' | 'agent-handoff';
  prepare(context: DirectInputPreparationContext): Promise<void>;
  compensate(): Promise<void>;
}

export interface DirectInputPreparationContext {
  readonly signal: AbortSignal;
  assertAdmissionActive(): void;
}

export interface AcceptedDirectInput {
  command: AcceptedExecutionCommand;
  content: string;
  options: RunAgentTurnOptions;
  settlement: CommandSettlementPort;
  preparation?: DirectInputPreparation;
  dispatch?: (admission: AgentExecutionAdmission) => Promise<void>; userMessagePresentation?: UserMessagePresentation;
  // See ProjectAdmissionPort.assertAvailable.
  admissionDeadline: number | null;
}

export type DirectInputScheduleOutcome = 'scheduled' | 'duplicate';

export interface AcceptedDirectOperation {
  command: AcceptedExecutionCommand;
  settlement: CommandSettlementPort;
  dispatch: (admission: AgentExecutionAdmission) => Promise<void>;
  // See ProjectAdmissionPort.assertAvailable.
  admissionDeadline: number | null;
}

export interface AcceptedQueueCreate {
  command: AcceptedExecutionCommand & { entryId: string };
  content: string;
  images: readonly AgentCommandImage[];
  clientMessageId: string;
  transcriptViewId: string;
  excludedResendOrdinals?: readonly number[];
  // The caller validated an owner other than the current one against its destination.
  owner?: QueuedTurnOwner;
  settlement: CommandSettlementPort;
  // See ProjectAdmissionPort.assertAvailable.
  admissionDeadline: number | null;
}

export interface AcceptedQueueReplace {
  command: AcceptedExecutionCommand & { entryId: string };
  content: string;
  expectedRevision: number;
  settlement: CommandSettlementPort;
}

export interface AcceptedQueueDelete {
  command: AcceptedExecutionCommand & { entryId: string };
  settlement: CommandSettlementPort;
}

export interface AcceptedQueueMove {
  command: AcceptedExecutionCommand & { entryId: string };
  targetEntryId: string;
  placement: QueueEntryPlacement;
  expectedReorderRevision: number;
  expectedSourceRevision: number;
  expectedTargetRevision: number;
  settlement: CommandSettlementPort;
}

export interface CapturedSteerTarget {
  readonly attempt: QueueExecutionAttempt;
  readonly identity: Readonly<TurnIdentity> & { readonly turnId: string };
  readonly providerTarget: AgentSteerTarget | null;
  // Capture and delivery answer one request, so they share its interactive
  // deadline; null for background input, which holds no chat lock.
  readonly deadline: number | null;
}

export type ServerControlInput = Omit<StoredControlInputEntry, 'id'>;

export type ServerControlDisposition = 'delivered' | 'queued';

// Server control input steered into the running turn or queued, or the running
// turn that provably did not receive it and must settle before it is queued.
export type CapturedControlOffer =
  | { readonly kind: 'delivered' }
  | { readonly kind: 'after-turn'; readonly turnSettled: Promise<void> };

export type ServerControlOffer = CapturedControlOffer | { readonly kind: 'queued' };

export interface AcceptedSteerInput {
  questionReply?: RunAgentTurnOptions['questionReply'];
  command: AcceptedExecutionCommand;
  content: string;
  providerContent: string;
  clientMessageId: string;
  transcriptViewId: string;
  target: CapturedSteerTarget;
  settlement: CommandSettlementPort; userMessagePresentation?: UserMessagePresentation;
}

export interface AcceptedQueueEntrySteer extends AcceptedSteerInput {
  command: AcceptedExecutionCommand & { entryId: string };
  expectedRevision: number;
  expectedReorderRevision: number;
}

export interface AcceptedQueueEntrySteerOutcome extends AcceptedSteerOutcome {
  control: StoredChatExecutionControlState;
}

// A steer the active turn cannot take now, queued ahead of queued turns.
export interface AcceptedQueueSteerCreate {
  command: AcceptedExecutionCommand & { entryId: string };
  content: string;
  clientMessageId: string;
  transcriptViewId: string;
  settlement: CommandSettlementPort;
}

// A queued message whose Steer the active turn cannot take now, kept as a steer entry.
export interface AcceptedQueueEntrySteerMark {
  command: AcceptedExecutionCommand & { entryId: string };
  expectedRevision: number;
  expectedReorderRevision: number;
  settlement: CommandSettlementPort;
}

export interface AcceptedSteerOutcome {
  turnId: string;
  duplicate: boolean;
}

export interface DirectTurnReservation {
  readonly chatId: string;
  readonly reservationId: string;
  readonly executionAdmission: AgentExecutionAdmission;
}

export interface TranscriptSnapshotReservation {
  readonly chatId: string;
  readonly reservationId: string;
}

export interface AgentTurnRunnerPort {
  runAgentTurn(chatId: string, command: string, options: RunAgentTurnOptions): Promise<void>;
  captureSteerTarget(chatId: string, deadline: number | null): Promise<AgentSteerTarget | null>;
  steerInput(
    chatId: string,
    input: string,
    options: AgentSteerOptions,
    target: AgentSteerTarget | null,
    prepareDelivery: () => Promise<void>,
    deadline: number | null,
  ): Promise<AgentSteerResult>;
  abortSession(chatId: string): Promise<boolean>;
  isChatRunning(chatId: string): boolean;
}

export interface ProjectAdmissionPort {
  // Inspects the project within the interactive deadline of an operation holding
  // a chat or queue-control lock; background work passes null and keeps the
  // call's own deadline.
  assertAvailable(chatId: string, deadline: number | null): Promise<void>;
}

// Checks queued attachments against the chat's current execution selection.
// Synchronous so dequeue can check inside the block that reads that selection.
export interface QueuedAttachmentAdmissionPort {
  assertSupported(chatId: string, attachments: readonly AgentCommandImage[]): void;
}

export type ExecutionControlUpdatedCallback = (
  chatId: string,
  control: StoredChatExecutionControlState,
) => void;
export type SessionStoppedCallback = (
  chatId: string,
  outcome: ChatStopOutcome,
  intent: ChatStopIntent,
  interruptedTurn?: TurnIdentity,
) => void;
export type ChatIdleCallback = (chatId: string) => void;
export type ProjectUnavailableCallback = (
  chatId: string,
  error: import('../../common/domain-error.ts').ProjectUnavailableError,
) => void;
export type ProcessingInvalidatedCallback = (chatId: string) => void;
export type InputAcceptedCallback = (chatId: string, runId?: string) => void;
export type TurnStartedCallback = (chatId: string, runId: string) => void;
export type TurnFailedCallback = (
  chatId: string,
  errorMessage: string,
  options: RunAgentTurnOptions,
) => void;
export type TurnSettledCallback = (chatId: string, turn: TurnIdentity | undefined) => void;
export type QueueDrainOptionsResolver = (chatId: string) => RunAgentTurnOptions;
export type ChatExistsResolver = (chatId: string) => boolean;

export interface ChatExecutionCoordinatorEvents {
  'execution-control-updated': Parameters<ExecutionControlUpdatedCallback>;
  'session-stopped': Parameters<SessionStoppedCallback>;
  'chat-idle': Parameters<ChatIdleCallback>;
  'project-unavailable': Parameters<ProjectUnavailableCallback>;
  'turn-failed': Parameters<TurnFailedCallback>;
  'turn-settled': Parameters<TurnSettledCallback>;
  'processing-invalidated': Parameters<ProcessingInvalidatedCallback>;
  'input-accepted': Parameters<InputAcceptedCallback>;
  'turn-started': Parameters<TurnStartedCallback>;
}

export type DrainSuppressionReason = 'abort' | 'manual-stop' | 'deletion';

// Accepted-command surface consumed by the command service and route handlers.
export interface ChatExecutionCommands {
  deleteChatQueueFile(chatId: string): Promise<void>;
  scheduleDirectInput(input: AcceptedDirectInput): Promise<DirectInputScheduleOutcome>;
  runInitialInput(input: AcceptedDirectInput): Promise<void>;
  scheduleDirectOperation(input: AcceptedDirectOperation): Promise<void>;
  enqueueAccepted(input: AcceptedQueueCreate): Promise<QueueCommandMutationResult>;
  replaceAccepted(input: AcceptedQueueReplace): Promise<QueueCommandMutationResult>;
  deleteAccepted(input: AcceptedQueueDelete): Promise<QueueCommandMutationResult>;
  moveAccepted(input: AcceptedQueueMove): Promise<QueueCommandMutationResult>;
  captureSteerTarget(chatId: string, deadline: number): Promise<CapturedSteerTarget | null>;
  deliverAcceptedSteer(input: AcceptedSteerInput): Promise<AcceptedSteerOutcome>;
  deliverAcceptedQueueEntrySteer(
    input: AcceptedQueueEntrySteer,
  ): Promise<AcceptedQueueEntrySteerOutcome>;
  enqueueAcceptedSteer(input: AcceptedQueueSteerCreate): Promise<QueueCommandMutationResult>;
  markAcceptedQueueEntrySteer(input: AcceptedQueueEntrySteerMark): Promise<StoredChatExecutionControlState>;
  recoverQueueEntrySteer(chatId: string, entryId: string): Promise<StoredChatExecutionControlState>;
  stopActiveTurn(chatId: string): Promise<StopActiveTurnResult>;
  interruptActiveTurn(chatId: string): Promise<ChatStopOutcome>;
  abortForChatDeletion(chatId: string): Promise<boolean>;
  rollbackChatDeletion(chatId: string): void;
  reserveTranscriptSnapshot(chatId: string): TranscriptSnapshotReservation;
  replaceTurnWithTranscriptSnapshotReservation(
    chatId: string,
    turn: TurnIdentity,
  ): TranscriptSnapshotReservation | null;
  releaseTranscriptSnapshot(reservation: TranscriptSnapshotReservation): Promise<void>;
  waitForDispatches(): Promise<void>;
  ownsExecution(chatId: string): boolean;
  readChatExecutionControl(chatId: string): Promise<StoredChatExecutionControlState>;
  // Serializes a decision with queue mutations; callbacks must not re-enter queue operations.
  withChatExecutionControl<T>(chatId: string, operation: (control: StoredChatExecutionControlState) => Promise<T>): Promise<T>;
  clearChatQueue(chatId: string): Promise<StoredChatExecutionControlState>;
  discardPendingChatInput(chatId: string): Promise<StoredChatExecutionControlState>;
  pauseChatQueue(chatId: string): Promise<StoredChatExecutionControlState>;
  resumeChatQueue(chatId: string, pauseId: string): Promise<StoredChatExecutionControlState>;
  resumeAndDrain(chatId: string, pauseId: string): Promise<StoredChatExecutionControlState>;
}

// Shutdown and recovery surface consumed by the server lifecycle.
export interface ChatExecutionLifecycle {
  beginShutdown(): string[];
  abortForShutdown(chatId: string): Promise<boolean>;
  waitForExecutionOwners(): Promise<void>;
  waitForDispatches(): Promise<void>;
  getQueuedTurnFinalization(
    chatId: string,
    turnId: string | undefined,
  ): Promise<QueuedTurnFinalizationOutcome> | null;
}

// Read-only surface consumed by WebSocket and route handlers.
export interface ChatExecutionQueries {
  readChatExecutionControl(chatId: string): Promise<StoredChatExecutionControlState>;
  ownsExecution(chatId: string): boolean;
  isChatTurnReserved(chatId: string): boolean;
  getTurnReservedChatIds(): string[];
  isChatStopInFlight(chatId: string): boolean;
}

// Full composition-root surface: the facets plus the direct-turn and low-level
// queue operations that no external consumer needs through a facet.
export interface ChatExecutionService
  extends ChatExecutionCommands, ChatExecutionLifecycle, ChatExecutionQueries {
  admitUserInput(
    chatId: string,
    command: string,
    options: UserInputAdmissionOptions,
  ): Promise<boolean>;
  reserveDirectTurn(chatId: string, turn?: TurnIdentity): DirectTurnReservation;
  assertDirectTurnReservationActive(reservation: DirectTurnReservation): void;
  releaseDirectTurn(reservation: DirectTurnReservation): Promise<void>;
  completeDirectTurn(reservation: DirectTurnReservation): Promise<void>;
  failDirectTurn(reservation: DirectTurnReservation): Promise<void>;
  runReservedTurn(
    reservation: DirectTurnReservation,
    command: string,
    options: RunAgentTurnOptions,
  ): Promise<void>;
  triggerDrain(chatId: string): Promise<void>;
  createChatQueueEntry(
    chatId: string,
    content: string,
    command?: QueueCommandIdentity,
  ): Promise<QueueCommandMutationResult & { entry: QueueEntry | null }>;
  replaceChatQueueEntry(
    chatId: string,
    entryId: string,
    content: string,
    expectedRevision: number,
    command?: QueueCommandIdentity,
  ): Promise<QueueCommandMutationResult & { entry: QueueEntry | null }>;
  deleteChatQueueEntry(
    chatId: string,
    entryId: string,
    command?: QueueCommandIdentity,
  ): Promise<QueueCommandMutationResult>;
  moveChatQueueEntry(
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
  ): Promise<QueueCommandMutationResult & { rebased: boolean | null }>;
  requeueAndPauseChat(
    chatId: string,
    entryId: string,
    kind: AutomaticQueuePauseKind,
  ): Promise<StoredChatExecutionControlState>;
}

export function transitionContext(
  unsettledQueueReceiptKeys: () => ReadonlySet<string> = () => new Set(),
): TransitionContext {
  return {
    now: new Date().toISOString(),
    newId: () => crypto.randomUUID(),
    unsettledQueueReceiptKeys,
  };
}

export function executionTurnIdentity(turn: TurnIdentity): TurnIdentity | undefined {
  if (!turn.turnId && !turn.clientRequestId) return undefined;
  return {
    ...(turn.turnId ? { turnId: turn.turnId } : {}),
    ...(turn.clientRequestId ? { clientRequestId: turn.clientRequestId } : {}),
  };
}

export function transitionError(
  rejection: TransitionRejection,
  control: StoredChatExecutionControlState,
): DomainError {
  switch (rejection.code) {
    case 'VALIDATION_FAILED':
      return new DomainError('VALIDATION_FAILED', 'content or attachments are required', 400);
    case 'IDEMPOTENCY_CONFLICT':
      return new DomainError(
        'IDEMPOTENCY_CONFLICT',
        `Client message ${rejection.clientMessageId} was already queued with different content`,
        409,
      );
    case 'QUEUE_ENTRY_NOT_FOUND':
      return new QueueEntryMutationError(
        rejection.code,
        'This queued message is no longer available',
        control,
      );
    case 'QUEUE_ENTRY_ALREADY_SENT':
      return new QueueEntryMutationError(
        rejection.code,
        'This queued message has already been sent',
        control,
      );
    case 'QUEUE_ENTRY_IN_FLIGHT':
      return new QueueEntryMutationError(
        rejection.code,
        'This queued message is already being steered',
        control,
      );
    case 'QUEUE_ENTRY_REVISION_CONFLICT':
      return new QueueEntryMutationError(
        rejection.code,
        'This queued message changed before it could be saved',
        control,
      );
    case 'QUEUE_ENTRY_REORDER_CONFLICT':
      return new QueueEntryMutationError(
        rejection.code,
        'The queue order changed before the item could be moved',
        control,
      );
    case 'QUEUE_PAUSE_CHANGED':
      return new QueuePauseChangedError(control);
    case 'CONTROL_INPUT_QUEUE_FULL':
      return new DomainError(
        'CONTROL_INPUT_QUEUE_FULL',
        'The inter-agent control input lane is full',
        409,
      );
    case 'QUEUE_ATTACHMENTS_FULL':
      return new DomainError(
        'QUEUE_ATTACHMENTS_FULL',
        `Queued attachments are limited to ${MAX_QUEUED_ATTACHMENT_BYTES / (1024 * 1024)} MB per chat. `
          + 'Send or remove queued messages with attachments first.',
        409,
      );
  }
}
