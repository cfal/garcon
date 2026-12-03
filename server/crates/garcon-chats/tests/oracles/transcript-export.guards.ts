import { parseChatId } from '../../../../../common/chat-id.ts';
import { parseChatMessage } from '../../../../../common/chat-types.ts';
import { isTranscriptExportCategory } from '../../../../../common/chat-export-contracts.ts';
import { isRecord } from '../../../../../common/json.ts';

export function isExportModel(value: unknown): boolean {
  if (!isRecord(value) || !isRecord(value.chat) || !Array.isArray(value.omitted) || !Array.isArray(value.entries)) return false;
  parseChatId(value.chat.id);
  if (!value.omitted.every(row => isRecord(row) && isTranscriptExportCategory(row.category) && ordinal(row.count))) return false;
  return value.entries.every(row => {
    if (!isRecord(row) || !ordinal(row.ordinal)) return false;
    if (row.kind === 'run-ended') {
      return row.category === 'diagnostics' && ['finished', 'failed', 'interrupted'].includes(row.outcome as string)
        && ['provider', 'core'].includes(row.origin as string);
    }
    if (row.kind !== 'message' || (row.category !== 'conversation' && !isTranscriptExportCategory(row.category))) return false;
    const parsed = parseChatMessage(row.message);
    // The renderer receives projected messages, not unparsed constructor inputs.
    // For example, a command result's content is derived from its outcome.
    return parsed !== null && JSON.stringify(parsed) === JSON.stringify(row.message);
  });
}

function ordinal(value: unknown): boolean {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}
