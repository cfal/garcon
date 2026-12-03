import { isRecord } from '../../../../../common/json.ts';
import { parseChatId } from '../../../../../common/chat-id.ts';
import { parseChatMessage } from '../../../../../common/chat-types.ts';
import { isTranscriptExportCategory } from '../../../../../common/chat-export-contracts.ts';
import { isHandoffContextWindowTokens } from '../../../../../common/handoff-sizing.ts';

function count(value: unknown): boolean { return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0; }
function category(value: unknown): boolean { return value === 'conversation' || isTranscriptExportCategory(value); }

export function isArtifactEntry(value: unknown): boolean {
  return isRecord(value) && count(value.ordinal) && count(value.turn) && count(value.level) &&
    ['user','assistant','command-output','command-result','compaction','tool-call','handoff','notice'].includes(value.tag as string);
}

export function isArtifactInput(value: unknown): boolean {
  if (!isRecord(value) || !isRecord(value.chat) || !isRecord(value.sourceFold)) return false;
  parseChatId(value.chat.id);
  const fold = value.sourceFold;
  return count(value.lastOrdinal) && isHandoffContextWindowTokens(value.contextWindowTokens) &&
    count(fold.sourceEntryCount) && count(fold.eligibleEntryCount) &&
    Array.isArray(fold.entries) && fold.entries.every(isArtifactEntry) &&
    Array.isArray(fold.excludedEntryCounts) && fold.excludedEntryCounts.every(e => isRecord(e) && category(e.category) && count(e.count));
}

export function isArtifactXmlInput(value: unknown): boolean {
  if (!isRecord(value) || !isRecord(value.chat) || !isRecord(value.selection)) return false;
  parseChatId(value.chat.id);
  const selection = value.selection;
  return isHandoffContextWindowTokens(value.contextWindowTokens) &&
    [value.lastOrdinal, value.usableTokenBudget, value.sourceEntryCount, value.eligibleEntryCount].every(count) &&
    Array.isArray(value.excludedEntryCounts) && value.excludedEntryCounts.every(e => isRecord(e) && category(e.category) && count(e.count)) &&
    [selection.includedEntryCount, selection.budgetOmittedEntryCount, selection.abridgedEntryCount, selection.gapCount].every(count) &&
    Array.isArray(selection.nodes) && selection.nodes.every(node => isRecord(node) && (node.kind === 'entry'
      ? isRecord(node.entry) && isArtifactEntry(node.entry.source) : node.kind === 'gap' && isRecord(node.gap) &&
        (node.gap.afterOrdinal === null || count(node.gap.afterOrdinal)) &&
        (node.gap.beforeOrdinal === null || count(node.gap.beforeOrdinal)) && count(node.gap.omittedEligibleEntryCount)));
}

export function isExportEntries(value: unknown): boolean {
  return Array.isArray(value) && value.every(row => {
    if (!isRecord(row) || row.kind !== 'message' || !count(row.ordinal) || !category(row.category)) return false;
    const parsed = parseChatMessage(row.message);
    if (!parsed || !isRecord(row.message)) return false;
    return Object.keys(row.message).every(key => JSON.stringify(row.message[key]) === JSON.stringify((parsed as unknown as Record<string, unknown>)[key]));
  });
}
