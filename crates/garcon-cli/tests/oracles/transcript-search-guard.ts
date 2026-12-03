import { parseTranscriptSearchStatusResponse } from '../../../../contract/chat-search.ts';

export function hasSearchStatus(value: unknown): boolean {
  try {
    parseTranscriptSearchStatusResponse(value);
    return true;
  } catch {
    return false;
  }
}
