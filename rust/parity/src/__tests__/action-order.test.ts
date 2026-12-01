import { expect, test } from 'bun:test';
import { newTurnAccepted, turnAction, type ActionIdentity } from '../action-order.js';
import { compareTraces, groupTrace, recordStrictTraces, traceActionOrder, type Traces } from '../traces.js';
import type { TraceRecord } from '../trace-sink.js';
import type { Json } from '../wildcard.js';

const suite = 'fixture.test.ts';
const title = 'one action';
const actionIds = { chat: 'chat', turn: 'turn', request: 'request' };
const reply = (order: number, socket: number | undefined = 1): TraceRecord => ({
  test: title, order, stream: 'action-reply', socket, actionIds, action: { kind: 'run', sent: 1 }, value: null,
});
const frame = (order: number, type: string, fields: Record<string, Json> = {},
  identity: ActionIdentity = actionIds, socket = 1): TraceRecord => ({
  test: title, order, stream: 'broadcasts', socket, actionIds: identity, group: JSON.stringify([identity.chat, type]),
  value: { chatId: identity.chat, type, ...fields },
});
const processing = (order: number, phase: string | null) =>
  frame(order, 'chat-processing-updated', { phase }, { chat: 'chat' });
const capture = (...records: TraceRecord[]): Traces => new Map([[suite, groupTrace(records, true)]]);
const details = (sample: Traces) => traceActionOrder(sample.get(suite)?.[title]);

test('observed admission order is gated without changing stored projection', () => {
  const running = processing(2, 'running');
  const rows = frame(3, 'chat-messages', { turnId: 'turn' });
  const idle = processing(5, null);
  const finished = frame(6, 'agent-run-finished', { turnId: 'turn' });
  const fresh = capture(running, rows, reply(4), idle, finished);
  const old = capture(...[running, rows, idle, finished].map(({ actionIds: _ids, ...frame }) => frame));
  const golden = recordStrictTraces([fresh, fresh]).golden;
  expect(golden).toEqual(recordStrictTraces([old, old]).golden);
  expect(compareTraces(golden, fresh).problems).toEqual([]);
  expect(details(old)).toEqual([]);
  expect(details(fresh)[0]?.terminals).toEqual([
    { type: 'chat-processing-updated(null)', order: 5 },
    { type: 'agent-run-finished', order: 6 },
  ]);

  const earlyIdle = capture(running, rows, idle, reply(6), { ...finished, order: 7 });
  expect(compareTraces(golden, earlyIdle).problems[0]?.difference).toMatchObject({
    path: '$.actionOrder', actual: expect.stringContaining('chat-processing-updated(null) #5'),
  });
  const bothEarly = recordStrictTraces([earlyIdle, earlyIdle]);
  expect(bothEarly.problems[0]?.difference.path).toBe('$.actionOrder');
  expect(bothEarly.golden.get(suite)).not.toHaveProperty(title);
});

for (const type of ['agent-run-finished', 'agent-run-failed']) {
  test(`rejects early correlated ${type}, including request-only outcomes`, () => {
    const terminal = frame(3, type, {}, { chat: 'chat', request: 'request' });
    const golden = recordStrictTraces([capture(reply(2), terminal), capture(reply(2), terminal)]).golden;
    expect(compareTraces(golden, capture(terminal, reply(4))).problems[0]?.difference.actual)
      .toContain(`${type} #3`);
  });
}

test('ignores an earlier processing span, old turns, other chats, and other sockets', () => {
  const sample = capture(processing(0, 'running'), frame(2, 'chat-messages'),
    frame(3, 'agent-run-finished', {}, { chat: 'chat', turn: 'prior' }),
    processing(4, null), frame(5, 'agent-run-finished', {}, { ...actionIds, chat: 'other' }),
    frame(6, 'agent-run-finished', {}, actionIds, 2), reply(7));
  expect(details(sample)[0]?.terminals).toEqual([]);
  expect(details(capture(frame(2, 'agent-run-finished'), { ...reply(3), socket: undefined }))[0]?.terminals).toEqual([]);
});

test('does not credit unanchored or overlapping processing as verified', () => {
  const missingAnchor = capture(processing(2, 'running'), processing(3, null), reply(4));
  expect(details(missingAnchor)[0]?.terminals).toEqual([]);
  const overlapping = capture(processing(2, 'running'), frame(3, 'chat-messages'),
    frame(4, 'chat-messages', {}, { chat: 'chat', turn: 'other' }), processing(5, null), reply(6));
  expect(details(overlapping)[0]?.terminals).toEqual([]);
});

test('recognizes only the turn launch routes and labels the approval run', () => {
  const approval = 'User has approved your plan. You can now start coding. Start with updating your todo list if applicable\n\n## Approved Plan:\nFixture';
  expect(turnAction('POST', '/api/v1/chats/run', { command: approval })).toBe('plan-resume');
  expect(turnAction('POST', '/api/v1/chats/run', { command: 'Normal prompt' })).toBe('run');
  expect(turnAction('POST', '/api/v1/chats/permissions/decision', {})).toBeUndefined();
  expect(turnAction('GET', '/api/v1/chats/start', {})).toBeUndefined();
});

test('rejected and duplicate HTTP replies do not start a second turn', () => {
  const accepted = { chatId: 'chat', turnId: 'turn', clientRequestId: 'request', success: true, status: 'accepted' };
  expect(newTurnAccepted(true, accepted)).toBeTrue();
  expect(newTurnAccepted(false, accepted)).toBeFalse();
  expect(newTurnAccepted(true, { ...accepted, status: 'duplicate' })).toBeFalse();
  expect(newTurnAccepted(true, { ...accepted, turnId: undefined })).toBeFalse();
});
