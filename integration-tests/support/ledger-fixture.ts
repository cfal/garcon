import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import { chmodSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import type { AgentAttachment } from '../../contract/agent-execution.js';
import { parseChatId } from '../../contract/chat-id.js';
import { CliRowMessage, TranscriptNoticeMessage, UserMessage, parseChatMessage,
  type ChatMessage, type ToolUseChatMessage } from '../../contract/chat-types.js';
import type { TranscriptMessage } from '../../contract/chat-view.js';
import { isCliBodyDisclosure, isCliPresentation, isCliRowFormat, type CliBodyDisclosure,
  type CliPresentation, type CliRowFormat } from '../../contract/cli-presentation.js';
import { parseAgentCommandOutcome } from '../../contract/garcon-command-results.js';
import { isRecord, stableJsonStringify, type JsonObject } from '../../contract/json.js';
import type { PendingPreambleBoundary } from '../../contract/preambles.js';
import type { PreamblePrefixReceipt } from '../../contract/preamble-prefix.js';
import type { NativeSeedReceipt } from '../../contract/transcript-seed.js';

export const CURRENT_WORKSPACE_VERSION = 10;
export const NATIVE_TRANSCRIPT_DRIFT_NOTICE =
  'The transcript may have changed outside Garcon. Consider reloading from native history.';

// V5 transcript model, SQLite schema revision 3.
const SCHEMA_VERSION = 3;
const SCHEMA = `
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
  PRAGMA user_version = ${SCHEMA_VERSION};
`;
const ROW_COLUMNS = 'view_id, ordinal, kind, at, client_message_id, payload_json';

interface UserInput {
  clientMessageId: string | null;
  message: UserMessage;
  attachments: readonly AgentAttachment[];
  steer: boolean;
  preambleBoundary: PendingPreambleBoundary | null;
  preamblePrefixReceipt: PreamblePrefixReceipt | null;
}

interface SessionDetail {
  agentSessionId: string;
  nativeSession: { ownerId: string; schemaVersion: number; value: JsonObject } | null;
  nativeSeedReceipt: NativeSeedReceipt | null;
}

type RunEnd = {
  kind: 'run-ended';
  outcome: 'finished' | 'failed' | 'interrupted';
  origin: 'core' | 'provider';
  error?: { code: string; message?: string };
};

type PermissionKind = 'permission-requested' | 'permission-resolved' | 'permission-cancelled' | 'permission-expired';
type PermissionDraft = {
  kind: 'permission-requested';
  lifecycle: { kind: 'requested'; permissionOccurrenceId: string; requestedTool: ToolUseChatMessage;
    options: readonly (JsonObject & { id: string; label: string })[]; reason?: string };
} | {
  kind: 'permission-cancelled';
  lifecycle: { kind: 'cancelled'; permissionOccurrenceId: string; reason: string | null };
};

type RowData =
  | { kind: 'user-input'; detail: UserInput }
  | { kind: 'provider-row'; message: ChatMessage }
  | { kind: 'notice'; message: string; detail: JsonObject }
  | { kind: 'session'; detail: SessionDetail }
  | RunEnd;

export type LedgerRowDraft = (RowData | PermissionDraft) & { at: string; providerMeta?: JsonObject | null };
export type LedgerRow = (RowData | { kind: PermissionKind | 'agent-switch'; value: JsonObject }) & {
  at: string; providerMeta: JsonObject | null; viewId: string; ordinal: number;
};
export type LedgerSessionRow = Extract<LedgerRow, { kind: 'session' }>;

export interface StoredLedgerRow {
  view_id: string;
  ordinal: number;
  kind: LedgerRow['kind'];
  at: string;
  client_message_id: string | null;
  payload_json: string;
}

interface CliRowDetail extends JsonObject {
  type: 'cli-row';
  clientMessageId: string;
  presentation: CliPresentation;
  format: CliRowFormat;
  disclosure: CliBodyDisclosure;
  title: string | null;
}

function isCliRowDetail(detail: Readonly<Record<string, unknown>>): detail is CliRowDetail {
  return detail.type === 'cli-row' && typeof detail.clientMessageId === 'string'
    && isCliPresentation(detail.presentation) && isCliRowFormat(detail.format)
    && isCliBodyDisclosure(detail.disclosure) && (detail.title === null || typeof detail.title === 'string');
}

export function isLedgerCliRowNoticeRow(row: LedgerRow): row is Extract<LedgerRow, { kind: 'notice' }> & { detail: CliRowDetail } {
  return row.kind === 'notice' && isCliRowDetail(row.detail);
}

export function encodeLedgerDraft(draft: LedgerRowDraft) {
  let clientMessageId: string | null = null;
  let value: unknown;
  switch (draft.kind) {
    case 'user-input':
      clientMessageId = draft.detail.clientMessageId;
      value = draft.detail;
      break;
    case 'session':
      value = draft.detail;
      break;
    case 'provider-row':
      value = draft.message;
      break;
    case 'notice':
      if (isCliRowDetail(draft.detail)) clientMessageId = draft.detail.clientMessageId;
      value = { message: draft.message, detail: draft.detail };
      break;
    case 'run-ended':
      value = { outcome: draft.outcome, origin: draft.origin, error: draft.error };
      break;
    case 'permission-requested':
    case 'permission-cancelled': {
      const { permissionOccurrenceId, ...lifecycle } = draft.lifecycle;
      value = { ...lifecycle, incarnation: permissionOccurrenceId };
      break;
    }
  }
  return { clientMessageId, payloadJson: stableJsonStringify({ providerMeta: draft.providerMeta ?? null, value }) };
}

export function decodeStoredLedgerRow(row: StoredLedgerRow): LedgerRow {
  assert(Number.isSafeInteger(row.ordinal) && row.ordinal > 0 && row.at.length > 0, 'Invalid SQLite row address');
  const payload: unknown = JSON.parse(row.payload_json);
  assert(isRecord(payload) && isRecord(payload.value), 'Invalid SQLite ledger payload');
  const { providerMeta, value } = payload as { providerMeta: JsonObject | null; value: JsonObject };
  assert(providerMeta === null || isRecord(providerMeta), 'Invalid SQLite provider metadata');
  const { kind, at, ordinal, view_id: viewId } = row;
  const base = { at, ordinal, viewId, providerMeta };
  switch (kind) {
    case 'user-input': {
      const message = isRecord(value.message) ? parseChatMessage(value.message) : null;
      assert(message?.type === 'user-message', 'Invalid SQLite input message');
      assert(value.clientMessageId === row.client_message_id, 'SQLite input identity mismatch');
      const detail = value as unknown as Omit<UserInput, 'message'>;
      return { ...base, kind, detail: { ...detail, message } };
    }
    case 'provider-row': {
      const message = parseChatMessage(value);
      assert(message, 'Invalid SQLite provider message');
      return { ...base, kind, message };
    }
    case 'notice': {
      assert(typeof value.message === 'string' && isRecord(value.detail), 'Invalid SQLite notice');
      if (value.detail.type === 'cli-row') {
        assert(isCliRowDetail(value.detail) && value.detail.clientMessageId === row.client_message_id
          && providerMeta === null, 'Invalid SQLite CLI row');
      }
      return { ...base, kind, message: value.message, detail: value.detail };
    }
    case 'session':
      assert(typeof value.agentSessionId === 'string', 'Invalid SQLite session');
      return { ...base, kind, detail: value as unknown as SessionDetail };
    case 'run-ended': {
      const { origin, outcome, error } = value;
      assert(origin === 'core' || origin === 'provider', 'Invalid SQLite run origin');
      assert(outcome === 'finished' || outcome === 'failed' || outcome === 'interrupted', 'Invalid SQLite run outcome');
      if (error === undefined) return { ...base, kind, outcome, origin };
      assert(isRecord(error) && typeof error.code === 'string'
        && (error.message === undefined || typeof error.message === 'string'), 'Invalid SQLite run error');
      return { ...base, kind, outcome, origin,
        error: { code: error.code, ...(error.message === undefined ? {} : { message: error.message }) } };
    }
    case 'agent-switch':
    case 'permission-requested':
    case 'permission-resolved':
    case 'permission-cancelled':
    case 'permission-expired':
      return { ...base, kind, value };
    default:
      throw new Error(`Unexpected SQLite ledger row kind: ${kind}`);
  }
}

// Projects only the row kinds used in publication assertions, not a server transcript fold.
export function ledgerRowsToTranscriptMessages(rows: readonly LedgerRow[]): TranscriptMessage[] {
  return rows.flatMap(({ ordinal, ...row }) => {
    let message: ChatMessage;
    switch (row.kind) {
      case 'session':
      case 'run-ended':
        return [];
      case 'user-input': {
        const { clientMessageId, message: input } = row.detail;
        message = clientMessageId === null ? input : new UserMessage(input.timestamp, input.content, input.images,
          { ...input.metadata, clientMessageId }, input.presentation);
        break;
      }
      case 'provider-row':
        message = row.message;
        break;
      case 'notice': {
        const { detail, at } = row;
        if (detail.type === 'agent-schedule-request') return [];
        if (isCliRowDetail(detail)) {
          message = new CliRowMessage(at, row.message, detail.presentation, detail.format,
            detail.title ?? undefined, detail.disclosure);
        } else if (detail.type === 'agent-schedule-outcome') {
          const { nativeResultInput: _native, title, ...publicDetail } = detail;
          const outcome = parseAgentCommandOutcome(publicDetail);
          assert(outcome, 'Invalid SQLite schedule outcome');
          message = new TranscriptNoticeMessage(at, row.message, outcome, typeof title === 'string' ? title : undefined);
        } else {
          throw new Error(`Unexpected publication notice: ${detail.type}`);
        }
        break;
      }
      default:
        throw new Error(`Unexpected publication row kind: ${row.kind}`);
    }
    return [{ ordinal, message }];
  });
}

interface CurrentView {
  viewId: string;
  createdAt: string;
  contentStartOrdinal: number;
  status: 'current';
}

function selectCurrentView(db: Database): CurrentView | null {
  return db.query<CurrentView, []>(`
    SELECT view_id AS viewId, created_at AS createdAt, content_start_ordinal AS contentStartOrdinal, status
    FROM transcript_views WHERE status = 'current'
  `).get();
}

function requireView(db: Database, viewId: string) {
  const view = selectCurrentView(db);
  assert(view?.viewId === viewId, `Expected current SQLite view ${viewId}, found ${view?.viewId ?? 'none'}`);
  return view;
}

function checkVersion(db: Database) {
  const version = db.query<{ user_version: number }, []>('PRAGMA user_version').get()!.user_version;
  assert.equal(version, SCHEMA_VERSION, 'Unexpected SQLite ledger schema version');
}

function readLedger<T>(path: string, read: (db: Database) => T): T {
  const db = new Database(path, { readonly: true });
  try {
    db.run('PRAGMA busy_timeout = 5000');
    checkVersion(db);
    return db.transaction(() => read(db))();
  } finally {
    db.close();
  }
}

export function readLedgerSnapshot(workspace: string, chatId: string) {
  return readLedger(join(workspace, 'transcript-ledgers', parseChatId(chatId), 'ledger.sqlite'), db => {
    const view = selectCurrentView(db);
    assert(view, `Missing current SQLite view for ${chatId}`);
    const rows = db.query<StoredLedgerRow, [string]>(`
      SELECT ${ROW_COLUMNS} FROM transcript_rows WHERE view_id = ? ORDER BY ordinal
    `).all(view.viewId);
    return { viewId: view.viewId, lastOrdinal: rows.at(-1)?.ordinal ?? 0, rows };
  });
}

/** Seeds stopped fixture workspaces. Reads always use separate, read-only connections. */
export class LedgerFixture {
  #writer: { path: string; db: Database } | undefined;

  constructor(private readonly root: string) {}

  #path(chatId: string) {
    return join(this.root, parseChatId(chatId), 'ledger.sqlite');
  }

  #openWriter(path: string, create: boolean) {
    if (this.#writer?.path === path) return this.#writer.db;
    this.close();
    if (create) mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
    const exists = existsSync(path);
    const db = new Database(path, { create, readwrite: true });
    try {
      db.run('PRAGMA busy_timeout = 5000');
      if (exists) checkVersion(db);
      db.exec('PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;');
      if (!exists) {
        db.transaction(() => db.exec(SCHEMA))();
        chmodSync(path, 0o600);
      }
      this.#writer = { path, db };
      return db;
    } catch (error) {
      db.close();
      throw error;
    }
  }

  initializeCurrentView(chatId: string, view: Omit<CurrentView, 'status'>) {
    const db = this.#openWriter(this.#path(chatId), true);
    db.run(`
      INSERT INTO transcript_views (view_id, status, created_at, content_start_ordinal)
      VALUES (?, 'current', ?, ?)
    `, [view.viewId, view.createdAt, view.contentStartOrdinal]);
  }

  currentView(chatId: string): CurrentView | null {
    const path = this.#path(chatId);
    return existsSync(path) ? readLedger(path, selectCurrentView) : null;
  }

  append(chatId: string, viewId: string, drafts: readonly LedgerRowDraft[]): number {
    const db = this.#openWriter(this.#path(chatId), false);
    return db.transaction(() => {
      requireView(db, viewId);
      let ordinal = db.query<{ ordinal: number }, [string]>(
        'SELECT ordinal FROM transcript_rows WHERE view_id = ? ORDER BY ordinal DESC LIMIT 1',
      ).get(viewId)?.ordinal ?? 0;
      const insert = db.query(`INSERT INTO transcript_rows (${ROW_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?)`);
      for (const draft of drafts) {
        const { clientMessageId, payloadJson } = encodeLedgerDraft(draft);
        insert.run(viewId, ++ordinal, draft.kind, draft.at, clientMessageId, payloadJson);
      }
      return ordinal;
    }).immediate();
  }

  tailRows(chatId: string, viewId: string, limit: number): LedgerRow[] {
    return readLedger(this.#path(chatId), db => {
      requireView(db, viewId);
      return db.query<StoredLedgerRow, [string, number]>(`
        SELECT ${ROW_COLUMNS} FROM transcript_rows WHERE view_id = ? ORDER BY ordinal DESC LIMIT ?
      `).all(viewId, limit).reverse().map(decodeStoredLedgerRow);
    });
  }

  currentSession(chatId: string): LedgerSessionRow | null {
    return readLedger(this.#path(chatId), db => {
      const view = selectCurrentView(db);
      if (!view) return null;
      const row = db.query<StoredLedgerRow, [string, number]>(`
        SELECT ${ROW_COLUMNS} FROM transcript_rows WHERE view_id = ? AND kind = 'session' AND ordinal >= ?
        ORDER BY ordinal DESC LIMIT 1
      `).get(view.viewId, view.contentStartOrdinal);
      if (!row) return null;
      const session = decodeStoredLedgerRow(row);
      assert(session.kind === 'session');
      return session;
    });
  }

  close() {
    this.#writer?.db.close();
    this.#writer = undefined;
  }
}
