import { expect, test } from 'bun:test';
import type { TranscriptSearchStatusV1 } from '../../../contract/chat-search.js';
import { parseKnownDifferences } from '../known-differences.js';
import { NoticeRows } from '../notice-order.js';
import { compareSuiteTrace, trackTraceRegressions } from '../suite-trace-check.js';
import { traceGroup } from '../trace-unstable.js';
import { groupTrace, mergeTraces, strictGolden, type Traces } from '../traces.js';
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

test('allows reordered free frames but compares payload, same-type order, and deletion', () => {
  const v1 = frame('chat-a', 'chat-execution-control-updated', { control: { version: 1 } });
  const v2 = frame('chat-a', 'chat-execution-control-updated', { control: { version: 2 } });
  const title1 = frame('chat-a', 'chat-title-updated', { title: 'First' });
  const title2 = frame('chat-a', 'chat-title-updated', { title: 'Second' });
  const deleted = frame('chat-a', 'chat-session-deleted');
  const goldens = capture(v1, title1, v2, title2, deleted);
  const compare = (...events: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, capture(...events), 'rust');
  expect(compare(v2, v1, title1, title2, deleted)).toMatchObject({ problems: [], freeFrameCounts: [] });
  expect(compare(v2, v1, title2, title1, deleted).problems[0]?.difference.path).toStartWith('$.chatOrder["chat-title-updated"]');
  expect(compare(v1, title1, title2, deleted, v2).problems[0]?.difference.path).toStartWith('$.chatOrder.deletion');
  expect(compare(v1, title1, title2, deleted).problems[0]?.difference.path).toStartWith('$.broadcasts');
  const group = traceGroup('chat-a', 'chat-execution-control-updated');
  const path = `$.broadcasts[${JSON.stringify(group)}]["1"]`;
  // A repeated frame is a re-publication only when its whole payload repeats.
  const repeated = capture(v1, title1, v2, v2, title2, deleted);
  const strict = (goldens: Traces, ...events: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, capture(...events), 'rust');
  expect(strict(repeated, v2, v1, title1, title2, deleted)).toMatchObject({ problems: [], freeFrameCounts: [], republications: [{ path, expected: 1, actual: 0 }] });
  expect(strict(goldens, v2, v2, v1, title1, title2, deleted)).toMatchObject({ problems: [], republications: [{ path, expected: 0, actual: 1 }] });
  expect(strict(repeated, v1, title1, title2, deleted).problems[0]?.difference).toMatchObject({ path, kind: 'length', expected: '2 items' });
  const revised = frame('chat-a', 'chat-execution-control-updated', { control: { version: 2, entries: ['steer'] } });
  const distinct = capture(v1, title1, v2, revised, title2, deleted);
  expect(strict(distinct, revised, v2, v1, title1, title2, deleted).problems).toEqual([]);
  expect(strict(distinct, v2, v1, title1, title2, deleted).problems[0]?.difference).toMatchObject({ path, kind: 'length', expected: '3 items' });
  expect(strict(capture(v1, v2, v1, title1, deleted), v1, v1, v2, title1, deleted)).toMatchObject({
    problems: [], republications: [{ path, expected: 1, actual: 1 }],
  });
});

test('deletion allows only a repeat of the last whole processing frame on the same chat and socket', () => {
  const chat = 'provisional-chat';
  const socket = 3;
  const onChat = (type: string, payload: Record<string, Json> = {}) => frame(chat, type, payload, socket);
  const idle = onChat('chat-processing-updated', { phase: null });
  const running = onChat('chat-processing-updated', { phase: 'running' });
  const activity = onChat('chat-activity-updated', { activityStatus: 'error' });
  const failure = onChat('agent-run-failed', { error: 'Rejected start' });
  const deleted = onChat('chat-session-deleted');
  const tail = [running, idle, activity, failure, deleted];
  const withoutRepeat = capture(...tail);
  const withRepeat = capture(...tail, idle);
  const path = '$.chatOrder.deletion["3"]["provisional-chat"]';
  for (const controller of ['original', 'rust'] as const) {
    const compare = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, controller);
    expect(compare(withRepeat, withoutRepeat)).toMatchObject({ problems: [],
      republications: expect.arrayContaining([{ suite, test: title, path, expected: 1, actual: 0 }]) });
    expect(compare(withoutRepeat, withRepeat)).toMatchObject({ problems: [],
      republications: expect.arrayContaining([{ suite, test: title, path, expected: 0, actual: 1 }]) });
    for (const extra of [running, onChat('chat-processing-updated'), activity,
      onChat('chat-messages', { firstOrdinal: 1, lastOrdinal: 1, messages: [{ ordinal: 1 }] }),
      failure, onChat('agent-run-finished'), onChat('terminal-terminated', { terminalId: 'terminal', attachmentId: 'attachment' }),
      onChat('chat-session-created'), deleted]) {
      expect(compare(withRepeat, capture(...tail, idle, extra)).problems[0]?.difference.path).toBe(path);
    }
    for (const prior of [frame(chat, idle.value.type, { phase: null }, 2), frame('other-chat', idle.value.type, { phase: null }, socket)]) {
      expect(compare(capture(prior, deleted), capture(prior, deleted, idle)).problems[0]?.difference.path).toBe(path);
    }
  }
});

test('deletion repeats stop at the first changed processing payload or other frame', () => {
  const chat = 'provisional-chat';
  const onChat = (type: string, payload: Record<string, Json> = {}) => frame(chat, type, payload, 3);
  const idle = onChat('chat-processing-updated', { phase: null });
  const running = onChat('chat-processing-updated', { phase: 'running' });
  const created = onChat('chat-session-created');
  const activity = onChat('chat-activity-updated', { activityStatus: 'working' });
  const rows = onChat('chat-messages', { firstOrdinal: 1, lastOrdinal: 1, messages: [{ ordinal: 1 }] });
  const tail = [running, idle, onChat('chat-session-deleted')];
  const path = '$.chatOrder.deletion["3"]["provisional-chat"]';
  for (const controller of ['original', 'rust'] as const) {
    const compare = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, controller);
    for (const otherFrame of [rows, activity]) {
      for (const prefix of [tail, [...tail, created]]) {
        expect(compare(capture(...prefix, running, otherFrame, idle), capture(...prefix, running, idle, otherFrame))
          .problems[0]?.difference.path).toStartWith(path);
      }
    }
    for (const barrier of [created, activity, running, onChat('chat-processing-updated', { phase: null, reason: 'changed' })]) {
      expect(compare(capture(...tail, barrier), capture(...tail, barrier, idle)).problems[0]?.difference.path).toBe(path);
    }
    expect(compare(capture(...tail, created), capture(...tail, idle, idle, created))).toMatchObject({ problems: [],
      republications: expect.arrayContaining([{ suite, test: title, path, expected: 0, actual: 2 }]) });
  }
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
  const trigger = frame('chat-a', 'chat-messages', {
    firstOrdinal: 3, lastOrdinal: 3, transcriptViewId: 'view', messages: [{ ordinal: 3, message: { type: 'assistant-message' } }],
  });
  const notice = (ordinal: number, content = 'delivered') => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [{ ordinal,
      message: { type: 'transcript-notice', content, detail: { type: 'inter-agent-message-outcome' } } }],
  });
  const closing = (ordinal: number) => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [], turnId: 'run',
  });
  const end = frame('chat-a', 'agent-run-finished', { turnId: 'run' });
  const before = capture(trigger, notice(4), closing(5), end);
  const compare = (...frames: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens: before, known: [], exclusions: [] }, capture(trigger, ...frames), 'rust');
  expect(compare(closing(4), end, notice(5))).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
  expect(compare(closing(4), notice(5), end)).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
  expect(compare(closing(4), end, notice(5, 'not delivered')).problems[0]?.difference.path).toContain('independent-transcript-notices');
  expect(compare(closing(4), end, notice(6)).problems[0]?.difference.path).toStartWith('$.chatOrder.transcriptGaps');
  const after = capture(trigger, closing(4), end, notice(5));
  const legacy = mergeTraces([before, after]);
  expect(legacy.unstableBroadcasts).toHaveLength(1);
  const recorded = strictGolden([before, after], legacy.golden);
  expect(recorded.unstable).toEqual([]);
  const golden = recorded.golden.get(suite)?.[title];
  expect(golden).not.toHaveProperty('unstableBroadcasts');
  expect(golden).toHaveProperty('projection');
  for (const sample of [before, after]) {
    expect(compareSuiteTrace(suite, { goldens: recorded.golden, known: [], exclusions: [] }, sample, 'rust').problems).toEqual([]);
  }
});

test('does not collapse executor availability, title, or project-path publications', () => {
  const state = (availability: string) => frame(null, 'executors-changed', { executors: [{ id: 'remote', availability }] });
  const title = frame('chat-a', 'chat-title-updated', { title: 'Chat' });
  const path = frame('chat-a', 'chat-project-path-updated', { projectPath: '/workspace' });
  const stable = [state('ready'), state('reconnecting'), state('offline'), state('ready'), title, title, path, path] as const;
  const one = capture(...stable);
  const expected = strictGolden([one, one], mergeTraces([one, one]).golden).golden;
  const contract = (...frames: Parameters<typeof capture>) =>
    compareSuiteTrace(suite, { goldens: expected, known: [], exclusions: [] }, capture(...frames), 'rust');
  expect(contract(...stable).problems).toEqual([]);
  expect(contract(state('ready'), state('offline'), state('reconnecting'), state('ready'), title, title, path, path)
    .problems[0]?.difference.path).toContain('executors-changed');
  expect(contract(...stable.filter((_, index) => index !== 5)).problems[0]?.difference.path).toContain('chat-title-updated');
  expect(contract(...stable.slice(0, -1)).problems[0]?.difference.path).toContain('chat-project-path-updated');
});

test('a processing value cannot move to another chat unless both already hold it', () => {
  const processing = (chat: string, phase: string | null) => frame(chat, 'chat-processing-updated', { phase });
  const first = processing('chat-a', 'running'), second = processing('chat-b', 'running');
  const repeat = capture(first, second, first, processing('chat-a', null), processing('chat-b', null));
  const compare = (goldens: Traces, actual: Traces) =>
    compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  // Moving an equal repeat is indistinguishable from one chat omitting it and the other independently publishing it.
  expect(compare(repeat, capture(first, second, second, processing('chat-a', null), processing('chat-b', null)))
    .problems).toEqual([]);
  const transition = capture(first, second, processing('chat-a', 'reconnecting'), processing('chat-a', null), processing('chat-b', null));
  expect(compare(transition, capture(first, second, processing('chat-b', 'reconnecting'),
    processing('chat-a', null), processing('chat-b', null))).problems[0]?.difference.path).toStartWith('$.chatOrder.processing');
});

test('versioned settings and board invalidations deduplicate in the receive inventory', () => {
  const settings = frame(null, 'settings-changed', { settings: { version: 1 } });
  const boards = frame(null, 'chat-boards-invalidated', { revision: 1, reason: 'changed' });
  const golden = capture(settings, boards);
  const actual = capture(boards, settings, boards, settings);
  const result = compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, actual, 'rust');
  expect(result.problems).toEqual([]);
  expect(result.receiveOrder).toMatchObject([{ kind: 'accepted interleaving' }]);
  const old = golden.get(suite)?.[title];
  if (!isObject(old)) throw new Error('missing golden');
  old.receiveOrder = { 1: [[null, 'settings-changed'], [null, 'chat-boards-invalidated', 'changed']] };
  const lifted = compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, actual, 'rust');
  expect(lifted.problems).toEqual([]);
  expect(lifted.receiveOrder).toMatchObject([{ kind: 'accepted interleaving' }]);
  expect(compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, capture(settings, boards), 'rust')
    .receiveOrder).toEqual([]);
});

test('a mid-session replay keeps previously observed notice offsets', () => {
  const rows = new NoticeRows();
  const batch = (ordinal: number, message: Json) => ({
    transcriptViewId: 'view', firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [{ ordinal, message }],
  });
  const trigger = batch(1, { type: 'assistant-message' });
  const later = batch(3, { type: 'bash-tool-use' });
  rows.project(trigger);
  rows.project(batch(2, { type: 'transcript-notice', detail: { type: 'chat-id-disclosure' } }));
  expect(rows.project(later).rows?.firstOrdinal).toBe(2);
  rows.project(trigger);
  expect(rows.project(later).rows?.firstOrdinal).toBe(2);
});

test('an inter-agent outcome can follow a hidden command but cannot cross it', () => {
  const row = (ordinal: number, turnId?: string) => frame('chat-a', 'chat-messages', {
    transcriptViewId: 'view', firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [],
    ...(turnId ? { turnId } : {}),
  });
  const notice = (ordinal: number) => frame('chat-a', 'chat-messages', {
    transcriptViewId: 'view', firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [
      { ordinal, message: { type: 'transcript-notice', detail: { type: 'inter-agent-message-outcome' } } },
    ],
  });
  const goldens = capture(row(2), row(3), notice(4), row(5, 'run'));
  const compare = (...frames: Parameters<typeof capture>) =>
    compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, capture(...frames), 'rust');
  expect(compare(row(2), row(3), row(4, 'run'), notice(5)).problems).toEqual([]);
  expect(compare(row(2), notice(3), row(4), row(5, 'run')).problems[0]?.difference.path).toStartWith('$.chatOrder.viewNotices');
});

test('reports a settings capture ending at a shared payload prefix without ignoring changed payloads', () => {
  const settings = (version: number, mode = 'on') => frame(null, 'settings-changed', { settings: { version, mode } });
  const goldens = capture(settings(1), settings(2), settings(3));
  const compare = (...frames: Parameters<typeof capture>) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, capture(...frames), 'rust');
  expect(compare(settings(3), settings(1), settings(2))).toMatchObject({ problems: [] });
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

test('requires every order-free frame exactly once on each socket', () => {
  const settings = (version: number, mode = 'on') => frame(null, 'settings-changed', { settings: { version, mode } });
  const path = `$.broadcasts[${JSON.stringify(traceGroup(null, 'settings-changed'))}]["1"]`;
  const contract = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  const three = capture(settings(1), settings(2), settings(3));
  const two = capture(settings(1), settings(2));
  expect(contract(three, capture(settings(1), settings(2)))).toMatchObject({
    problems: [{ difference: { path, kind: 'length', expected: '3 items' } }], freeFrameCounts: [{ expected: 3, actual: 2 }],
  });
  expect(contract(two, capture(settings(1), settings(2), settings(3))).problems[0]?.difference).toMatchObject({ path, kind: 'length', expected: '2 items' });
  expect(contract(two, capture(settings(1), settings(2), settings(2, 'unapproved'))).problems[0]?.difference).toMatchObject({ path, kind: 'length', expected: '2 items' });
  expect(contract(three, capture(settings(1), settings(2), settings(2))).problems[0]?.difference).toMatchObject({ path, kind: 'length', expected: '3 items' });
  expect(contract(capture(settings(1), settings(2), settings(1)), capture(settings(2), settings(1)))).toMatchObject({
    problems: [], republications: [{ path, expected: 1, actual: 0 }],
  });
  expect(contract(two, capture(settings(2), settings(1))).problems).toEqual([]);
  expect(contract(capture(settings(1)), capture(settings(1), settings(1)))).toMatchObject({ problems: [],
    republications: [{ path, expected: 0, actual: 1 }] });
});

test('pairs stateless broadcasts as a multiset without collapsing repeated notifications', () => {
  const a = frame(null, 'chat-list-refresh-requested', { reason: 'chat-added' });
  const b = frame(null, 'chat-list-refresh-requested', { reason: 'pinned-toggled' });
  const invalidated = frame(null, 'api-providers-invalidated');
  const read = frame('chat-a', 'chat-read-updated-v1', { lastReadAt: '{{timestamp}}' });
  const unversioned = frame(null, 'settings-changed', { settings: {} });
  const contract = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  expect(contract(capture(a, a, b), capture(b, a))).toMatchObject({
    problems: [{ difference: { kind: 'length', expected: '3 items' } }], republications: [],
  });
  expect(contract(capture(a, b, a), capture(a, a, b))).toMatchObject({ problems: [], republications: [] });
  for (const event of [invalidated, read, unversioned]) {
    expect(contract(capture(event, event), capture(event))).toMatchObject({
      problems: [{ difference: { kind: 'length', expected: '2 items' } }], republications: [],
    });
  }
});

test('records an unordered notification multiset only if the original runs agree on counts', () => {
  const a = frame(null, 'chat-list-refresh-requested', { reason: 'chat-added' });
  const b = frame(null, 'chat-list-refresh-requested', { reason: 'pinned-toggled' });
  const sample = capture(a, b, a);
  const permuted = capture(a, a, b);
  const fewer = capture(b, a);
  const stable = strictGolden([sample, permuted], mergeTraces([sample, permuted]).golden);
  expect(stable.unstable).toEqual([]);
  const fixtures = { goldens: stable.golden, known: [], exclusions: [] };
  expect(compareSuiteTrace(suite, fixtures, permuted, 'rust').problems).toEqual([]);
  expect(compareSuiteTrace(suite, fixtures, fewer, 'rust').problems[0]?.difference.kind).toBe('length');
  const unstable = strictGolden([sample, fewer], mergeTraces([sample, fewer]).golden);
  expect(unstable.unstable[0]?.difference.kind).toBe('length');
  expect(unstable.golden.get(suite)?.[title]).not.toHaveProperty('projection');
});

test('keeps the session lifetime across every turn of one chat', () => {
  const created = frame('chat-a', 'chat-session-created');
  const turn = (id: string, ordinal: number) => [
    frame('chat-a', 'chat-messages', { turnId: id, firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [{ ordinal }] }),
    frame('chat-a', 'agent-run-finished', { turnId: id }),
  ];
  const golden = capture(created, ...turn('first', 1), ...turn('second', 2));
  expect(golden.get(suite)?.[title]).toMatchObject({ chatOrder: { lifetime: { 1: { 'chat-a': [
    { type: 'chat-session-created' }, { type: 'agent-run-finished', detail: 'first' }, { type: 'agent-run-finished', detail: 'second' },
  ] } } } });
  const contract = (actual: Traces) => compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, actual, 'rust');
  expect(contract(golden)).toMatchObject({ problems: [], receiveOrder: [] });
  expect(contract(capture(...turn('first', 1), created, ...turn('second', 2))).problems[0]?.difference.path).toStartWith('$.chatOrder.lifetime');
  const relocated = capture(created, ...turn('first', 1), frame('chat-a', 'chat-project-path-updated', { projectPath: '/elsewhere' }), ...turn('second', 2));
  expect(relocated.get(suite)?.[title]).not.toHaveProperty('chatOrder.lifetime');
});

test('rejects an outcome notice that repeats or precedes delivered ordinals', () => {
  const notice = (ordinal: number) => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [{ ordinal,
      message: { type: 'transcript-notice', detail: { type: 'inter-agent-message-outcome' } } }],
  });
  const closing = (ordinal: number) => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [], turnId: 'run',
  });
  const end = frame('chat-a', 'agent-run-finished', { turnId: 'run' });
  const golden = capture(notice(4), closing(5), end);
  for (const actual of [capture(closing(4), end, notice(4)), capture(closing(4), end, notice(2)), capture(notice(4), closing(5), notice(1), end)]) {
    expect(compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, actual, 'rust'))
      .toMatchObject({ problems: [{ difference: { path: '$.chatOrder.transcriptGaps', kind: 'extra' } }], receiveOrder: [{ kind: 'contract also differs' }] });
  }
});

test('records replay frames delivered after a terminal take-over', () => {
  const terminal = { terminalId: 'terminal', attachmentId: 'a' };
  const output = frame(null, 'terminal-output', { ...terminal, sequence: 1 });
  const takeover = frame(null, 'terminal-taken-over', terminal);
  const status = frame(null, 'terminal-status', { ...terminal, terminal: { terminalId: 'terminal' } });
  const golden = capture(output, takeover, status);
  const contract = (actual: Traces) => compareSuiteTrace(suite, { goldens: golden, known: [], exclusions: [] }, actual, 'rust');
  expect(contract(golden)).toMatchObject({ problems: [], receiveOrder: [] });
  for (const type of ['terminal-replay-batch', 'terminal-replay-truncated']) {
    const actual = capture(output, takeover, frame(null, type, terminal), status);
    expect(actual.get(suite)?.[title]).toMatchObject({ chatOrder: { terminalTakeover: { 1: { '["terminal","a"]': [
      { type: 'terminal-taken-over' }, { type },
    ] } } } });
    expect(contract(actual).problems[0]?.difference.path).toMatch(/^\$\.chatOrder\.terminal(Takeover)?\[/);
  }
});

test('compares distinct consecutive processing and activity values, not re-publications', () => {
  const phase = (value: string | null) => frame('chat-a', 'chat-processing-updated', { phase: value });
  const activity = (value: string) => frame('chat-a', 'chat-activity-updated', { activityStatus: value });
  const contract = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  expect(contract(capture(phase('running'), phase('running'), phase(null)), capture(phase('running'), phase(null), phase(null)))).toMatchObject({
    problems: [], receiveOrder: [{ kind: 'accepted interleaving' }],
    republications: [{ path: '$.chatOrder.processing["1"]["chat-a"]', expected: 1, actual: 1 },
      { path: `$.broadcasts[${JSON.stringify(traceGroup('chat-a', 'chat-processing-updated'))}]["1"]`, expected: 1, actual: 1 }],
  });
  expect(contract(capture(phase('running'), phase(null)), capture(phase('running'), phase(null), phase('running'), phase(null)))
    .problems[0]?.difference.path).toStartWith('$.chatOrder.processing');
  expect(contract(capture(phase('running'), phase(null), phase(null)), capture(phase('running'), phase(null)))
    .problems).toEqual([]);
  expect(contract(capture(activity('working'), activity('complete')), capture(activity('working'), activity('error')))
    .problems[0]?.difference.path).toStartWith('$.chatOrder["chat-activity-updated"]');
  // The last value is the client's, so a run end between a value and its repeat does not keep the repeat.
  const failed = frame('chat-a', 'agent-run-failed', { turnId: 'failed-turn' });
  const rows = frame('chat-a', 'chat-messages', { turnId: 'failed-turn', firstOrdinal: 1, lastOrdinal: 1, messages: [{ ordinal: 1 }] });
  const track = '$.chatOrder.processing["1"]["chat-a"]';
  const payloads = `$.broadcasts[${JSON.stringify(traceGroup('chat-a', 'chat-processing-updated'))}]["1"]`;
  const across = contract(capture(rows, phase('running'), phase(null), failed, phase(null), phase('running')),
    capture(rows, phase('running'), phase('running'), phase(null), failed, phase('running')));
  expect(across.problems).toEqual([]);
  expect(across.republications).toMatchObject([{ path: track, expected: 1, actual: 1 }, { path: payloads, expected: 1, actual: 1 }]);
  expect(across.receiveOrder).toMatchObject([{ kind: 'accepted interleaving' }]);
  expect(contract(capture(rows, phase('running'), failed, phase(null)), capture(rows, phase('running'), phase(null), failed))
    .problems[0]?.difference).toMatchObject({ path: track + '[1].detail', kind: 'type' });
  expect(contract(capture(phase('running'), phase('running')), capture(phase('running'), phase('stopping'))).problems[0]?.difference.path)
    .toStartWith('$.chatOrder.processing');

  const detailed = (revision: number) => ({ type: 'chat-activity-updated', chat: 'chat-a', detail: { status: 'working', revision } });
  const edited = (events: ReturnType<typeof detailed>[]) => {
    const captured = capture(activity('working')).get(suite)?.[title];
    if (!isObject(captured) || !isObject(captured.chatOrder)) throw Error('missing capture');
    return new Map([[suite, { [title]: { ...captured, chatOrder: { ...captured.chatOrder,
      'chat-activity-updated': { 1: { 'chat-a': events } } } } }]]);
  };
  expect(contract(edited([detailed(1), detailed(2)]), edited([detailed(1), detailed(1), detailed(2)]))
    .republications).toMatchObject([{ path: '$.chatOrder["chat-activity-updated"]["1"]["chat-a"]', expected: 0, actual: 1 }]);
  expect(contract(edited([detailed(1)]), edited([detailed(1), detailed(2)])).problems[0]?.difference.path)
    .toStartWith('$.chatOrder["chat-activity-updated"]');
});

test('only collapses identical processing, activity, and reload progress payloads', () => {
  const processing = frame('chat-a', 'chat-processing-updated', { phase: 'running' });
  const activity = frame('chat-a', 'chat-activity-updated', { activityStatus: 'working' });
  const progress = { stream: 'replies' as const, socket: 1, request: 'r1',
    value: { type: 'chat-reload-progress', chatId: 'chat-a', phase: 'saving', rows: 1 } };
  for (const event of [processing, activity, progress]) {
    const fixtures = { goldens: capture(event), known: [], exclusions: [] };
    const changed = { ...event, value: { ...event.value, chatId: 'chat-b' } };
    const extra = { ...event, value: { ...event.value, unexpected: true } };
    for (const repeat of [changed, extra]) {
      const { problems } = compareSuiteTrace(suite, fixtures, capture(event, repeat), 'rust');
      expect(problems[0]?.difference.path).toStartWith(event.stream === 'replies' ? '$.replyPayloads' : '$.broadcasts');
    }
  }
});

test('an idle repeat after a run outcome cannot replace the idle transition before it', () => {
  const phase = (value: string | null) => frame('chat-a', 'chat-processing-updated', { phase: value });
  const running = phase('running');
  const idle = phase(null);
  const finished = frame('chat-a', 'agent-run-finished', { turnId: 'turn' });
  const goldens = capture(running, idle, finished, idle);
  const compare = (actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  expect(compare(capture(running, idle, finished)).problems).toEqual([]);
  expect(compare(capture(running, finished, idle)).problems[0]?.difference.path)
    .toBe('$.chatOrder.processing["1"]["chat-a"][1].detail');
});

test('frees the stored position of a controller notice written outside a turn, within the order constraints', () => {
  const notice = (ordinal: number, kind = 'chat-id-disclosure', content = 'Sent chat ID {{chatId1}} to agent.') => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [{ ordinal,
      message: { type: 'transcript-notice', title: 'Chat ID auto-discovery', content, detail: { type: kind } } }],
  });
  const row = (ordinal: number, type: string) => frame('chat-a', 'chat-messages', {
    turnId: 'run', firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [{ ordinal, message: { type } }],
  });
  const end = frame('chat-a', 'agent-run-finished', { turnId: 'run' });
  const contract = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  const inTurn = (...frames: Parameters<typeof capture>) => capture(row(4, 'assistant-message'), ...frames);
  const notices = `$.broadcasts[${JSON.stringify(traceGroup('chat-a', 'independent-transcript-notices'))}]["1"]`;
  // The original stores the tool use at ordinal 5 and the notice at 6; the native stores the notice first.
  const golden = inTurn(row(5, 'bash-tool-use'), notice(6), end);
  expect(golden.get(suite)?.[title]).toMatchObject({ chatOrder: {
    transcript: { 1: { 'chat-a': [
      { type: 'chat-messages', detail: ['view', 4, 4, [4]] }, { type: 'chat-messages', detail: ['view', 5, 5, [5]] },
    ] } },
    viewNotices: { 1: { 'chat-a': [{ type: 'chat-messages', detail: ['view', [['turn', 4]]] }] } },
  } });
  expect(contract(golden, inTurn(notice(5), row(6, 'bash-tool-use'), end))).toMatchObject({
    problems: [], receiveOrder: [{ kind: 'accepted interleaving' }],
  });
  // Every notice is present on both sides with the same payload.
  expect(contract(golden, inTurn(row(5, 'bash-tool-use'), end)).problems[0]?.difference.path).toBe('$.chatOrder.viewNotices');
  expect(contract(golden, inTurn(notice(5, 'chat-id-disclosure', 'Sent another chat ID.'), row(6, 'bash-tool-use'), end))
    .problems[0]?.difference.path).toBe(`${notices}[0].content`);
  // Ordinals across the view stay contiguous, without a duplicate or a backward value.
  for (const actual of [inTurn(row(5, 'bash-tool-use'), notice(5), end), inTurn(notice(6), row(5, 'bash-tool-use'), end),
    inTurn(row(5, 'bash-tool-use'), notice(7), end)]) {
    expect(contract(golden, actual).problems[0]?.difference.path).toBe('$.chatOrder.transcriptGaps');
  }
  // Notices of the listed kinds keep their order among themselves.
  const outcome = (ordinal: number) => notice(ordinal, 'agent-start-outcome', 'Start agent (task): accepted.');
  expect(contract(inTurn(row(5, 'bash-tool-use'), notice(6), outcome(7), end), inTurn(row(5, 'bash-tool-use'), outcome(6), notice(7), end))
    .problems[0]?.difference.path).toBe(`${notices}[0].content`);
  // Turn rows keep their order once the notices are projected out.
  const turn = inTurn(row(5, 'bash-tool-use'), notice(6), row(7, 'read-tool-use'), end);
  expect(contract(turn, inTurn(notice(5), row(6, 'bash-tool-use'), row(7, 'read-tool-use'), end)).problems).toEqual([]);
  expect(contract(turn, inTurn(notice(5), row(6, 'read-tool-use'), row(7, 'bash-tool-use'), end)).problems[0]?.difference.path)
    .toContain('.messages[0].message.type');
  // A notice of a kind outside the list keeps its stored position.
  const failure = (ordinal: number) => notice(ordinal, 'chat-id-discovery-failure');
  expect(contract(capture(row(5, 'bash-tool-use'), failure(6), end), capture(failure(5), row(6, 'bash-tool-use'), end)).problems[0]?.difference.path)
    .toStartWith('$.chatOrder.turnRows');

  const terminal = (ordinal: number, turnId: string) => frame('chat-a', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [], turnId,
  });
  const twoTurns = capture(row(1, 'assistant-message'), notice(2), terminal(3, 'run'), end,
    row(4, 'user-message'), terminal(5, 'second'));
  for (const escaped of [
    capture(notice(1), row(2, 'assistant-message'), terminal(3, 'run'), end,
      row(4, 'user-message'), terminal(5, 'second')),
    capture(row(1, 'assistant-message'), terminal(2, 'run'), end,
      row(3, 'user-message'), terminal(4, 'second'), notice(5)),
  ]) expect(contract(twoTurns, escaped).problems[0]?.difference.path).toStartWith('$.chatOrder.viewNotices');
});

test('accepts the resume outcome on either side of the garcon-stop-agent parent terminal', () => {
  const row = (ordinal: number, payload: Record<string, Json> = {}) => frame('parent', 'chat-messages', {
    firstOrdinal: ordinal, lastOrdinal: ordinal, transcriptViewId: 'view', messages: [], ...payload,
  });
  const terminal = (ordinal: number) => row(ordinal, { turnId: 'parent-turn' });
  const notice = (ordinal: number, type = 'agent-resume-outcome', status = 'rejected') => row(ordinal, {
    messages: [{ ordinal, message: { type: 'transcript-notice', detail: { type, status, requestOrdinal: 12 } } }],
  });
  const finished = frame('parent', 'agent-run-finished', { turnId: 'parent-turn' });
  const compare = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  const remote = capture(row(12), notice(13), terminal(14), finished, row(15));
  const after = capture(row(12), terminal(13), finished, notice(14), row(15));
  expect(compare(remote, after)).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
  for (const invalid of [
    capture(row(12), terminal(13), finished, row(14)),
    capture(row(12), terminal(13), finished, notice(14, 'agent-resume-outcome', 'accepted'), row(15)),
    capture(row(12), terminal(13), finished, notice(15), row(16)),
    capture(row(12), terminal(13), finished, notice(13), row(14)),
    capture(row(12), terminal(13), finished, notice(12), row(14)),
  ]) expect(compare(remote, invalid).problems).toHaveLength(1);
  const start = (ordinal: number) => notice(ordinal, 'agent-start-outcome');
  expect(compare(capture(row(12), start(13), notice(14), terminal(15), finished),
    capture(row(12), notice(13), terminal(14), finished, start(15))).problems).toHaveLength(1);
  const unlisted = (ordinal: number) => notice(ordinal, 'resume-diagnostic');
  expect(compare(capture(row(12), unlisted(13), terminal(14), finished),
    capture(row(12), terminal(13), finished, unlisted(14))).problems).toHaveLength(1);
});

test('collapses a repeated search status pulse but keeps its payloads and order exact', () => {
  const status = (phase: TranscriptSearchStatusV1['phase'], queuedJobs: number, resync: TranscriptSearchStatusV1['resync'] = null) => {
    const indexed = Number(phase === 'ready');
    const pending = Number(phase === 'rebuilding');
    const failed = Number(phase === 'failed');
    const type = 'transcript-search-status';
    const value = { type, status: {
      version: 1, phase, queuedJobs, resync, chats: { total: 1, indexed, pending, failed, unindexed: 1 - indexed - pending - failed },
      activeChat: null, backlogRows: 0, lastErrorCode: null, updatedAt: '{{timestamp}}',
    } };
    return { ...frame(null, type), value };
  };
  const rebuilding = status('rebuilding', 1);
  const ready = status('ready', 0);
  const path = `$.broadcasts[${JSON.stringify(traceGroup(null, 'transcript-search-status'))}]["1"]`;
  const track = '$.chatOrder["transcript-search-status"]["1"].global';
  const contract = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  const three = capture(rebuilding, ready, rebuilding, ready, rebuilding, ready);
  expect(contract(three, capture(rebuilding, ready, rebuilding, ready, rebuilding, ready, rebuilding, ready))).toMatchObject({
    problems: [], receiveOrder: [{ kind: 'accepted interleaving' }], republications: [{ path: track, expected: 4, actual: 6 }, { path, expected: 4, actual: 6 }],
  });
  const two = capture(rebuilding, ready, rebuilding, ready);
  const resync = status('rebuilding', 1, { totalChats: 1, completedChats: 0 });
  expect(contract(two, capture(rebuilding, ready, resync, ready)).problems[0]?.difference.path).toBe(track);
  expect(contract(two, capture(rebuilding, ready, status('rebuilding', 2), ready)).problems[0]?.difference.path).toBe(path);
  expect(contract(three, capture(rebuilding, ready, rebuilding, ready, rebuilding, ready, rebuilding, status('failed', 0))).problems[0]?.difference)
    .toMatchObject({ path: track, kind: 'length', expected: '2 items' });
  expect(contract(two, capture(rebuilding, ready, rebuilding, ready, rebuilding)).problems[0]?.difference).toMatchObject({ path: track, kind: 'length', expected: '2 items' });
  expect(contract(two, capture(rebuilding, ready, ready, rebuilding)).problems[0]?.difference).toMatchObject({ path: track, kind: 'length', expected: '2 items' });
  expect(contract(capture(rebuilding, ready, status('rebuilding', 2), ready), capture(status('rebuilding', 2), ready, rebuilding, ready))
    .problems[0]?.difference).toMatchObject({ path: path + '[0].status.queuedJobs' });
});

test('collapses a repeated reload progress heartbeat but gates the reload sequence', () => {
  const reply = (request: string, type: string, progress?: [phase: string, rows: number]) => ({
    stream: 'replies' as const, socket: 1, request, value: { type, chatId: 'chat-a', ...(progress ? { phase: progress[0], rows: progress[1] } : {}) },
  });
  const progress = (phase: string, rows: number) => reply('r1', 'chat-reload-progress', [phase, rows]);
  const reloaded = reply('r1', 'chat-reloaded');
  const contract = (goldens: Traces, actual: Traces) => compareSuiteTrace(suite, { goldens, known: [], exclusions: [] }, actual, 'rust');
  expect(contract(capture(progress('saving', 30002), progress('saving', 30002), reloaded), capture(progress('saving', 30002), reloaded)))
    .toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }], republications: [
      { path: '$.chatOrder.reload["1"].r1', expected: 1, actual: 0 }, { path: '$.replyPayloads["1"].r1', expected: 1, actual: 0 },
    ] });
  const before = capture(progress('saving', 30002), reloaded);
  const saving = capture(progress('saving', 30002));
  expect(contract(saving, capture(progress('saving', 30002), progress('saving', 30003))).problems[0]?.difference.path).toStartWith('$.chatOrder.reload');
  expect(contract(saving, capture(progress('saving', 30002), reply('r1', 'chat-reload-progress'))).problems[0]?.difference.path).toStartWith('$.chatOrder.reload');
  expect(contract(before, capture(progress('saving', 30002), reloaded, progress('saving', 30002))).problems[0]?.difference.path).toStartWith('$.chatOrder.reload');
  expect(contract(before, capture(progress('reading', 5), progress('saving', 30002), reloaded)).problems[0]?.difference.path).toStartWith('$.chatOrder.reload');
});
