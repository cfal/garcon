import { readCurrentLedgerFile } from './ledger-v4.js';

export interface ObservedLedgerRow {
  readonly viewId: string;
  readonly ordinal: number;
  readonly kind: string;
  readonly clientMessageId: string | null;
  readonly payload: string;
}

export function observeCurrentLedger(path: string): ObservedLedgerRow[] {
  return readCurrentLedgerFile(path).map(row => ({
    viewId: row.view_id, ordinal: row.ordinal, kind: row.kind,
    clientMessageId: row.client_message_id, payload: row.payload_json,
  }));
}
