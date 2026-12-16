import { expect, test } from 'bun:test';
import { AssistantMessage, TranscriptNoticeMessage, UserMessage } from '../../../contract/chat-types.js';
import { AgentRunFinishedMessage, ChatMessagesMessage, ChatProcessingUpdatedMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { decodeStoredLedgerRow, encodeLedgerDraft, ledgerRowsToTranscriptMessages,
  type LedgerRowDraft, type StoredLedgerRow } from '../../support/ledger-fixture.js';
import { assertInterruptedChildEdge, assertSocketLedger, type PublicationTurn, type PublicationWrite } from '../../support/ledger-publication-witness.js';

const chat = '1000000000000001';
const otherChat = '1000000000000002';
const view = '12300000-0000-4000-8000-000000000001';
const otherView = '12300000-0000-4000-8000-000000000002';
const at = '2026-01-01T00:00:00.000Z';

function stored(viewId: string, ordinal: number, draft: LedgerRowDraft): StoredLedgerRow {
  const { clientMessageId, payloadJson } = encodeLedgerDraft(draft);
  return { view_id: viewId, ordinal, kind: draft.kind, at: draft.at, client_message_id: clientMessageId, payload_json: payloadJson };
}

function history(chatId = chat, viewId = view) {
  const turn: PublicationTurn = { turnId: `${chatId}-turn`, clientRequestId: 'request', clientMessageId: 'input', content: 'Input', outcome: 'finished' };
  function write(id: string, ordinal: number): PublicationWrite {
    const request = { chatId, transcriptViewId: viewId, clientMessageId: id, clientRequestId: id, content: `${id} content`,
      presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded' } as const;
    return { request, receipt: { ...request, success: true, commandType: 'chat-row-add', ordinal, status: 'appended', timestamp: at } };
  }
  const tail = write('tail', 3);
  const sentinel = write('sentinel', 4);
  const input = stored(viewId, 1, { kind: 'user-input', at, detail: { clientMessageId: turn.clientMessageId,
    message: new UserMessage(at, turn.content), attachments: [], steer: false, preambleBoundary: null, preamblePrefixReceipt: null } });
  const end = stored(viewId, 2, { kind: 'run-ended', at, outcome: 'finished', origin: 'provider' });
  const notice = ({ receipt, request }: PublicationWrite, content = request.content) => stored(viewId, receipt.ordinal,
    { kind: 'notice', at, message: content, detail: { type: 'cli-row', clientMessageId: request.clientMessageId,
      presentation: request.presentation, format: request.format, disclosure: request.disclosure, title: null } });
  const rows = [input, end, notice(tail), notice(sentinel)];
  const frame = (row: StoredLedgerRow, firstOrdinal = row.ordinal, lastOrdinal = row.ordinal) =>
    new ChatMessagesMessage(chatId, viewId, ledgerRowsToTranscriptMessages([decodeStoredLedgerRow(row)]), firstOrdinal, lastOrdinal, [],
      row.kind === 'run-ended' ? turn.turnId : undefined);
  const [inputFrame, endFrame, tailFrame, sentinelFrame] = rows.map(row => frame(row));
  const terminal = new AgentRunFinishedMessage(chatId, 0, turn.turnId, turn.clientRequestId, undefined, 'finished');
  const idle = new ChatProcessingUpdatedMessage(chatId, null);
  const events: PrimaryWsServerMessage[] = [inputFrame, endFrame, terminal, idle, tailFrame, sentinelFrame];
  return { witness: { chatId, baseline: { viewId, lastOrdinal: 0, rows: [] }, committed: { viewId, lastOrdinal: 4, rows }, turn, tail, sentinel },
    events, inputFrame, endFrame, terminal, idle, tailFrame, sentinelFrame, notice, frame };
}

function placeKnownReply(h: ReturnType<typeof history>, order: readonly ('input' | 'answer' | 'end')[]) {
  const { witness } = h;
  const [input, end] = witness.committed.rows;
  witness.turn.answer = 'Known answer';
  const answer = stored(witness.committed.viewId, 1,
    { kind: 'provider-row', at, message: new AssistantMessage(at, witness.turn.answer) });
  const byKind = { input, answer, end };
  const turnRows = order.map((kind, index) => ({ ...byKind[kind], ordinal: index + 1 }));
  witness.tail.receipt = { ...witness.tail.receipt, ordinal: 4 };
  witness.sentinel.receipt = { ...witness.sentinel.receipt, ordinal: 5 };
  const tail = h.notice(witness.tail);
  const sentinel = h.notice(witness.sentinel);
  witness.committed = { ...witness.committed, lastOrdinal: 5, rows: [...turnRows, tail, sentinel] };
  h.events = [...turnRows.map(row => h.frame(row)), h.terminal, h.idle, h.frame(tail), h.frame(sentinel)];
}

test('publication witness accepts an honest pair and either interleaving of independent chats', () => {
  const a = history();
  placeKnownReply(a, ['input', 'answer', 'end']);
  const b = history(otherChat, otherView);
  for (const [socket, events] of [['origin', [...a.events, ...b.events]], ['observer', [...b.events, ...a.events]]] as const) {
    for (const { witness } of [a, b]) assertSocketLedger({ ...witness, socket, events });
  }
});

const badHistories: { name: string; failure: RegExp; mutate: (value: ReturnType<typeof history>) => void }[] = [
  { name: 'accepted input after its durable terminal', failure: /durable input at 3 must precede terminal at 2/,
    mutate: h => placeKnownReply(h, ['answer', 'end', 'input']) },
  { name: 'known answer before its accepted input', failure: /durable input at 2 must precede answer at 1/,
    mutate: h => placeKnownReply(h, ['answer', 'input', 'end']) },
  { name: 'early terminal', failure: /terminal before durable row 2/, mutate: h => {
    h.events.splice(1, 2, h.terminal, h.endFrame);
  } },
  { name: 'terminal after causal tail', failure: /terminal after causal tail at 3/, mutate: h => {
    h.events.splice(2, 3, h.idle, h.tailFrame, h.terminal);
  } },
  { name: 'observer-only loss before sentinel', failure: /observer, chat .*noncontiguous publication after 2/, mutate: h => {
    h.events.splice(4, 1);
  } },
  { name: 'duplicate tail', failure: /noncontiguous publication after 3/, mutate: h => {
    h.events.splice(4, 0, h.tailFrame);
  } },
  { name: 'wrong chat', failure: /noncontiguous publication after 2/, mutate: h => {
    h.events[4] = { ...h.tailFrame, chatId: otherChat };
  } },
  { name: 'sparse range', failure: /sparse durable suffix/, mutate: h => {
    h.witness.sentinel.receipt = { ...h.witness.sentinel.receipt, ordinal: 5 };
    h.witness.committed.lastOrdinal = 5;
    const row = h.notice(h.witness.sentinel);
    h.witness.committed.rows[3] = row;
    h.events[5] = h.frame(row, 4, 5);
  } },
  { name: 'range exceeds the dense suffix', failure: /range exceeds durable prefix/, mutate: h => {
    h.events[5] = { ...h.sentinelFrame, lastOrdinal: 5 };
  } },
  { name: 'consistently wrong known payload', failure: /known write tail: durable payload differs from request/, mutate: h => {
    const row = h.notice(h.witness.tail, 'Wrong tail content');
    h.witness.committed.rows[2] = row;
    h.events[4] = h.frame(row);
  } },
  { name: 'consistently wrong sentinel payload', failure: /known write sentinel: durable payload differs from request/, mutate: h => {
    const row = h.notice(h.witness.sentinel, 'Wrong sentinel content');
    h.witness.committed.rows[3] = row;
    h.events[5] = h.frame(row);
  } },
  { name: 'wrong known receipt ordinal', failure: /known write tail: receipt ordinal/, mutate: h => {
    h.witness.tail.receipt = { ...h.witness.tail.receipt, ordinal: 4 };
  } },
  { name: 'wrong sentinel receipt view', failure: /known write sentinel: receipt identity/, mutate: h => {
    h.witness.sentinel.receipt = { ...h.witness.sentinel.receipt, transcriptViewId: otherView };
  } },
];

for (const { name, failure, mutate } of badHistories) {
  test(`publication witness rejects ${name}`, () => {
    const honest = history();
    const observer = history();
    mutate(observer);
    assertSocketLedger({ ...honest.witness, socket: 'origin', events: honest.events });
    expect(() => assertSocketLedger({ ...observer.witness, socket: 'observer', events: observer.events })).toThrow(failure);
  });
}

test('child edge accepts earlier child idle but rejects parent result before the child terminal', () => {
  const admission = { requestViewId: view, requestOrdinal: 1, chatId: otherChat };
  const interrupted = { type: 'script-outcome', requestViewId: view, requestOrdinal: 1,
    status: 'error', code: 'CHILD_INTERRUPTED', effectCount: 1 } as const;
  const edge = { socket: 'observer', parent: chat, admission, childView: otherView, endOrdinal: 2,
    turnId: 'child-turn', clientRequestId: 'child-request' };
  const row = new ChatMessagesMessage(otherChat, otherView, [], 2, 2, [], edge.turnId);
  const terminal = new AgentRunFinishedMessage(otherChat, 0, edge.turnId, edge.clientRequestId, undefined, 'interrupted');
  const result = new ChatMessagesMessage(chat, view, [{ ordinal: 2, message: new TranscriptNoticeMessage(at, 'Child interrupted', interrupted) }], 2, 2, []);
  const idle = new ChatProcessingUpdatedMessage(otherChat, null);
  expect(assertInterruptedChildEdge({ ...edge, events: [row, idle, terminal, result, idle] })).toEqual(interrupted);
  expect(() => assertInterruptedChildEdge({ ...edge, events: [row, idle, result, terminal, idle] }))
    .toThrow(/child terminal before linked parent result/);
  expect(assertInterruptedChildEdge({ ...edge, events: [row, terminal, idle, result] })).toEqual(interrupted);
  expect(() => assertInterruptedChildEdge({ ...edge, events: [row, idle, terminal, result] }))
    .toThrow(/child idle after terminal/);
  const unrelated = new ChatMessagesMessage(chat, view, [{ ordinal: 2, message: new TranscriptNoticeMessage(at,
    'Other interruption', { ...interrupted, requestOrdinal: 9 }) }], 2, 2, []);
  expect(() => assertInterruptedChildEdge({ ...edge, events: [row, terminal, unrelated, idle] }))
    .toThrow(/linked parent result identity/);
});
