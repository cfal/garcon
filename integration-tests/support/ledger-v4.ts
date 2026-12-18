import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { isRecord, type JsonObject } from '../../contract/json.js';

export const LEGACY_LEDGER_FILE = 'ledger.sqlite';
export const V4_LEDGER_FILE = 'ledger-v4.sqlite';
export const V4_SCHEMA_VERSION = 4;
const V4_SCHEMA = readFileSync(
  new URL('../../crates/garcon-ledger/src/ledger_v4/schema.sql', import.meta.url), 'utf8');

const ORDINAL_SPAN = 2 ** 32;
const BLOCK_LAYOUT_VERSION = 1;

interface TailRow {
  kind: string;
  at: string;
  client_message_id: string | null;
  payload_json: string;
}

export interface StoredRow extends TailRow {
  view_id: string;
  ordinal: number;
}

export function ledgerFile(chatDirectory: string): string {
  for (const name of [V4_LEDGER_FILE, LEGACY_LEDGER_FILE]) {
    const path = join(chatDirectory, name);
    if (existsSync(path) && statSync(path).size > 0) return path;
  }
  return join(chatDirectory, V4_LEDGER_FILE);
}

export function workspaceLedgerFile(workspace: string, chatId: string): string {
  return ledgerFile(join(workspace, 'transcript-ledgers', chatId));
}

export function isV4Ledger(db: Database): boolean {
  return db.query("SELECT 1 AS found FROM sqlite_master WHERE type = 'table' AND name = 'transcript_blocks'").get() !== null;
}

function viewSeq(db: Database, viewId: string): number | null {
  return db.query<{ seq: number }, [string]>('SELECT view_seq AS seq FROM transcript_views WHERE view_id = ?')
    .get(viewId)?.seq ?? null;
}

export function rowId(seq: number, ordinal: number): number {
  return seq * ORDINAL_SPAN + ordinal;
}

function decodeBlock(viewId: string, start: number, raw: Uint8Array): StoredRow[] {
  const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
  let offset = 0;
  const byte = () => view.getUint8(offset++);
  const length = () => {
    const value = view.getUint32(offset, true);
    offset += 4;
    return value;
  };
  const text = () => {
    const size = length();
    const value = decoder.decode(raw.subarray(offset, offset + size));
    offset += size;
    return value;
  };
  assert.equal(byte(), BLOCK_LAYOUT_VERSION, 'Unexpected transcript block layout');
  const count = length();
  const rows: StoredRow[] = [];
  for (let index = 0; index < count; index++) {
    const kind = text();
    const at = text();
    const present = byte();
    assert(present === 0 || present === 1, 'Invalid transcript client ID marker');
    const clientMessageId = present === 1 ? text() : null;
    rows.push({ view_id: viewId, ordinal: start + index, kind, at, client_message_id: clientMessageId,
      payload_json: text() });
  }
  assert.equal(offset, raw.byteLength, 'Transcript block has trailing bytes');
  return rows;
}

export function readStoredRows(db: Database, viewId: string): StoredRow[] {
  return db.transaction(() => readViewRows(db, viewId))();
}

function readViewRows(db: Database, viewId: string): StoredRow[] {
  if (!isV4Ledger(db)) {
    return db.query<StoredRow, [string]>(`
      SELECT view_id, ordinal, kind, at, client_message_id, payload_json
      FROM transcript_rows WHERE view_id = ? ORDER BY ordinal
    `).all(viewId);
  }
  const seq = viewSeq(db, viewId);
  if (seq === null) return [];
  const first = rowId(seq, 1);
  const last = rowId(seq, ORDINAL_SPAN - 1);
  const rows: StoredRow[] = [];
  const blocks = db.query<{ id: number; end_ordinal: number; raw_bytes: number; payload_zstd: Uint8Array }, [number, number]>(
    'SELECT id, end_ordinal, raw_bytes, payload_zstd FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id',
  ).all(first, last);
  for (const block of blocks) {
    const start: number = block.id - seq * ORDINAL_SPAN;
    assert.equal(start, rows.length + 1, 'Noncontiguous transcript block');
    const raw = Bun.zstdDecompressSync(block.payload_zstd);
    assert.equal(raw.byteLength, block.raw_bytes, 'Transcript block size mismatch');
    const decoded = decodeBlock(viewId, start, raw);
    assert.equal(decoded.length, block.end_ordinal - start + 1, 'Transcript block range mismatch');
    rows.push(...decoded);
  }
  const tail = db.query<{ id: number } & TailRow, [number, number]>(
    'SELECT id, kind, at, client_message_id, payload_json FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id',
  ).all(first, last);
  for (const { id, ...row } of tail) {
    const ordinal: number = id - seq * ORDINAL_SPAN;
    assert.equal(ordinal, rows.length + 1, 'Noncontiguous transcript tail');
    rows.push({ view_id: viewId, ordinal, ...row });
  }
  return rows;
}

export function readCurrentLedgerFile(path: string): StoredRow[] {
  const db = new Database(path, { readonly: true });
  try {
    db.run('PRAGMA busy_timeout = 5000');
    return db.transaction(() => {
      const view = db.query<{ viewId: string }, []>("SELECT view_id AS viewId FROM transcript_views WHERE status = 'current'").get();
      return view ? readViewRows(db, view.viewId) : [];
    })();
  } finally {
    db.close();
  }
}

export function lastOrdinal(db: Database, viewId: string): number {
  if (!isV4Ledger(db)) {
    return db.query<{ ordinal: number | null }, [string]>(
      'SELECT max(ordinal) AS ordinal FROM transcript_rows WHERE view_id = ?').get(viewId)?.ordinal ?? 0;
  }
  const seq = viewSeq(db, viewId);
  if (seq === null) return 0;
  const range: [number, number] = [rowId(seq, 1), rowId(seq, ORDINAL_SPAN - 1)];
  const tail = db.query<{ id: number }, [number, number]>(
    'SELECT id FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1').get(...range);
  if (tail) return tail.id - seq * ORDINAL_SPAN;
  return db.query<{ ordinal: number }, [number, number]>(
    'SELECT end_ordinal AS ordinal FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1',
  ).get(...range)?.ordinal ?? 0;
}

export function tailRowId(db: Database, viewId: string, ordinal: number): number {
  const seq = viewSeq(db, viewId);
  assert(seq !== null, `Missing transcript view ${viewId}`);
  return rowId(seq, ordinal);
}

export function createV4Ledger(db: Database) {
  db.exec('PRAGMA page_size = 4096; PRAGMA auto_vacuum = INCREMENTAL;');
  db.exec('PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;');
  db.transaction(() => db.exec(`${V4_SCHEMA}\nPRAGMA user_version = ${V4_SCHEMA_VERSION};`))();
}

const PROVIDER_ACTIVITY_NOTICES = new Set([
  'chat-id-request', 'chat-id-disclosure', 'inter-agent-send-request', 'agent-start-request',
  'script-request', 'agent-resume-request', 'agent-stop-request', 'agent-schedule-request', 'ticket-command-request',
  'garcon-command-rejection-input', 'inter-agent-message-received',
]);
const NATIVE_RESULT_OUTCOME_NOTICES = new Set([
  'script-outcome', 'agent-start-outcome', 'agent-resume-outcome', 'agent-schedule-outcome', 'ticket-command-outcome',
]);

interface FactRow {
  kind: string;
  at: string;
  clientMessageId: string | null;
  value: JsonObject;
}

function providerActivity({ kind, clientMessageId, value }: FactRow): boolean {
  switch (kind) {
    case 'provider-row':
    case 'session':
    case 'permission-requested':
    case 'permission-cancelled':
    case 'permission-expired':
      return true;
    case 'run-ended':
      return value.origin === 'provider';
    case 'user-input':
      return clientMessageId === null;
    case 'notice': {
      const detail = isRecord(value.detail) ? value.detail : {};
      const type = typeof detail.type === 'string' ? detail.type : null;
      return type !== null && (PROVIDER_ACTIVITY_NOTICES.has(type)
        || (NATIVE_RESULT_OUTCOME_NOTICES.has(type) && detail.nativeResultInput === true)
        || (type === 'chat-id-discovery-failure' && detail.reason === 'disabled'));
    }
    default:
      return false;
  }
}

function insertTailRow(db: Database, id: number, { kind, at, client_message_id, payload_json }: TailRow): void {
  db.run('INSERT INTO transcript_rows (id, kind, at, client_message_id, payload_bytes, payload_json) VALUES (?, ?, ?, ?, ?, ?)',
    [id, kind, at, client_message_id, Buffer.byteLength(payload_json), payload_json]);
}

export function insertV4Row(db: Database, viewId: string, ordinal: number, row: FactRow, payloadJson: string) {
  const seq = viewSeq(db, viewId);
  assert(seq !== null, `Missing transcript view ${viewId}`);
  insertTailRow(db, rowId(seq, ordinal), {
    kind: row.kind, at: row.at, client_message_id: row.clientMessageId, payload_json: payloadJson,
  });
  const { kind, value } = row;
  if (row.clientMessageId !== null) {
    db.run('INSERT INTO transcript_submissions (view_seq, ordinal, client_message_id) VALUES (?, ?, ?)',
      [seq, ordinal, row.clientMessageId]);
  }
  if (kind === 'session') db.run('INSERT INTO transcript_sessions (view_seq, ordinal) VALUES (?, ?)', [seq, ordinal]);
  const detail = kind === 'notice' && isRecord(value.detail) ? value.detail : null;
  if ((detail?.type === 'ticket-command-outcome' || (detail?.type === 'script-outcome' && detail.ticketSource === true))
    && typeof detail.requestViewId === 'string'
    && typeof detail.requestOrdinal === 'number' && Number.isSafeInteger(detail.requestOrdinal)) {
    db.run('INSERT INTO transcript_ticket_outcomes (view_seq, request_view_id, request_ordinal, ordinal) VALUES (?, ?, ?, ?)',
      [seq, detail.requestViewId, detail.requestOrdinal, ordinal]);
  }
  const boundary = kind === 'user-input' && isRecord(value.preambleBoundary) ? value.preambleBoundary : null;
  if (boundary && typeof boundary.kind === 'string' && typeof boundary.ownershipEpoch === 'string') {
    const revision = typeof boundary.selectionRevision === 'number' ? boundary.selectionRevision : null;
    db.run(`INSERT INTO transcript_preamble_boundaries
      (view_seq, boundary_kind, ownership_epoch, ordinal, selection_revision) VALUES (?, ?, ?, ?, ?)`,
    [seq, boundary.kind, boundary.ownershipEpoch, ordinal, boundary.kind === 'selection-change' ? revision : null]);
  }
  const message = kind === 'provider-row' ? value : null;
  if (kind === 'user-input' || message?.type === 'user-message') {
    db.run('INSERT INTO transcript_activity_markers (view_seq, ordinal, outcome) VALUES (?, ?, NULL)', [seq, ordinal]);
  } else if (kind === 'run-ended') {
    db.run('INSERT INTO transcript_activity_markers (view_seq, ordinal, outcome) VALUES (?, ?, ?)',
      [seq, ordinal, String(value.outcome)]);
  }
  if (providerActivity(row)) {
    db.run(`UPDATE transcript_views SET last_provider_activity_ordinal = ?1, last_provider_activity_at = ?2
      WHERE view_seq = ?3 AND (last_provider_activity_ordinal IS NULL OR last_provider_activity_ordinal < ?1)`,
    [ordinal, row.at, seq]);
  }
}

export function updateTailPayload(db: Database, viewId: string, ordinal: number, payloadJson: string, kind?: string): number {
  const id = tailRowId(db, viewId, ordinal);
  const kindFilter = kind === undefined ? '' : ' AND kind = ?';
  const params: (string | number)[] = [payloadJson, Buffer.byteLength(payloadJson), id];
  if (kind !== undefined) params.push(kind);
  return db.run(`UPDATE transcript_rows SET payload_json = ?, payload_bytes = ? WHERE id = ?${kindFilter}`, params).changes;
}

export function deleteRowsAfter(db: Database, viewId: string, keepThrough: number): number {
  const seq = viewSeq(db, viewId);
  assert(seq !== null, `Missing transcript view ${viewId}`);
  return db.transaction(() => {
    const before = readViewRows(db, viewId).length;
    const keepId = rowId(seq, keepThrough);
    const last = rowId(seq, ORDINAL_SPAN - 1);
    const spanning = db.query<{ id: number; end_ordinal: number; raw_bytes: number; payload_zstd: Uint8Array }, [number, number]>(
      'SELECT id, end_ordinal, raw_bytes, payload_zstd FROM transcript_blocks WHERE id <= ? AND id >= ? ORDER BY id DESC LIMIT 1',
    ).get(keepId, rowId(seq, 1));
    if (spanning && spanning.end_ordinal > keepThrough) {
      const start = spanning.id - seq * ORDINAL_SPAN;
      const kept = decodeBlock(viewId, start, Bun.zstdDecompressSync(spanning.payload_zstd))
        .filter(row => row.ordinal <= keepThrough);
      db.run('DELETE FROM transcript_blocks WHERE id = ?', [spanning.id]);
      for (const row of kept) {
        insertTailRow(db, rowId(seq, row.ordinal), row);
      }
    }
    db.run('DELETE FROM transcript_blocks WHERE id > ? AND id <= ?', [keepId, last]);
    db.run('DELETE FROM transcript_rows WHERE id > ? AND id <= ?', [keepId, last]);
    for (const table of ['transcript_submissions', 'transcript_sessions', 'transcript_ticket_outcomes',
      'transcript_preamble_boundaries', 'transcript_activity_markers']) {
      db.run(`DELETE FROM ${table} WHERE view_seq = ? AND ordinal > ?`, [seq, keepThrough]);
    }
    const remaining = readViewRows(db, viewId);
    const activity = remaining.filter(row => providerActivity({
      kind: row.kind, at: row.at, clientMessageId: row.client_message_id,
      value: (JSON.parse(row.payload_json) as { value: JsonObject }).value,
    })).at(-1);
    db.run('UPDATE transcript_views SET last_provider_activity_ordinal = ?, last_provider_activity_at = ? WHERE view_seq = ?',
      [activity?.ordinal ?? null, activity?.at ?? null, seq]);
    return before - remaining.length;
  }).immediate();
}
