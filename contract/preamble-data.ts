import { isRecord } from './json.js';

export type PreambleDataValue = { type: 'text' | 'json'; text: string };
export type PreambleDataEntry = {
  key: string;
  value: PreambleDataValue;
  bytes: number;
  updatedAt: string;
  chatId: string | null;
};
export type PreambleDataResponse =
  | { state: 'ready'; revision: number; totalBytes: number; entries: PreambleDataEntry[] }
  | { state: 'unreadable'; error: string };

export type SetPreambleDataRequest = { id: string; key: string; value: PreambleDataValue; expected: PreambleDataValue | null };
export type DeletePreambleDataRequest = { id: string; key: string; expected: PreambleDataValue };
export type ClearPreambleDataRequest = { id: string; expectedRevision: number | null };

function count(input: unknown): input is number {
  return typeof input === 'number' && Number.isSafeInteger(input) && input >= 0;
}

function isEntry(input: unknown): input is PreambleDataEntry {
  return isRecord(input) && typeof input.key === 'string'
    && isRecord(input.value) && (input.value.type === 'text' || input.value.type === 'json')
    && typeof input.value.text === 'string' && count(input.bytes)
    && typeof input.updatedAt === 'string' && Number.isFinite(Date.parse(input.updatedAt))
    && (input.chatId === null || typeof input.chatId === 'string');
}

export function parsePreambleDataResponse(input: unknown): PreambleDataResponse {
  if (isRecord(input)) {
    if (input.state === 'unreadable' && typeof input.error === 'string') {
      return { state: input.state, error: input.error };
    }
    if (input.state === 'ready' && count(input.revision) && count(input.totalBytes)
      && Array.isArray(input.entries) && input.entries.every(isEntry)) {
      return { state: input.state, revision: input.revision, totalBytes: input.totalBytes, entries: input.entries };
    }
  }
  throw new Error('Invalid preamble data response');
}
