import type { TranscriptPage, TranscriptReadPurpose } from '../../../../contract/chat-view.js';
import type { TranscriptAnchorPage, TranscriptAnchorRequest } from '../../../../contract/transcript-anchor-page.js';
import type { TicketSource } from '../../../../contract/tickets.js';
import type { TicketSourceResolution } from '../../../../contract/ticket-source-navigation.js';

export interface TicketSourceReader {
  resolveTicketSource(source: TicketSource, signal?: AbortSignal): Promise<TicketSourceResolution>;
}

export interface TranscriptPageReader {
  page(
    chatId: string,
    limit: number,
    beforeOrdinal?: number,
    expectedTranscriptViewId?: string,
    signal?: AbortSignal,
    purpose?: TranscriptReadPurpose,
  ): Promise<TranscriptPage>;
}

export type TranscriptAnchorRead = Omit<TranscriptAnchorPage, 'historyState' | 'chatId' | 'resendCandidates'>;

export interface TranscriptAnchorPageReader {
  anchorPage(request: TranscriptAnchorRequest, signal?: AbortSignal): Promise<TranscriptAnchorRead>;
}
