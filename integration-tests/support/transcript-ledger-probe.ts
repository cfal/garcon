import { readCurrentLedgerFile, type StoredRow } from './ledger-v4.js';

export { workspaceLedgerFile as transcriptLedgerPath } from './ledger-v4.js';

export interface StoredProbeRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  payloadJson: string;
}

export interface ProbedTranscriptRow extends Omit<StoredProbeRow, 'payloadJson'> {
  value: Record<string, unknown>;
}

function toStoredProbeRow(row: StoredRow): StoredProbeRow {
  return {
    ordinal: row.ordinal, kind: row.kind, clientMessageId: row.client_message_id, payloadJson: row.payload_json,
  };
}

export function readStoredProbeRows(path: string): StoredProbeRow[] {
  return readCurrentLedgerFile(path).map(toStoredProbeRow);
}

export function storedProbeValue(row: Pick<StoredProbeRow, 'payloadJson'>): Record<string, unknown> {
  return (JSON.parse(row.payloadJson) as { value: Record<string, unknown> }).value;
}

export function probeTranscriptLedger(path: string): ProbedTranscriptRow[] {
  return readCurrentLedgerFile(path).map(stored => {
    const { payloadJson, ...row } = toStoredProbeRow(stored);
    return { ...row, value: storedProbeValue({ payloadJson }) };
  });
}
