import { requestRecord, requiredChatId, requiredString } from './command-request-validation.js';

export interface ClearChatRequest {
  readonly chatId: string;
  readonly transcriptViewId: string;
  readonly lastOrdinal: number;
  readonly target: ClearChatTarget;
}

type ClearChatTarget =
  | { readonly kind: 'all' }
  | { readonly kind: 'before-message'; readonly ordinal: number };

export interface ClearChatResponse {
  readonly success: true;
  readonly chatId: string;
  readonly transcriptViewId: string;
}

export function parseClearChatResponse(value: unknown): ClearChatResponse {
  const body = requestRecord(value);
  if (body.success !== true) throw new TypeError('Invalid clear chat response');
  return {
    success: true,
    chatId: requiredChatId(body, 'chatId'),
    transcriptViewId: requiredString(body, 'transcriptViewId'),
  };
}
