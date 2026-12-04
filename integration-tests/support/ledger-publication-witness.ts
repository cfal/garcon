import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import type { AddChatRowRequest, AddChatRowResponse } from '../../contract/chat-row-contracts.js';
import { parseAgentChildOutcome, type AgentChildOutcomeNoticeDetail } from '../../contract/garcon-agent-result.js';
import type { ChatMessagesMessage } from '../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../contract/ws-protocol.js';
import { decodeStoredLedgerRow, type StoredLedgerRow } from '../../legacy/server/controller/ledger/codec.js';
import { isLedgerCliRowNoticeRow, type LedgerRow } from '../../legacy/server/controller/ledger/contracts.js';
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

export interface PublicationWrite {
  request: AddChatRowRequest;
  receipt: AddChatRowResponse;
}

function assertKnownWrite(label: string, chatId: string, viewId: string, rows: readonly LedgerRow[], write: PublicationWrite) {
  const { request, receipt } = write;
  const id = request.clientMessageId;
  const name = `${label}: known write ${id}`;
  assert.equal(request.chatId, chatId, `${name}: request chat`);
  assert.equal(request.transcriptViewId, viewId, `${name}: request view`);
  assert.deepEqual(
    [receipt.chatId, receipt.transcriptViewId, receipt.clientMessageId, receipt.clientRequestId, receipt.status, receipt.commandType, receipt.success],
    [chatId, viewId, id, request.clientRequestId, 'appended', 'chat-row-add', true],
    `${name}: receipt identity`,
  );
  const matching = rows.filter(isLedgerCliRowNoticeRow).filter(row => row.detail.clientMessageId === id);
  assert.equal(matching.length, 1, `${name}: durable CLI row count`);
  const row = matching[0];
  assert.equal(row.viewId, viewId, `${name}: durable view`);
  assert.equal(row.ordinal, receipt.ordinal, `${name}: receipt ordinal`);
  assert.equal(row.at, receipt.timestamp, `${name}: receipt timestamp`);
  assert.deepEqual(
    [row.message, row.detail.presentation, row.detail.format, row.detail.disclosure, row.detail.title],
    [request.content, request.presentation, request.format, request.disclosure, request.title ?? null],
    `${name}: durable payload differs from request`,
  );
  return row;
}

export function assertSocketCliRowSuffix(input: {
  socket: string;
  chatId: string;
  baseline: ReturnType<typeof readPublicationLedger>;
  committed: ReturnType<typeof readPublicationLedger>;
  events: readonly PrimaryWsServerMessage[];
  writes: readonly PublicationWrite[];
  sentinel: PublicationWrite;
}) {
  const { socket, chatId, baseline, committed, events, writes, sentinel } = input;
  const label = `${socket}, chat ${chatId}, view ${baseline.viewId}`;
  assert.equal(committed.viewId, baseline.viewId, `${label}: changed SQLite view`);
  const decoded = committed.rows.filter(row => row.ordinal > baseline.lastOrdinal).map(decodeStoredLedgerRow);
  assert.equal(decoded.length, writes.length + 1, `${label}: number of committed rows`);
  decoded.forEach((row, index) => assert.equal(row.ordinal, baseline.lastOrdinal + index + 1, `${label}: sparse durable suffix`));
  const ordinals = new Set(writes.map(write => assertKnownWrite(label, chatId, baseline.viewId, decoded, write).ordinal));
  assert.equal(ordinals.size, writes.length, `${label}: writes alias the same row`);
  const sentinelRow = assertKnownWrite(label, chatId, baseline.viewId, decoded, sentinel);
  assert.equal(sentinelRow.ordinal, committed.lastOrdinal, `${label}: sentinel is not the durable frontier`);
  let frontier = baseline.lastOrdinal;
  for (const event of events) {
    if (!('chatId' in event) || event.chatId !== chatId) continue;
    assert.notEqual(event.type, 'chat-transcript-replaced', `${label}: subscribed view was replaced`);
    if (event.type !== 'chat-messages') continue;
    assert.equal(event.transcriptViewId, baseline.viewId, `${label}: wrong live view`);
    assert.equal(event.firstOrdinal, frontier + 1, `${label}: noncontiguous publication after ${frontier}`);
    const batch = decoded.slice(frontier - baseline.lastOrdinal, event.lastOrdinal - baseline.lastOrdinal);
    assert(event.lastOrdinal > frontier && batch.length === event.lastOrdinal - frontier, `${label}: range exceeds durable prefix`);
    assert.deepEqual(event.messages, ledgerRowsToTranscriptMessages(batch), `${label}: payload at ${event.firstOrdinal}..${event.lastOrdinal}`);
    frontier = event.lastOrdinal;
  }
  assert.equal(frontier, sentinelRow.ordinal, `${label}: missing published suffix after ${frontier}`);
}

export function assertSocketLedger(input: {
  socket: string;
  chatId: string;
  baseline: ReturnType<typeof readPublicationLedger>;
  committed: ReturnType<typeof readPublicationLedger>;
  events: readonly PrimaryWsServerMessage[];
  turn: PublicationTurn;
  tail: PublicationWrite;
  sentinel: PublicationWrite;
}) {
  const { socket, chatId, baseline, committed, events, turn, tail, sentinel } = input;
  const label = `${socket}, chat ${chatId}, view ${baseline.viewId}`;
  assert.equal(committed.viewId, baseline.viewId, `${label}: changed SQLite view`);
  const rows = committed.rows.filter(row => row.ordinal > baseline.lastOrdinal);
  rows.forEach((row, index) => {
    assert.equal(row.ordinal, baseline.lastOrdinal + index + 1, `${label}: sparse durable suffix`);
  });
  assert.equal(baseline.lastOrdinal + rows.length, committed.lastOrdinal, `${label}: durable suffix frontier`);
  assert.equal(rows.filter(row => row.client_message_id === turn.clientMessageId).length, 1, `${label}: SQLite write ${turn.clientMessageId}`);
  const decoded = rows.map(decodeStoredLedgerRow);
  const tailRow = assertKnownWrite(label, chatId, baseline.viewId, decoded, tail);
  const sentinelRow = assertKnownWrite(label, chatId, baseline.viewId, decoded, sentinel);
  assert(tailRow.ordinal < sentinelRow.ordinal && sentinelRow.ordinal === committed.lastOrdinal,
    `${label}: sentinel is not the durable suffix after the tail`);
  const committedInput = decoded[rows.findIndex(row => row.client_message_id === turn.clientMessageId)];
  assert(committedInput.kind === 'user-input' && committedInput.detail.message.content === turn.content, `${label}: wrong durable input`);
  const terminals = decoded.filter(row => row.kind === 'run-ended');
  assert.equal(terminals.length, 1, `${label}: durable terminal count`);
  const terminal = terminals[0];
  assert(committedInput.ordinal < terminal.ordinal,
    `${label}: durable input at ${committedInput.ordinal} must precede terminal at ${terminal.ordinal}`);
  assert(terminal.ordinal < tailRow.ordinal, `${label}: durable terminal did not precede causal tail`);
  assert.equal(terminal.outcome, turn.outcome, `${label}: durable terminal outcome`);
  if (turn.answer !== undefined) {
    const answers = decoded.filter(row => row.kind === 'provider-row'
      && row.message.type === 'assistant-message' && row.message.content === turn.answer);
    assert.equal(answers.length, 1, `${label}: durable answer count`);
    const answer = answers[0];
    assert(committedInput.ordinal < answer.ordinal,
      `${label}: durable input at ${committedInput.ordinal} must precede answer at ${answer.ordinal}`);
    assert(answer.ordinal < terminal.ordinal, `${label}: durable terminal before its answer`);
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
      const span = event.lastOrdinal - event.firstOrdinal + 1;
      assert(Number.isSafeInteger(span) && span > 0 && batch.length === span, `${label}: range exceeds durable prefix`);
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
      assert(frontier < tailRow.ordinal, `${label}: terminal after causal tail at ${tailRow.ordinal}`);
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

export function childOutcomes(event: ChatMessagesMessage) {
  return event.messages.flatMap(({ message }) => {
    const detail = message.type === 'transcript-notice' && parseAgentChildOutcome(message.detail);
    return detail ? [detail] : [];
  });
}

export function assertInterruptedChildEdge({ socket, events, parent, admission, childView, endOrdinal, turnId, clientRequestId }: {
  socket: string;
  events: readonly PrimaryWsServerMessage[];
  parent: string;
  admission: Extract<AgentChildOutcomeNoticeDetail, { status: 'accepted' }>;
  childView: string;
  endOrdinal: number;
  turnId: string;
  clientRequestId: string;
}) {
  const child = admission.chatId;
  const ranges: number[] = [];
  const terminals: number[] = [];
  const results: { index: number; detail: AgentChildOutcomeNoticeDetail }[] = [];
  events.forEach((event, index) => {
    if (event.type === 'chat-messages' && event.chatId === child
      && event.transcriptViewId === childView && event.firstOrdinal <= endOrdinal && event.lastOrdinal >= endOrdinal) {
      assert.equal(event.turnId, turnId, `${socket}: durable child terminal range attribution`);
      ranges.push(index);
    } else if ((event.type === 'agent-run-finished' || event.type === 'agent-run-failed') && event.chatId === child) {
      assert(event.type === 'agent-run-finished' && event.outcome === 'interrupted', `${socket}: child terminal outcome`);
      assert.deepEqual([event.turnId, event.clientRequestId], [turnId, clientRequestId], `${socket}: child terminal identity`);
      terminals.push(index);
    } else if (event.type === 'chat-messages' && event.chatId === parent) {
      for (const detail of childOutcomes(event)) {
        if (detail.ref !== admission.ref || detail.status !== 'interrupted') continue;
        assert.equal(event.transcriptViewId, admission.requestViewId, `${socket}: linked parent result view`);
        assert.deepEqual(detail, { ...admission, status: 'interrupted', reason: 'user-stop',
          output: { availability: 'unavailable', reason: 'no-final-response' } }, `${socket}: linked parent result identity`);
        results.push({ index, detail });
      }
    }
  });
  assert.deepEqual([ranges.length, terminals.length, results.length], [1, 1, 1], `${socket}: linked child edge counts`);
  const [terminal] = terminals;
  const [result] = results;
  assert(ranges[0] < terminal, `${socket}: durable child terminal row before terminal`);
  assert(terminal < result.index, `${socket}: child terminal before linked parent result`);
  const idle = events.findIndex((event, index) => index > terminal
    && event.type === 'chat-processing-updated' && event.chatId === child && event.phase === null);
  assert(result.index < idle, `${socket}: linked parent result before follow-up child idle`);
  return result.detail;
}
