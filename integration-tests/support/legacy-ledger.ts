import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import { chmodSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { LEGACY_LEDGER_FILE, V4_LEDGER_FILE, readCurrentRows, type StoredRow } from './ledger-v4.js';

const LEGACY_SCHEMA = `
  CREATE TABLE transcript_views (
    view_id TEXT PRIMARY KEY,
    status TEXT NOT NULL CHECK (status IN ('current', 'staging')),
    created_at TEXT NOT NULL,
    content_start_ordinal INTEGER NOT NULL
  ) STRICT;
  CREATE UNIQUE INDEX transcript_one_current ON transcript_views(status) WHERE status = 'current';

  CREATE TABLE transcript_rows (
    view_id TEXT NOT NULL REFERENCES transcript_views(view_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    kind TEXT NOT NULL,
    at TEXT NOT NULL,
    client_message_id TEXT,
    payload_json TEXT NOT NULL,
    PRIMARY KEY (view_id, ordinal)
  ) WITHOUT ROWID, STRICT;
  CREATE UNIQUE INDEX transcript_submission ON transcript_rows(view_id, client_message_id)
    WHERE client_message_id IS NOT NULL;
  CREATE INDEX transcript_session_rows ON transcript_rows(view_id, ordinal) WHERE kind = 'session';
  CREATE INDEX transcript_ticket_outcome_correlation ON transcript_rows (
    view_id, json_extract(payload_json, '$.value.detail.requestViewId'),
    json_extract(payload_json, '$.value.detail.requestOrdinal'), ordinal
  ) WHERE kind = 'notice' AND json_extract(payload_json, '$.value.detail.type') = 'ticket-command-outcome';
  PRAGMA user_version = 3;
`;

interface CurrentView {
  viewId: string;
  createdAt: string;
  contentStartOrdinal: number;
}

export interface LegacyLedger {
  viewId: string;
  rows: StoredRow[];
}

export function convertToLegacyLedger(
  chatDirectory: string,
  extraRows: (viewId: string, nextOrdinal: number) => StoredRow[] = () => [],
): LegacyLedger {
  const v4Path = join(chatDirectory, V4_LEDGER_FILE);
  const source = new Database(v4Path, { readwrite: true });
  let view: CurrentView | null;
  let rows: StoredRow[];
  try {
    source.run('PRAGMA busy_timeout = 5000');
    view = source.query<CurrentView, []>(`
      SELECT view_id AS viewId, created_at AS createdAt, content_start_ordinal AS contentStartOrdinal
      FROM transcript_views WHERE status = 'current'
    `).get();
    rows = readCurrentRows(source)?.rows ?? [];
  } finally {
    source.close();
  }
  assert(view, `Missing current view in ${v4Path}`);
  for (const suffix of ['', '-wal', '-shm']) rmSync(`${v4Path}${suffix}`, { force: true });
  rows = [...rows, ...extraRows(view.viewId, rows.length + 1)];
  const legacyPath = join(chatDirectory, LEGACY_LEDGER_FILE);
  const legacy = new Database(legacyPath, { create: true, readwrite: true });
  try {
    legacy.exec('PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;');
    legacy.transaction(() => {
      legacy.exec(LEGACY_SCHEMA);
      legacy.run(`
        INSERT INTO transcript_views (view_id, status, created_at, content_start_ordinal)
        VALUES (?, 'current', ?, ?)
      `, [view.viewId, view.createdAt, view.contentStartOrdinal]);
      const insert = legacy.prepare(`
        INSERT INTO transcript_rows (view_id, ordinal, kind, at, client_message_id, payload_json)
        VALUES (?, ?, ?, ?, ?, ?)
      `);
      for (const row of rows) {
        insert.run(row.view_id, row.ordinal, row.kind, row.at, row.client_message_id, row.payload_json);
      }
    })();
  } finally {
    legacy.close();
  }
  chmodSync(legacyPath, 0o600);
  return { viewId: view.viewId, rows };
}
