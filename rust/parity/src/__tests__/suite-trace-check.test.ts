import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseKnownDifferences } from '../known-differences.js';
import { compareNamedTrace, compareSuiteTrace, hasSuiteTrace, loadSuiteTraces, traceContext, trackTraceRegressions } from '../suite-trace-check.js';
import type { TraceRecord } from '../trace-sink.js';
import { broadcastExclusions, readTraceExclusions } from '../trace-unstable.js';
import { groupTrace, mergeTraces, writeTraces } from '../traces.js';

test('loads lane goldens and detects omitted or reordered browser broadcasts', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-suite-trace-check-'));
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const group = '["{{chatId1}}","chat-messages"]';
  const sample = (ordinals: number[]) => new Map([[suite, {
    'synthetic test': { http: [], replies: [], broadcasts: { [group]: ordinals.map(ordinal => ({ ordinal })) } },
  }]]);
  try {
    await writeTraces(join(root, 'rust/parity/suite-traces/local'), sample([1, 2]));
    await writeTraces(join(root, 'rust/parity/suite-traces/controller-dials'), sample([1, 3]));
    await writeTraces(join(root, 'rust/parity/suite-traces/worker-dials'), sample([1, 4]));
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    const localExclusion = { suite, chat: null, type: 'local-only-frame', reason: 'Synthetic Local race.' };
    const remoteExclusion = { suite, chat: null, type: 'other-frame', reason: 'Synthetic controller-dials race.' };
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), JSON.stringify([
      localExclusion, { ...remoteExclusion, lane: 'controller-dials' },
    ]));
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    const traces = await loadSuiteTraces(root, 'local');
    const controllerDials = await loadSuiteTraces(root, 'controller-dials');
    const workerDials = await loadSuiteTraces(root, 'worker-dials');
    expect(traces?.exclusions).toEqual([localExclusion]);
    expect(controllerDials?.exclusions).toEqual([remoteExclusion]);
    expect(workerDials?.exclusions).toEqual([]);
    expect(compareSuiteTrace(suite, traces!, sample([1, 2]), 'original').problems).toEqual([]);
    expect(compareSuiteTrace(suite, controllerDials!, sample([1, 3]), 'original').problems).toEqual([]);
    expect(compareSuiteTrace(suite, workerDials!, sample([1, 4]), 'original').problems).toEqual([]);
    expect(compareSuiteTrace(suite, workerDials!, sample([1, 3]), 'rust').problems).toHaveLength(1);
    expect(compareSuiteTrace(suite, traces!, new Map(), 'rust').problems).toHaveLength(1);
    expect(compareSuiteTrace(suite, traces!, sample([2, 1]), 'rust').problems[0]?.difference.path).toContain('ordinal');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test.each(['local', 'controller-dials'] as const)('classifies whole original traces and projects only named paths on %s', async lane => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-unstable-original-'));
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const frozen = 'path exclusion';
  const unsteady = 'whole original trace';
  const values = (omitted: number, kept: number) => ({ broadcasts: { omitted, kept } });
  const before = new Map([[suite, { [unsteady]: values(1, 1), [frozen]: values(1, 1) }]]);
  const after = new Map([[suite, { [unsteady]: values(2, 2), [frozen]: values(2, 1) }]]);
  const otherLane = lane === 'local' ? 'controller-dials' : 'local';
  const excluded = { suite, test: unsteady, reason: 'Synthetic original trace varies.' };
  const goldenDir = join(root, 'rust/parity/suite-traces', lane);
  try {
    await writeTraces(goldenDir, before);
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), JSON.stringify([
      { ...excluded, lane, path: '$.broadcasts' },
      { suite, lane, test: frozen, path: '$.broadcasts.omitted', reason: 'Only this path varies.' },
    ]));
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    expect(await readTraceExclusions(root, otherLane)).toEqual([]);
    await expect(loadSuiteTraces(root, lane)).rejects.toThrow('Unstable original trace still has a golden');
    const declarations = broadcastExclusions(await readTraceExclusions(root, lane));
    const { golden, problems, noise } = mergeTraces([before, after], declarations);
    expect(problems).toEqual([]);
    expect(noise).toEqual([]);
    expect(golden.get(suite)).toEqual({ [frozen]: { broadcasts: { kept: 1 } } });
    await writeTraces(goldenDir, golden);
    const fixtures = await loadSuiteTraces(root, lane);
    expect(hasSuiteTrace(fixtures, suite)).toBe(true);
    for (const role of ['original', 'rust'] as const) {
      const result = compareSuiteTrace(suite, fixtures!, after, role);
      expect(result).toEqual({
        total: 1, problems: [], excludedBroadcasts: 0, excludedTests: 0, excludedPaths: 1,
        unstableOriginal: [excluded],
      });
      expect(trackTraceRegressions(result, suite, fixtures!, role).open).toEqual([]);
    }
    const changed = new Map([[suite, { [frozen]: values(2, 2) }]]);
    expect(compareSuiteTrace(suite, fixtures!, changed, 'rust').problems[0]?.difference.path).toBe('$.broadcasts.kept');
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), JSON.stringify([{ ...excluded, path: '$.broadcasts' }]));
    await expect(readTraceExclusions(root, lane)).rejects.toThrow('requires an explicit lane');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('broadcast-only traces check cross-type lifecycle order without retaining HTTP bodies', () => {
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const testName = 'lifecycle';
  const row = (order: number, type: string): TraceRecord => ({
    order, test: testName, stream: 'broadcasts', group: JSON.stringify(['{{chatId1}}', type]), value: { type },
  });
  const trace = (records: TraceRecord[]) => new Map([[suite, groupTrace([
    { order: 0, test: testName, stream: 'http', value: 'synthetic HTTP body' }, ...records,
  ], true)]]);
  const original = trace([row(1, 'chat-messages'), row(2, 'agent-run-finished')]);
  const reversed = trace([row(2, 'chat-messages'), row(1, 'agent-run-finished')]);
  expect(original.get(suite)?.[testName]).not.toHaveProperty('http');
  const { golden, problems } = mergeTraces([original, original]);
  expect(problems).toEqual([]);
  const fixtures = { goldens: golden, known: [], exclusions: [] };
  const mismatch = compareSuiteTrace(suite, fixtures, reversed, 'rust');
  const { difference } = mismatch.problems[0]!;
  expect(difference.path).toContain('broadcastOrder');
  expect(traceContext(original.get(suite)?.[testName], difference.path)).toContain('* 0: {"type":"chat-messages"}');
  expect(traceContext(reversed.get(suite)?.[testName], difference.path)).toContain('* 0: {"type":"agent-run-finished"}');

  const tracked = { ...fixtures, regressions: [{ suite, test: testName, path: difference.path, expected: difference.expected, actual: difference.actual }] };
  expect(trackTraceRegressions(mismatch, suite, tracked, 'rust').open).toHaveLength(1);
  expect(trackTraceRegressions(mismatch, suite, tracked, 'original').unexpected).toHaveLength(1);
  const changed = compareSuiteTrace(suite, fixtures, trace([row(1, 'chat-messages')]), 'rust');
  expect(trackTraceRegressions(changed, suite, tracked, 'rust').unexpected).toEqual([]);
  expect(trackTraceRegressions(changed, suite, tracked, 'rust').moved).toHaveLength(1);
  const fixed = compareSuiteTrace(suite, fixtures, original, 'rust');
  expect(trackTraceRegressions(fixed, suite, tracked, 'rust').stale).toHaveLength(1);
  const intermittent = { ...fixtures, regressions: tracked.regressions.map(entry => ({ ...entry, intermittent: true })) };
  expect(trackTraceRegressions(fixed, suite, intermittent, 'rust').stale).toEqual([]);
  expect(trackTraceRegressions(fixed, suite, intermittent, 'rust').intermittentMatches).toHaveLength(1);
});

test('keeps each socket order while ignoring their relative arrival order', () => {
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const trace = (entries: Array<[socket: number, type: string]>) => new Map([[suite, groupTrace(entries.map(([socket, type], order) => ({
    test: 'two observers', stream: 'broadcasts', group: JSON.stringify(['chat', type]), socket, order, value: { type },
  })), true)]]);
  const row = 'chat-messages';
  const end = 'agent-run-finished';
  const original = trace([[1, row], [1, end], [2, row], [2, end]]);
  const interleaved = trace([[2, row], [1, row], [2, end], [1, end]]);
  const reversed = trace([[1, row], [2, end], [2, row], [1, end]]);
  const fixtures = { goldens: original, known: [], exclusions: [] };
  expect(compareSuiteTrace(suite, fixtures, interleaved, 'rust').problems).toEqual([]);
  expect(compareSuiteTrace(suite, fixtures, reversed, 'rust').problems[0]?.difference.path).toContain('broadcastOrder["2"]');
});

test('opts into interleaving across chats, global broadcasts, and correlated replies on each socket', () => {
  const suite = 'integration-tests/tests/server/synthetic.test.ts';
  const testName = 'receive order';
  const trace = (records: Omit<TraceRecord, 'test' | 'order'>[]) => new Map([[suite, groupTrace(
    records.map((record, order) => ({ ...record, order, test: testName })).reverse(), true,
  )]]);
  const broadcast = (chat: string | null, type: string, fields = {}): Omit<TraceRecord, 'test' | 'order'> => ({
    socket: 1, stream: 'broadcasts', group: JSON.stringify([chat, type]), value: { type, ...fields },
  });
  const running = broadcast('first', 'chat-processing-updated', { phase: 'running' });
  const idle = broadcast('first', 'chat-processing-updated', { phase: null });
  const activity = broadcast('first', 'chat-activity-updated', { activityStatus: 'working' });
  const created = broadcast('second', 'chat-session-created');
  const settings = broadcast(null, 'settings-changed');
  const reply: Omit<TraceRecord, 'test' | 'order'> = {
    socket: 1, stream: 'replies', value: { type: 'chat-subscribed', chatId: 'first' },
  };
  const socketTwo = { ...reply, socket: 2 };
  const original = trace([running, activity, socketTwo, created, settings, reply, idle]);
  expect(original.get(suite)?.[testName]).toMatchObject({ receiveOrder: {
    1: [
      ['first', 'chat-processing-updated', 'running'], ['first', 'chat-activity-updated', 'working'],
      ['second', 'chat-session-created'], [null, 'settings-changed'],
      ['first', 'chat-subscribed'], ['first', 'chat-processing-updated', null],
    ],
    2: [['first', 'chat-subscribed']],
  } });
  const fixtures = { goldens: original, known: [], exclusions: [] };
  expect(compareSuiteTrace(suite, fixtures, trace([socketTwo, running, activity, created, settings, reply, idle]), 'rust').problems)
    .toEqual([]);
  const legacy = mergeTraces([original, original]).golden;
  for (const changed of [
    trace([running, activity, socketTwo, settings, created, reply, idle]),
    trace([running, activity, socketTwo, created, reply, settings, idle]),
    trace([running, activity, socketTwo, created, settings, idle]),
  ]) {
    expect(compareSuiteTrace(suite, { ...fixtures, goldens: legacy }, changed, 'rust').problems).toEqual([]);
    expect(compareSuiteTrace(suite, fixtures, changed, 'rust').problems[0]?.difference.path).toContain('receiveOrder["1"]');
  }
  expect(compareSuiteTrace(suite, fixtures, legacy, 'rust').problems[0]?.difference)
    .toMatchObject({ path: '$.receiveOrder', kind: 'missing' });
});

test('a named replay accepts the suite known differences and reports stale ones', () => {
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const testName = 'lifecycle';
  const path = '$.broadcastOrder["{{chatId1}}"][0].type';
  const trace = (first: string) => new Map([[suite, {
    [testName]: { broadcasts: {}, broadcastOrder: { '{{chatId1}}': [{ type: first }, { type: 'agent-run-finished' }] } },
  }]]);
  const golden = trace('chat-messages');
  const native = trace('chat-processing-updated');
  const known = parseKnownDifferences([{ suite, case: testName, path, result: 'chat-processing-updated', reason: 'Synthetic known difference.' }]);
  const fixtures = { goldens: golden, known, exclusions: [] };
  const original = golden.get(suite)![testName]!;
  const candidate = native.get(suite)![testName]!;
  expect(compareNamedTrace({ ...fixtures, known: [] }, suite, testName, original, candidate)?.difference.path).toBe(path);
  expect(compareNamedTrace(fixtures, suite, testName, original, candidate)).toBeUndefined();
  expect(compareNamedTrace(fixtures, suite, testName, original, candidate, 'original')?.difference.path).toBe(path);
  expect(compareNamedTrace(fixtures, suite, testName, original, original)?.difference.actual).toBe('matches the original recording');
});

test('a named replay does not require unselected known cases in the same suite', () => {
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const selected = 'selected lifecycle';
  const unselected = 'another lifecycle';
  const original = { broadcasts: { phase: 'running' } };
  const known = parseKnownDifferences([{
    suite, case: unselected, path: '$.broadcasts.phase', result: 'idle', reason: 'Synthetic known difference.',
  }]);
  const fixtures = { goldens: new Map([[suite, { [selected]: original, [unselected]: original }]]), known, exclusions: [] };
  expect(compareNamedTrace(fixtures, suite, selected, original, original)).toBeUndefined();

  const onlySelected = new Map([[suite, { [selected]: original }]]);
  const full = compareSuiteTrace(suite, { ...fixtures, goldens: onlySelected }, onlySelected, 'rust');
  expect(full.problems.map(({ test, difference }) => [test, difference.actual])).toEqual([[unselected, '(case no longer recorded)']]);
});
