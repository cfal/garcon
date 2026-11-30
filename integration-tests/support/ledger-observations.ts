import { Database } from 'bun:sqlite';

export interface ObservedLedgerRow {
  readonly viewId: string;
  readonly ordinal: number;
  readonly kind: string;
  readonly clientMessageId: string | null;
  readonly payload: string;
}

export function observeCurrentLedger(path: string): ObservedLedgerRow[] {
  const database = new Database(path, { readonly: true });
  try {
    return database.query<ObservedLedgerRow, []>(`
      SELECT r.view_id AS viewId, r.ordinal, r.kind, r.client_message_id AS clientMessageId, r.payload_json AS payload
      FROM transcript_rows r JOIN transcript_views v ON v.view_id = r.view_id
      WHERE v.status = 'current'
      ORDER BY r.ordinal
    `).all();
  } finally {
    database.close();
  }
}
