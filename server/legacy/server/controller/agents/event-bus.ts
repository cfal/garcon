import type { AgentExecutionCommandType } from './session-types.js';
import type { CommandWorkingDirectory } from '../../../../../common/command-output.js';
import type { AgentRunFailureDetail } from '@garcon/server-agent-interface';
import { createLogger } from '../../common/log.js';
import { matchesTurnIdentity, type TurnReceiptOwner } from '../lib/turn-identity.js';
import type { LedgerRunEndedRow } from '../ledger/contracts.js';
import { dispatchListenersSequentially } from './listener-dispatch.js';

export interface TurnExecutionSnapshot {
  readonly agentId: string;
  readonly executorId: string;
  readonly projectPath: string;
  readonly transcriptViewId: string;
  readonly producerLease: { readonly closed: boolean };
}

const logger = createLogger('agents:event-bus');

export interface TurnEventMetadata {
  clientRequestId?: string;
  clientMessageId?: string;
  commandType?: AgentExecutionCommandType;
  upstreamRequestId?: string;
  turnId?: string;
  agentOwnershipEpoch?: string;
  turnOwner?: TurnReceiptOwner;
  entryIds?: readonly string[];
  executionSnapshot?: TurnExecutionSnapshot;
  workingDirectory?: CommandWorkingDirectory;
}

export type AgentRunCompletionOutcome = 'finished' | 'interrupted';

export class AgentEventBus {
  readonly #turnMetadataByChatId = new Map<string, TurnEventMetadata>();
  readonly #settledTurnByChatId = new Map<string, TurnEventMetadata>();
  readonly #sessionListeners = new Set<(chatId: string) => void | Promise<void>>();
  readonly #steerableListeners = new Set<(chatId: string) => void | Promise<void>>();
  readonly #finishedListeners = new Set<(
    chatId: string,
    exitCode: number,
    metadata: TurnEventMetadata | undefined,
    outcome: AgentRunCompletionOutcome,
  ) => void | Promise<void>>();
  readonly #failedListeners = new Set<(
    chatId: string,
    errorMessage: string,
    errorCode: string,
    metadata?: TurnEventMetadata,
  ) => void | Promise<void>>();

  trackTurn(chatId: string, opts: TurnEventMetadata): void {
    if (!opts.clientRequestId && !opts.commandType && !opts.turnId) {
      this.clearTurn(chatId);
      return;
    }
    const turn = turnMetadata(opts);
    const active = this.#turnMetadataByChatId.get(chatId);
    if (active && !matchesTurnIdentity(active, turn)) {
      throw new Error(`Cannot track a new turn while chat ${chatId} has an active turn`);
    }
    this.#setTurn(chatId, turn);
  }

  clearTurn(chatId: string): void {
    this.#turnMetadataByChatId.delete(chatId);
    this.#settledTurnByChatId.delete(chatId);
  }

  settleTurn(chatId: string, turn: TurnEventMetadata): void {
    const active = this.#turnMetadataByChatId.get(chatId);
    if (active && matchesTurnIdentity(active, turn)) {
      this.#turnMetadataByChatId.delete(chatId);
      this.#settledTurnByChatId.set(chatId, active);
    }
  }

  getActiveTurn(chatId: string): TurnEventMetadata | undefined {
    const metadata = this.#turnMetadataByChatId.get(chatId);
    return metadata ? { ...metadata } : undefined;
  }

  onSessionCreated(cb: (chatId: string) => void | Promise<void>): void {
    this.#sessionListeners.add(cb);
  }

  // Fires when the chat's active run can take steering input from now on.
  onRunSteerable(cb: (chatId: string) => void | Promise<void>): void {
    this.#steerableListeners.add(cb);
  }

  onFinished(
    cb: (
      chatId: string,
      exitCode: number,
      metadata: TurnEventMetadata | undefined,
      outcome: AgentRunCompletionOutcome,
    ) => void | Promise<void>,
  ): void {
    this.#finishedListeners.add(cb);
  }

  onFailed(
    cb: (
      chatId: string,
      errorMessage: string,
      errorCode: string,
      metadata?: TurnEventMetadata,
    ) => void | Promise<void>,
  ): void {
    this.#failedListeners.add(cb);
  }

  async publishSession(chatId: string): Promise<void> {
    await this.#dispatch('session', chatId, this.#sessionListeners, chatId);
  }

  async publishRunSteerable(chatId: string): Promise<void> {
    await this.#dispatch('run steerable', chatId, this.#steerableListeners, chatId);
  }

  async publishRunEnded(chatId: string, runId: string, row: LedgerRunEndedRow, workingDirectory?: CommandWorkingDirectory): Promise<void> {
    if (row.outcome === 'failed') {
      return this.publishRunFailed(chatId, runId, row.error ?? {
        code: 'INTERNAL_ERROR', message: 'Agent run failed',
      }, workingDirectory);
    }
    const captured = this.#terminalMetadata(chatId, runId);
    if (!captured) return;
    const metadata = { ...captured, ...(workingDirectory ? { workingDirectory } : {}) };
    this.#settledTurnByChatId.delete(chatId);
    this.#turnMetadataByChatId.delete(chatId);
    await this.#dispatch(
      'finished terminal',
      chatId,
      this.#finishedListeners,
      chatId,
      0,
      metadata,
      row.outcome,
    );
  }

  async publishRunFailed(chatId: string, runId: string, error: AgentRunFailureDetail, workingDirectory?: CommandWorkingDirectory): Promise<void> {
    const captured = this.#terminalMetadata(chatId, runId);
    if (!captured) return;
    const metadata = { ...captured, ...(workingDirectory ? { workingDirectory } : {}) };
    this.#settledTurnByChatId.delete(chatId);
    this.#turnMetadataByChatId.delete(chatId);
    await this.#dispatch('failed terminal', chatId, this.#failedListeners,
      chatId, error.message ?? error.code, error.code, metadata);
  }

  async #dispatch<Args extends readonly unknown[]>(
    event: string,
    chatId: string,
    listeners: Iterable<(...args: Args) => void | Promise<void>>,
    ...args: Args
  ): Promise<void> {
    await dispatchListenersSequentially(listeners, args, (error) => {
      logger.error('Agent event listener failed', {
        chatId,
        event,
        error: error instanceof Error ? error.message : String(error),
      });
    });
  }

  #setTurn(chatId: string, turn: TurnEventMetadata): void {
    this.#settledTurnByChatId.delete(chatId);
    this.#turnMetadataByChatId.set(chatId, turn);
  }

  #terminalMetadata(chatId: string, runId: string): TurnEventMetadata | null {
    const active = this.#turnMetadataByChatId.get(chatId);
    if (active?.turnId === runId) return active;
    const settled = this.#settledTurnByChatId.get(chatId);
    if (settled?.turnId === runId) return settled;
    logger.warn('Ignored ledger terminal for a non-active turn', { chatId, runId });
    return null;
  }

}

function turnMetadata(opts: TurnEventMetadata): TurnEventMetadata {
  return {
    ...(opts.clientRequestId ? { clientRequestId: opts.clientRequestId } : {}),
    ...(opts.commandType ? { commandType: opts.commandType } : {}),
    ...(opts.turnId ? { turnId: opts.turnId } : {}),
    ...(opts.clientMessageId ? { clientMessageId: opts.clientMessageId } : {}),
    ...(opts.upstreamRequestId ? { upstreamRequestId: opts.upstreamRequestId } : {}),
    ...(opts.agentOwnershipEpoch ? { agentOwnershipEpoch: opts.agentOwnershipEpoch } : {}),
    ...(opts.turnOwner ? { turnOwner: opts.turnOwner } : {}),
    ...(opts.executionSnapshot ? { executionSnapshot: opts.executionSnapshot } : {}),
  };
}
