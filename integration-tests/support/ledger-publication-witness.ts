import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import type { PrimaryWsServerMessage } from '../../contract/ws-protocol.js';
import { decodeStoredLedgerRow, type StoredLedgerRow } from '../../legacy/server/controller/ledger/codec.js';
import { ledgerRowsToTranscriptMessages } from '../../legacy/server/controller/ledger/presentation.js';

export function readPublicationLedger(workspace: string, chatId: string) {
  const db = new Database(join(workspace, 'transcript-ledgers', chatId, 'ledger.sqlite'), { readonly: true });
  try {
    const view = db.query<{ id: string }, []>("SELECT view_id AS id FROM transcript_views WHERE status = 'current'").get();
    assert(view, `Missing current SQLite view for ${chatId}`);
    const rows = db.query<StoredLedgerRow, [string]>(`
      SELECT view_id, ordinal, kind, at, client_message_id, payload_json
      FROM transcript_rows WHERE view_id = ? ORDER BY ordinal
    `).all(view.id);
    return { viewId: view.id, lastOrdinal: rows.at(-1)?.ordinal ?? 0, rows };
  } finally {
    db.close();
  }
}

export interface PublicationTurn {
  turnId: string;
  clientRequestId: string;
  clientMessageId: string;
  content: string;
  answer?: string;
  outcome: 'finished' | 'interrupted';
}

export function assertSocketLedger(input: {
  socket: string;
  chatId: string;
  baseline: ReturnType<typeof readPublicationLedger>;
  committed: ReturnType<typeof readPublicationLedger>;
  events: readonly PrimaryWsServerMessage[];
  turn: PublicationTurn;
  tailId: string;
  sentinelId: string;
}) {
  const { socket, chatId, baseline, committed, events, turn, tailId, sentinelId } = input;
  const label = `${socket}, chat ${chatId}, view ${baseline.viewId}`;
  assert.equal(committed.viewId, baseline.viewId, `${label}: changed SQLite view`);
  const rows = committed.rows.filter(row => row.ordinal > baseline.lastOrdinal);
  for (const id of [turn.clientMessageId, tailId, sentinelId]) {
    assert.equal(rows.filter(row => row.client_message_id === id).length, 1, `${label}: SQLite write ${id}`);
  }
  assert.equal(rows.at(-1)?.client_message_id, sentinelId, `${label}: sentinel is not the durable suffix`);
  const decoded = rows.map(decodeStoredLedgerRow);
  const committedInput = decoded[rows.findIndex(row => row.client_message_id === turn.clientMessageId)];
  assert(committedInput.kind === 'user-input' && committedInput.detail.message.content === turn.content, `${label}: wrong durable input`);
  const terminals = decoded.filter(row => row.kind === 'run-ended');
  assert.equal(terminals.length, 1, `${label}: durable terminal count`);
  const terminal = terminals[0];
  assert.equal(terminal.outcome, turn.outcome, `${label}: durable terminal outcome`);
  if (turn.answer !== undefined) {
    const answers = decoded.filter(row => row.kind === 'provider-row'
      && row.message.type === 'assistant-message' && row.message.content === turn.answer);
    assert.equal(answers.length, 1, `${label}: durable answer count`);
    assert(answers[0].ordinal < terminal.ordinal, `${label}: durable terminal before its answer`);
  }
  let frontier = baseline.lastOrdinal;
  let finished = 0;
  let idle = 0;
  let stopped = 0;
  for (const event of events) {
    if (!('chatId' in event) || event.chatId !== chatId) continue;
    if (event.type === 'chat-transcript-replaced') throw new Error(`${label}: subscribed view was replaced`);
    if (event.type === 'chat-messages') {
      assert.equal(event.transcriptViewId, baseline.viewId, `${label}: wrong live view`);
      assert.equal(event.firstOrdinal, frontier + 1, `${label}: noncontiguous publication after ${frontier}`);
      const batch = decoded.slice(event.firstOrdinal - baseline.lastOrdinal - 1, event.lastOrdinal - baseline.lastOrdinal);
      assert(batch.length && batch.at(-1)?.ordinal === event.lastOrdinal, `${label}: range exceeds durable prefix`);
      assert.deepEqual(event.messages, ledgerRowsToTranscriptMessages(batch), `${label}: payload at ${event.firstOrdinal}..${event.lastOrdinal}`);
      const clientId = rows[event.firstOrdinal - baseline.lastOrdinal - 1]?.client_message_id;
      if (event.turnId !== undefined || batch.some(row => row.kind === 'run-ended')) {
        assert.equal(event.turnId, turn.turnId, `${label}: row turn attribution at ${event.firstOrdinal}`);
      }
      if (clientId === turn.clientMessageId && event.clientRequestId !== undefined) {
        assert.equal(event.clientRequestId, turn.clientRequestId, `${label}: input request attribution`);
      }
      frontier = event.lastOrdinal;
    } else if (event.type === 'agent-run-finished' || event.type === 'agent-run-failed') {
      assert(frontier >= terminal.ordinal, `${label}: terminal before durable row ${terminal.ordinal} (saw ${frontier})`);
      assert.equal(event.turnId, turn.turnId, `${label}: terminal turn attribution`);
      assert.equal(event.clientRequestId, turn.clientRequestId, `${label}: terminal request attribution`);
      assert.equal(event.type, 'agent-run-finished', `${label}: unexpected failed turn`);
      assert.equal(event.outcome, turn.outcome, `${label}: published terminal outcome`);
      finished++;
    } else if (event.type === 'chat-processing-updated' && event.phase === null) {
      assert(frontier >= terminal.ordinal, `${label}: idle before durable terminal row ${terminal.ordinal}`);
      idle++;
    } else if (event.type === 'chat-session-stopped') {
      assert(frontier >= terminal.ordinal, `${label}: stop notice before durable terminal row ${terminal.ordinal}`);
      stopped++;
    }
  }
  assert.equal(frontier, committed.lastOrdinal, `${label}: missing published suffix after ${frontier}`);
  assert.equal(finished, 1, `${label}: published terminal count`);
  assert(idle > 0, `${label}: no terminal idle projection`);
  assert.equal(stopped, turn.outcome === 'interrupted' ? 1 : 0, `${label}: stop notice count`);
}
