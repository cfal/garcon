import { readCurrentLedgerFile, workspaceLedgerFile } from './ledger-v4.js';

export interface ProbedTranscriptRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  value: Record<string, unknown>;
}

export function transcriptLedgerPath(workspace: string, chatId: string): string {
  return workspaceLedgerFile(workspace, chatId);
}

export function probeTranscriptLedger(path: string): ProbedTranscriptRow[] {
  return readCurrentLedgerFile(path).map(row => ({
    ordinal: row.ordinal,
    kind: row.kind,
    clientMessageId: row.client_message_id,
    value: (JSON.parse(row.payload_json) as { value: ProbedTranscriptRow['value'] }).value,
  }));
}
