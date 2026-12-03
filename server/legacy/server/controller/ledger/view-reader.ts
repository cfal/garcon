import type {
  TranscriptMessage,
  TranscriptPage as PresentedTranscriptPage,
  TranscriptReplayResult,
} from '../../../../../common/chat-view.js';
import { CHAT_MESSAGES_MAX_LIMIT } from '../../../../../common/chat-view.js';
import type { TicketSource } from '../../../../../common/tickets.js';
import type { TicketSourceResolution } from '../../../../../common/ticket-source-navigation.js';
import { TranscriptHistoryUnavailableError } from '../chats/errors.js';
import { DomainError, ValidationDomainError } from '../../common/domain-error.js';
import {
  parseTranscriptAnchorRequest,
  TranscriptAnchorRequestError,
  type TranscriptAnchorRequest,
} from '../../../../../common/transcript-anchor-page.js';
import type { TranscriptAnchorRead } from '../chats/chat-message-reader.js';
import type { TranscriptAdoptionService } from './adoption.js';
import type { TranscriptViewId } from './contracts.js';
import {
  InvalidTranscriptReplayRequestError,
  LedgerFencedError,
  StaleTranscriptViewError,
  TranscriptViewNotInitializedError,
} from './errors.js';
import { ledgerRowsToTranscriptMessages } from './presentation.js';
import type { TranscriptLedgerService } from './service.js';
import type { StoredLedgerRow } from './codec.js';

// Admission precedes capture and remains held until its consumer releases the rows.
const MAX_STORED_SNAPSHOTS = 4;

export class TranscriptViewReader {
  readonly #ledger: TranscriptLedgerService;
  readonly #adoption: TranscriptAdoptionService;
  readonly #snapshotShutdown = new AbortController();
  #storedSnapshots = 0;

  constructor(
    ledger: TranscriptLedgerService,
    adoption: TranscriptAdoptionService,
  ) {
    this.#ledger = ledger;
    this.#adoption = adoption;
  }

  close(): void {
    this.#snapshotShutdown.abort(new DomainError('SERVER_SHUTTING_DOWN', 'Server is shutting down', 503, true));
  }

  async page(
    chatId: string,
    limit: number,
    beforeOrdinal?: number,
    expectedTranscriptViewId?: string,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<PresentedTranscriptPage> {
    return readWithFenceTranslation(() => this.#page(
      chatId,
      limit,
      beforeOrdinal,
      expectedTranscriptViewId,
      signal,
    ));
  }

  async anchorPage(
    request: TranscriptAnchorRequest,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<TranscriptAnchorRead> {
    try {
      request = parseTranscriptAnchorRequest(request);
    } catch (error) {
      if (error instanceof TranscriptAnchorRequestError) throw new ValidationDomainError(error.message);
      throw error;
    }
    return readWithFenceTranslation(async () => {
      const readSignal = AbortSignal.any([signal, this.#snapshotShutdown.signal]);
      readSignal.throwIfAborted();
      const view = await this.#adoption.ensure(request.chatId, readSignal);
      const assertCurrent = () => {
        readSignal.throwIfAborted();
        const current = this.#ledger.existingCurrentView(request.chatId);
        if (!current) throw new TranscriptViewNotInitializedError(request.chatId);
        if (current.viewId !== view.viewId) {
          throw new StaleTranscriptViewError(request.chatId, view.viewId, current.viewId);
        }
      };
      assertCurrent();
      if (request.transcriptViewId !== undefined && view.viewId !== request.transcriptViewId) {
        throw new StaleTranscriptViewError(request.chatId, request.transcriptViewId, view.viewId);
      }
      const head = this.#ledger.highWatermark(request.chatId);
      if (head.viewId !== view.viewId) {
        throw new StaleTranscriptViewError(request.chatId, view.viewId, head.viewId);
      }
      const watermarkOrdinal = request.watermarkOrdinal ?? head.ordinal;
      const cursorOrdinal = request.cursorOrdinal ?? (request.direction === 'backward' ? watermarkOrdinal + 1 : 0);
      if (watermarkOrdinal > head.ordinal || cursorOrdinal > head.ordinal + (request.direction === 'backward' ? 1 : 0)) {
        throw new DomainError('TRANSCRIPT_CURSOR_AHEAD', 'Transcript cursor is ahead of the current view', 409);
      }
      const { rows, ...coverage } = await this.#ledger.anchorPage(request.chatId, view.viewId, {
        direction: request.direction,
        cursorOrdinal,
        watermarkOrdinal,
        anchorsRemaining: request.anchorsRemaining,
      }, readSignal);
      assertCurrent();
      return {
        ...coverage,
        direction: request.direction,
        transcriptViewId: view.viewId,
        watermarkOrdinal,
        lastOrdinal: head.ordinal,
        messages: ledgerRowsToTranscriptMessages(rows),
      };
    });
  }

  async resolveTicketSource(source: TicketSource, signal?: AbortSignal): Promise<TicketSourceResolution> {
    return readWithFenceTranslation(async () => {
      signal?.throwIfAborted();
      const { chatId, transcriptViewId, ordinal } = source;
      const current = this.#ledger.existingCurrentView(chatId);
      if (!current) return { kind: 'outcome-unavailable', chatId };
      if (current.viewId !== transcriptViewId) return { kind: 'transcript-reloaded', chatId };
      const outcomeOrdinal = this.#ledger.ticketOutcomeOrdinal(chatId, current.viewId, ordinal);
      return outcomeOrdinal === null
        ? { kind: 'outcome-unavailable', chatId }
        : { kind: 'found', target: { chatId, transcriptViewId, ordinal: outcomeOrdinal } };
    });
  }

  async #page(
    chatId: string,
    limit: number,
    beforeOrdinal: number | undefined,
    expectedTranscriptViewId: string | undefined,
    signal: AbortSignal,
  ): Promise<PresentedTranscriptPage> {
    validatePageRequest(limit, beforeOrdinal);
    const view = await this.#adoption.ensure(chatId, signal);
    if (expectedTranscriptViewId && view.viewId !== expectedTranscriptViewId) {
      throw new StaleTranscriptViewError(chatId, expectedTranscriptViewId, view.viewId);
    }
    const highWatermark = this.#ledger.highWatermark(chatId).ordinal;
    const effectiveBefore = beforeOrdinal === undefined
      ? highWatermark + 1
      : Math.min(beforeOrdinal, highWatermark + 1);
    const pageNewestOrdinal = effectiveBefore - 1;
    signal.throwIfAborted();
    const rawPage = this.#ledger.page(chatId, view.viewId, limit, effectiveBefore);
    const messages: TranscriptMessage[] = ledgerRowsToTranscriptMessages(rawPage.rows);
    const nextBeforeOrdinal = rawPage.nextBefore;
    return {
      transcriptViewId: view.viewId,
      messages,
      lastOrdinal: highWatermark,
      pageOldestOrdinal: messages[0]?.ordinal ?? 0,
      pageNewestOrdinal,
      nextBeforeOrdinal,
      hasMore: nextBeforeOrdinal !== null,
    };
  }

  async replay(
    chatId: string,
    viewId: TranscriptViewId,
    afterOrdinal: number,
    throughOrdinal?: number,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<TranscriptReplayResult> {
    return readWithFenceTranslation(() => this.#replay(
      chatId,
      viewId,
      afterOrdinal,
      throughOrdinal,
      signal,
    ));
  }

  async #replay(
    chatId: string,
    viewId: TranscriptViewId,
    afterOrdinal: number,
    throughOrdinal: number | undefined,
    signal: AbortSignal,
  ): Promise<TranscriptReplayResult> {
    signal.throwIfAborted();
    const currentView = await this.#adoption.ensure(chatId, signal);
    if (currentView.viewId !== viewId) {
      throw new StaleTranscriptViewError(chatId, viewId, currentView.viewId);
    }
    if (!Number.isSafeInteger(afterOrdinal) || afterOrdinal < 0) {
      throw new InvalidTranscriptReplayRequestError(
        'Transcript replay cursor must be a non-negative safe integer',
      );
    }
    const highWatermark = this.#ledger.highWatermark(chatId).ordinal;
    const fixedWatermark = throughOrdinal ?? highWatermark;
    if (!Number.isSafeInteger(fixedWatermark) || fixedWatermark < afterOrdinal) {
      throw new InvalidTranscriptReplayRequestError(
        'Transcript replay watermark must not precede its cursor',
      );
    }
    if (fixedWatermark > highWatermark) {
      throw new InvalidTranscriptReplayRequestError(
        'Transcript replay watermark is ahead of the current view',
      );
    }
    const rows = this.#ledger.replayRows(
      chatId,
      viewId,
      afterOrdinal,
      fixedWatermark,
      CHAT_MESSAGES_MAX_LIMIT,
    );
    const nextAfterOrdinal = rows.at(-1)?.ordinal ?? afterOrdinal;
    if (nextAfterOrdinal === afterOrdinal && afterOrdinal < fixedWatermark) {
      throw new Error('Transcript replay page did not advance its cursor');
    }
    return {
      transcriptViewId: viewId,
      firstOrdinal: afterOrdinal + 1,
      lastOrdinal: nextAfterOrdinal,
      messages: ledgerRowsToTranscriptMessages(rows),
      nextAfterOrdinal,
      throughOrdinal: fixedWatermark,
      hasMore: nextAfterOrdinal < fixedWatermark,
    };
  }

  // Captures the whole current view as stored rows for work that decodes them on a Worker
  // rather than on the controller's event loop, such as export, share, and handoff
  // rendering. A row that fails to decode there fences the chat, as it would here.
  async withStoredSnapshot<T>(
    chatId: string,
    work: (snapshot: StoredTranscriptSnapshot) => Promise<T>,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<T> {
    const captureSignal = AbortSignal.any([signal, this.#snapshotShutdown.signal]);
    captureSignal.throwIfAborted();
    if (this.#storedSnapshots >= MAX_STORED_SNAPSHOTS) {
      throw new DomainError('TRANSCRIPT_WORK_BUSY', 'Transcript snapshot capacity is full. Try again later.', 503, true);
    }
    this.#storedSnapshots++;
    try {
      return await readWithFenceTranslation(async () => {
        const view = await this.#adoption.ensure(chatId, captureSignal);
        captureSignal.throwIfAborted();
        const watermark = this.#ledger.highWatermark(chatId);
        const current = this.#ledger.existingCurrentView(chatId);
        if (watermark.viewId !== view.viewId || current?.viewId !== view.viewId) {
          throw new DomainError(
            'SOURCE_REVISION_CHANGED',
            'Transcript view changed while capturing the snapshot',
            409,
            true,
          );
        }
        return this.#ledger.withStoredRowsThrough(chatId, watermark, (rows) => work({
          transcriptViewId: view.viewId,
          lastOrdinal: watermark.ordinal,
          contentStartOrdinal: current.contentStartOrdinal,
          rows,
        }), captureSignal);
      });
    } finally {
      this.#storedSnapshots--;
    }
  }
}

export interface StoredTranscriptSnapshot {
  readonly transcriptViewId: TranscriptViewId;
  readonly lastOrdinal: number;
  readonly contentStartOrdinal: number;
  readonly rows: readonly StoredLedgerRow[];
}

async function readWithFenceTranslation<T>(read: () => Promise<T>): Promise<T> {
  try {
    return await read();
  } catch (error) {
    if (error instanceof LedgerFencedError) {
      throw new TranscriptHistoryUnavailableError({
        kind: 'degraded',
        errorCode: 'LEDGER_FENCED',
        retryable: false,
      }, { cause: error });
    }
    throw error;
  }
}

function validatePageRequest(limit: number, beforeOrdinal?: number): void {
  if (!Number.isSafeInteger(limit) || limit < 1 || limit > 1000) {
    throw new TypeError('Transcript page limit must be between 1 and 1000');
  }
  if (
    beforeOrdinal !== undefined
    && (!Number.isSafeInteger(beforeOrdinal) || beforeOrdinal < 1)
  ) {
    throw new TypeError('Transcript page cursor must be a positive integer');
  }
}
