import { isRecord } from '../../../../../common/json.ts';

function count(value: unknown): boolean {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

export function isShareHeader(value: unknown): boolean {
  return isRecord(value) && count(value.messageCount) &&
    (!isRecord(value.origin) || count(value.origin.lastOrdinal));
}

export function isAppTitle(value: unknown): boolean {
  return isRecord(value) && typeof value.title === 'string' && count(value.version);
}
