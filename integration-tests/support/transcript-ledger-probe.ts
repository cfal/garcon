import { Database } from 'bun:sqlite';
import { join } from 'node:path';

export interface ProbedTranscriptRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  value: Record<string, unknown>;
}

export function transcriptLedgerPath(workspace: string, chatId: string): string {
  return join(workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
}

export function probeTranscriptLedger(path: string): ProbedTranscriptRow[] {
  const database = new Database(path, { readonly: true });
  try {
    const rows = database.query<Omit<ProbedTranscriptRow, 'value'> & { payload: string }, []>(`
      SELECT r.ordinal, r.kind, r.client_message_id AS clientMessageId, r.payload_json AS payload
      FROM transcript_rows AS r JOIN transcript_views AS v ON r.view_id = v.view_id
      WHERE v.status = 'current' ORDER BY r.ordinal
    `).all();
    return rows.map(({ payload, ...row }) => ({
      ...row,
      value: (JSON.parse(payload) as { value: ProbedTranscriptRow['value'] }).value,
    }));
  } finally {
    database.close();
  }
}
