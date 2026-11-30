import { expect, test } from 'bun:test';
import { parseKnownDifferences } from '../known-differences.js';
import { compareSuiteTrace, trackTraceRegressions } from '../suite-trace-check.js';
import { traceGroup } from '../trace-unstable.js';
import { groupTrace, type Traces } from '../traces.js';
import type { TraceRecord } from '../trace-sink.js';
import { isObject, type Json } from '../wildcard.js';

const suite = 'integration-tests/tests/server/order.test.ts';
const title = 'one subscription per socket';
const frame = (chat: string | null, type: string, payload: Record<string, Json> = {}, socket = 1) => ({
  stream: 'broadcasts' as const, group: traceGroup(chat, type), socket, value: { type, chatId: chat, ...payload },
});
const capture = (...frames: Omit<TraceRecord, 'order' | 'test'>[]): Traces => new Map([[suite,
  groupTrace(frames.map((item, order) => ({ ...item, order, test: title })), true),
]]);

test('projects only contract frames, preserving ordinals on each chat and socket', () => {
  const created = frame('chat-a', 'chat-session-created');
  const rows = frame('chat-a', 'chat-messages', { turnId: 'turn-a', firstOrdinal: 4, lastOrdinal: 6, messages: [{ ordinal: 4 }, { ordinal: 6 }] });
  const stopped = frame('chat-a', 'chat-session-stopped');
  const idle = frame('chat-a', 'chat-processing-updated', { phase: null });
  const finished = frame('chat-a', 'agent-run-finished', { turnId: 'turn-a' });
  const processed = frame('chat-b', 'chat-processing-updated', {}, 2);
  const settings = frame(null, 'settings-changed');
  const control = frame('chat-a', 'chat-execution-control-updated', { control: { version: 2 } });
  const golden = capture(created, rows, settings, processed, control, stopped, idle, finished);
  expect(golden.get(suite)?.[title]).toMatchObject({ chatOrder: {
    transcript: { 1: { 'chat-a': [{ type: 'chat-messages', detail: [null, 4, 6, [4, 6]] }] } },
    processing: { 1: { 'chat-a': [{ type: 'chat-processing-updated', detail: null }, { type: 'agent-run-finished' }] },
      2: { 'chat-b': [{ type: 'chat-processing-updated' }] } },
    lifetime: { 1: { 'chat-a': [{ type: 'chat-session-created' }, { type: 'agent-run-finished' }] } },
  } });
  const path = '$.receiveOrder["1"][0][1]';
  const fixtures = { goldens: golden, known: [], exclusions: [], regressions: [{ suite, test: title, path, expected: 'a', actual: 'b' }] };
  const accepted = compareSuiteTrace(suite, fixtures, capture(processed, settings, rows, idle, created, stopped, control, finished), 'rust');
  expect(accepted).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }], excludedPaths: 0 });
  expect(trackTraceRegressions(accepted, suite, fixtures, 'rust')).toMatchObject({
    open: [], unexpected: [], stale: [], accepted: fixtures.regressions, unclassified: [],
  });

  const reordered = compareSuiteTrace(suite, fixtures, capture(rows, settings, processed, control, stopped, idle, finished, created), 'rust');
  expect(reordered.problems[0]?.difference.path).toStartWith('$.chatOrder.lifetime');
  expect(reordered.receiveOrder[0]?.kind).toBe('contract also differs');
  expect(trackTraceRegressions(reordered, suite, fixtures, 'rust')).toMatchObject({ open: reordered.problems, accepted: [] });

  const altered = compareSuiteTrace(suite, fixtures, capture(settings, created, rows, processed,
    frame('chat-a', 'chat-execution-control-updated', { control: { version: 3 } }), stopped, idle, finished), 'rust');
  expect(altered.problems[0]?.difference.path).toStartWith('$.broadcasts');
  expect(altered.receiveOrder[0]?.kind).toBe('contract also differs');
  expect(trackTraceRegressions(altered, suite, fixtures, 'rust')).toMatchObject({ open: altered.problems, accepted: [] });
});

test('does not confuse a missing or reordered ordinal with an accepted interleaving', () => {
  const isolated = (ordinals: number[]) => {
    const value = capture(frame('chat-a', 'chat-messages', {
      firstOrdinal: 1, lastOrdinal: 3, messages: ordinals.map(ordinal => ({ ordinal })),
    })).get(suite)?.[title];
    if (!isObject(value)) throw Error('missing capture');
    return new Map([[suite, { [title]: { ...value, broadcasts: {} } }]]);
  };
  const fixtures = { goldens: isolated([1, 2, 3]), known: [], exclusions: [] };
  for (const modified of [[2, 1, 3], [1, 3]]) {
    const compared = compareSuiteTrace(suite, fixtures, isolated(modified), 'rust');
    expect(compared.problems[0]?.difference.path).toBe('$.chatOrder.transcript["1"]["chat-a"][0].detail[3]' + (modified.length === 3 ? '[0]' : ''));
    expect(compared.receiveOrder).toEqual([]);
  }
});

test('gates view replacement and transient revisions, not processing snapshot interleaving', () => {
  const snapshot = frame(null, 'ws-pong', { processing: { outcome: 'snapshot', chats: [{ chatId: 'chat-a', phase: null }] } });
  const processing = frame('chat-a', 'chat-processing-updated', { phase: 'running' });
  const rows = (view: string) => frame('chat-a', 'chat-messages', { transcriptViewId: view });
  const change = frame('chat-a', 'chat-transcript-replaced', { previousTranscriptViewId: 'old', transcriptViewId: 'new' });
  const transient = (view: string, revision: number, type: string) => frame('chat-a', 'chat-transient-feed-mutation', {
    transcriptViewId: view, transientRevision: revision, mutation: { kind: type },
  });
  const posted = transient('old', 1, 'upsert');
  const removed = transient('old', 2, 'remove');
  const next = transient('new', 1, 'upsert');
  const testOrder = (before: Traces, after: Traces) => compareSuiteTrace(suite, { goldens: before, known: [], exclusions: [] }, after, 'rust');
  const unchanged = capture(snapshot, processing, rows('old'), posted, removed, change, next, rows('new'));
  expect(testOrder(unchanged, capture(posted, snapshot, rows('old'), removed, processing, change, rows('new'), next))
    .problems).toEqual([]);
  expect(testOrder(unchanged, capture(processing, snapshot, rows('old'), posted, removed, change, next, rows('new')))
    .problems).toEqual([]);
  expect(testOrder(unchanged, capture(snapshot, processing, posted, removed, change, rows('old'), next, rows('new')))
    .problems[0]?.difference.path).toStartWith('$.chatOrder.viewMessages');
  expect(testOrder(unchanged, capture(snapshot, processing, rows('old'), removed, posted, change, next, rows('new')))
    .problems[0]?.difference.path).toStartWith('$.chatOrder.transient');
  expect(testOrder(unchanged, capture(snapshot, processing, rows('old'), posted, removed, next, change, rows('new')))
    .problems[0]?.difference.path).toStartWith('$.chatOrder.viewTransient');
});

test('keeps reload requests and terminal attachments independent but gates each sequence', () => {
  const reply = (request: string, type: string, rows?: number) => ({
    stream: 'replies' as const, socket: 1, request, value: { type, chatId: 'chat-a', ...(rows === undefined ? {} : { rows }) },
  });
  const progress1 = reply('r1', 'chat-reload-progress', 1);
  const progress2 = reply('r1', 'chat-reload-progress', 2);
  const complete = reply('r1', 'chat-reloaded');
  const error = reply('r2', 'client-request-error');
  const contract = (original: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens: original, known: [], exclusions: [] }, actual, 'rust');
  const before = capture(progress1, error, progress2, complete);
  expect(contract(before, capture(error, progress1, progress2, complete)).problems).toEqual([]);
  expect(contract(before, capture(progress2, error, progress1, complete)).problems[0]?.difference.path).toStartWith('$.chatOrder.reload');
  expect(contract(before, capture(progress1, complete, error, progress2)).problems[0]?.difference.path).toStartWith('$.chatOrder.reload');
  const output = (terminalId: string, sequence: number) => frame(null, 'terminal-output', { terminalId, attachmentId: 'a', sequence });
  const barrier = frame(null, 'terminal-terminated', { terminalId: 'one', attachmentId: 'a' });
  const left = capture(output('one', 1), output('two', 1), output('one', 2), barrier);
  expect(contract(left, capture(output('two', 1), output('one', 1), output('one', 2), barrier)).problems).toEqual([]);
  expect(contract(left, capture(output('one', 1), output('two', 1), barrier, output('one', 2)))
    .problems[0]?.difference.path).toStartWith('$.chatOrder.terminalClosure');
});

test('allows reordered or coalesced free frames but compares payload, same-type order, and deletion', () => {
  const v1 = frame('chat-a', 'chat-execution-control-updated', { control: { version: 1 } });
  const v2 = frame('chat-a', 'chat-execution-control-updated', { control: { version: 2 } });
  const title1 = frame('chat-a', 'chat-title-updated', { title: 'First' });
  const title2 = frame('chat-a', 'chat-title-updated', { title: 'Second' });
  const deleted = frame('chat-a', 'chat-session-deleted');
  const goldens = capture(v1, title1, v2, v2, title2, deleted);
  const compare = (...events: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, capture(...events), 'rust');
  expect(compare(v2, v1, title1, title2, deleted)).toMatchObject({ problems: [], freeFrameCounts: [{ expected: 3, actual: 2 }] });
  expect(compare(v2, v1, title2, title1, deleted).problems[0]?.difference.path).toStartWith('$.chatOrder["chat-title-updated"]');
  expect(compare(v1, title1, title2, deleted, v2).problems[0]?.difference.path).toStartWith('$.chatOrder.deletion');
  expect(compare(v1, title1, title2, deleted).problems[0]?.difference.path).toStartWith('$.broadcasts');
});

test('does not impose the original exceptions as ordering invariants', () => {
  const phase = (value: string | null) => frame('chat-a', 'chat-processing-updated', { phase: value });
  const failedBeforeCommit = frame('chat-a', 'agent-run-failed', { turnId: 'literal' });
  const stopped = frame('chat-a', 'chat-session-stopped');
  const notice = frame('chat-a', 'chat-messages', { messages: [{ ordinal: 2, message: { type: 'transcript-notice' } }] });
  const operational = frame('chat-a', 'chat-operational-notice');
  const golden = capture(phase('running'), failedBeforeCommit, stopped, phase(null), operational, notice);
  const compare = (actual: Traces) => compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, actual, 'rust');
  expect(compare(capture(phase('running'), phase(null), notice, failedBeforeCommit, stopped, operational)).problems).toEqual([]);
  expect(compare(capture(phase(null), failedBeforeCommit, stopped, phase('running'), operational, notice)).problems[0]?.difference.path)
    .toStartWith('$.chatOrder.processing');

  const terminal = { terminalId: 'terminal', attachmentId: 'a' };
  const output = frame(null, 'terminal-output', { ...terminal, sequence: 1 });
  const takeover = frame(null, 'terminal-taken-over', terminal);
  const status = frame(null, 'terminal-status', { ...terminal, terminal: { terminalId: terminal.terminalId } });
  const validation = frame(null, 'terminal-error', { ...terminal, code: 'terminal-validation' });
  const disconnected = frame(null, 'terminal-error', { ...terminal, code: 'terminal-unavailable' });
  const frames = capture(output, takeover, status, validation, disconnected);
  const terminalCompare = (actual: Traces) => compareSuiteTrace(suite, { goldens: frames, known: [], exclusions: [] }, actual, 'rust');
  expect(terminalCompare(capture(validation, output, status, takeover, disconnected)).problems).toEqual([]);
  expect(terminalCompare(capture(takeover, output, status, validation, disconnected)).problems[0]?.difference.path)
    .toStartWith('$.chatOrder.terminalTakeover');
  expect(terminalCompare(capture(output, takeover, disconnected, status, validation)).problems[0]?.difference.path)
    .toStartWith('$.chatOrder.terminalClosure');
});

test('allows an inter-agent outcome to cross the closing row without losing data or ordinals', () => {
  const notice = (ordinal: number, content = 'delivered') => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [{ ordinal,
      message: { type: 'transcript-notice', content, detail: { type: 'inter-agent-message-outcome' } } }],
  });
  const closing = (ordinal: number) => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [], turnId: 'run',
  });
  const end = frame('chat-a', 'agent-run-finished', { turnId: 'run' });
  const before = capture(notice(4), closing(5), end);
  const compare = (...frames: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens: before, known: [], exclusions: [] }, capture(...frames), 'rust');
  expect(compare(closing(4), end, notice(5))).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
  expect(compare(closing(4), notice(5), end)).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
  expect(compare(closing(4), end, notice(5, 'not delivered')).problems[0]?.difference.path).toContain('async-inter-agent-notices');
  expect(compare(closing(4), end, notice(6)).problems[0]?.difference.path).toStartWith('$.chatOrder.transcriptGaps');
});

test('reports a settings capture ending at a shared payload prefix without ignoring changed payloads', () => {
  const settings = (version: number, mode = 'on') => frame(null, 'settings-changed', { settings: { version, mode } });
  const goldens = capture(settings(1), settings(2), settings(3));
  const compare = (...frames: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, capture(...frames), 'rust');
  expect(compare(settings(1), settings(2))).toMatchObject({ problems: [], freeFrameCounts: [{ expected: 3, actual: 2 }] });
  expect(compare(settings(1, 'off'), settings(2)).problems[0]?.difference.path).toStartWith('$.broadcasts');
  expect(compare(settings(1), settings(3)).problems[0]?.difference.path).toStartWith('$.broadcasts');

  const wildcard = capture(settings(1, '[..base64url:3]'), settings(2));
  const received = capture(settings(2), settings(1, 'a_B'));
  expect(compareSuiteTrace(suite, { goldens: wildcard, known: [], exclusions: [] }, received, 'rust'))
    .toMatchObject({ problems: [] });
});

test('keeps exact known payload approvals attached to the matching order-free frame', () => {
  const control = (version: number, content: string) => frame('chat-a', 'chat-execution-control-updated', { control: { version, content } });
  const group = traceGroup('chat-a', 'chat-execution-control-updated');
  const path = `$.broadcasts[${JSON.stringify(group)}]["1"][0].control.content`;
  const known = parseKnownDifferences([{ suite, case: title, path, result: 'accepted native value', reason: 'Exact synthetic difference.' }]);
  const goldens = capture(control(1, 'original'), control(2, 'unchanged'));
  const compare = (content: string) => compareSuiteTrace(suite, { goldens, known, exclusions: [] },
    capture(control(2, 'unchanged'), control(1, content)), 'rust');
  expect(compare('accepted native value')).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
  expect(compare('unapproved').problems[0]?.difference.path).toBe(path);
});

test('cannot classify legacy strict-only goldens as accepted without chatOrder evidence', () => {
  const created = frame('chat-a', 'chat-session-created');
  const settings = frame(null, 'settings-changed');
  const old = capture(created, settings).get(suite)?.[title];
  if (!isObject(old)) throw Error('missing capture');
  const { chatOrder: _order, ...legacy } = old;
  const fixtures = { goldens: new Map([[suite, { [title]: legacy }]]), known: [], exclusions: [],
    regressions: [{ suite, test: title, path: '$.receiveOrder["1"][0]', expected: 'a', actual: 'b' }] };
  const compared = compareSuiteTrace(suite, fixtures, capture(settings, created), 'rust');
  expect(compared).toMatchObject({ problems: [], receiveOrder: [{ kind: 'chatOrder not recorded' }] });
  expect(trackTraceRegressions(compared, suite, fixtures, 'rust')).toMatchObject({
    open: [], stale: [], accepted: [], unclassified: fixtures.regressions,
  });
});
