import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseKnownDifferences } from '../known-differences.js';
import { compareNamedTrace, compareSuiteTrace, hasSuiteTrace, loadSuiteTraces, originalOnlyTraceTitles, traceContext, trackTraceRegressions } from '../suite-trace-check.js';
import type { TraceRecord } from '../trace-sink.js';
import { broadcastExclusions, readTraceExclusions, traceGroup } from '../trace-unstable.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareTraces, groupTrace, mergeTraces, readTraces, recordStrictTraces, writeTraces, type Traces } from '../traces.js';
import { isObject } from '../wildcard.js';

test('loads lane goldens and detects omitted or reordered browser broadcasts', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-suite-trace-check-'));
  const suite = 'integration-tests/tests/server/scenario.test.ts';
  const group = '["{{chatId1}}","chat-messages"]';
  const sample = (ordinals: number[]) => new Map([[suite, {
    'synthetic test': { http: [], replies: [], broadcasts: { [group]: ordinals.map(ordinal => ({ ordinal })) } },
  }]]);
  try {
    await writeTraces(join(root, 'server/parity/suite-traces/local'), sample([1, 2]));
    await writeTraces(join(root, 'server/parity/suite-traces/controller-dials'), sample([1, 3]));
    await writeTraces(join(root, 'server/parity/suite-traces/worker-dials'), sample([1, 4]));
    await writeFile(join(root, 'server/parity/known-differences.json'), '[]');
    const localExclusion = { suite, chat: null, type: 'local-only-frame', reason: 'Synthetic Local race.' };
    const remoteExclusion = { suite, chat: null, type: 'other-frame', reason: 'Synthetic controller-dials race.' };
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([
      localExclusion, { ...remoteExclusion, lane: 'controller-dials' },
    ]));
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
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

test('a suite approval is neither required nor applied outside its declared lanes', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-suite-known-lanes-'));
  const suite = 'integration-tests/tests/server/known-lanes.test.ts';
  const local = 'keeps notes (local)';
  const remote = 'keeps notes (remote)';
  const trace = (label: string, status: string) => ({ broadcasts: { notes: [label, status] } });
  const original: Traces = new Map([[suite, { [local]: trace('notes', 'original') }]]);
  const native: Traces = new Map([[suite, { [local]: trace('notes', 'native') }]]);
  const path = '$.broadcasts.notes[1]';
  const approval = { suite, path, result: 'native', reason: 'Fixture difference', lanes: ['controller-dials'] };
  try {
    await writeTraces(join(root, 'server/parity/suite-traces/local'), original);
    const dialGolden: Traces = new Map([[suite, { ...original.get(suite), [remote]: trace('notes', 'original') }]]);
    const dialNative: Traces = new Map([[suite, { ...native.get(suite), [remote]: trace('notes', 'native') }]]);
    await writeTraces(join(root, 'server/parity/suite-traces/controller-dials'), dialGolden);
    await writeFile(join(root, 'server/parity/known-differences.json'), JSON.stringify([
      { ...approval, case: local }, { ...approval, case: remote },
    ]));
    await writeFile(join(root, 'server/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    const localFixtures = (await loadSuiteTraces(root, 'local'))!;
    expect(compareSuiteTrace(suite, localFixtures, original, 'rust').problems).toEqual([]);
    expect(compareSuiteTrace(suite, localFixtures, native, 'rust').problems).toMatchObject([
      { test: local, difference: { path, actual: '"native"' } },
    ]);
    const dialFixtures = (await loadSuiteTraces(root, 'controller-dials'))!;
    expect(compareSuiteTrace(suite, dialFixtures, dialNative, 'rust').problems).toEqual([]);
    expect(compareSuiteTrace(suite, dialFixtures, dialNative, 'original').problems).toHaveLength(2);
    expect(compareSuiteTrace(suite, { ...dialFixtures, goldens: original }, native, 'rust').problems).toMatchObject([
      { test: remote, difference: { path, actual: '(case no longer recorded)' } },
    ]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('a pathless exclusion cannot hide a strict golden on any lane it covers', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-excluded-strict-golden-'));
  const suite = 'integration-tests/tests/server/test-level-exclusion.test.ts';
  const stamp = { projection: PROJECTION_VERSION, chatOrder: {}, broadcasts: {} };
  const expected: Traces = new Map([[suite, { 'excluded title': stamp, other: stamp }]]);
  const declaration = { suite, test: 'excluded title', reason: 'Synthetic original variation.' };
  const directory = join(root, 'server/parity/suite-traces/worker-dials');
  try {
    await writeTraces(directory, expected);
    const registry = join(root, 'server/parity/trace-unstable.json');
    await writeFile(registry, JSON.stringify([declaration]));
    for (const lane of ['local', 'controller-dials', 'worker-dials'] as const) {
      const exclusions = broadcastExclusions(await readTraceExclusions(root, lane));
      await expect(readTraces(directory, 'json', exclusions)).rejects.toThrow(`${suite} > excluded title`);
      expect(() => compareTraces(expected, expected, [], exclusions)).toThrow('Strict goldens have test-level exclusions');
      expect(recordStrictTraces([expected, expected], exclusions).golden.get(suite)).not.toHaveProperty('excluded title');
    }
    await writeFile(registry, JSON.stringify([{ ...declaration, lane: 'local' }]));
    expect(await readTraces(directory, 'json', await readTraceExclusions(root, 'worker-dials'))).toEqual(expected);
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
  const goldenDir = join(root, 'server/parity/suite-traces', lane);
  try {
    await writeTraces(goldenDir, before);
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([
      { ...excluded, lane, path: '$.broadcasts' },
      { suite, lane, test: frozen, path: '$.broadcasts.omitted', reason: 'Only this path varies.' },
    ]));
    await writeFile(join(root, 'server/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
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
        unstableOriginal: [excluded], notCompared: [], receiveOrder: [], freeFrameCounts: [], republications: [], acceptedRebuildProgress: [], stale: [],
      });
      expect(trackTraceRegressions(result, suite, fixtures!, role).open).toEqual([]);
    }
    const changed = new Map([[suite, { [frozen]: values(2, 2) }]]);
    expect(compareSuiteTrace(suite, fixtures!, changed, 'rust').problems[0]?.difference.path).toBe('$.broadcasts.kept');
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([{ ...excluded, path: '$.broadcasts' }]));
    await expect(readTraceExclusions(root, lane)).rejects.toThrow('requires an explicit lane');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('checks original-only goldens on the original without counting a native match or regression', () => {
  const file = 'tests/server/scenario.test.ts';
  const suite = `integration-tests/${file}`;
  const title = 'faults > holds recovery';
  const counterpart = 'rust/native-faults.rs';
  const declarations = [{ file, classname: 'faults', name: 'holds recovery', reason: 'Bun preload', nativeCounterpart: counterpart }];
  const full = { projection: PROJECTION_VERSION, chatOrder: {}, broadcasts: { group: [{ complete: true }] } };
  const truncated = { ...full, broadcasts: {} };
  const trace = (value?: typeof full | typeof truncated): Traces => new Map([[suite, {
    ...(value ? { [title]: value } : {}), shared: full,
  }]]);
  const fixtures = {
    goldens: trace(full),
    exclusions: [],
    known: parseKnownDifferences([{ suite, case: title, path: '$.broadcasts.group', result: [], reason: 'Former native difference.' }]),
    regressions: [{ suite, test: title, path: '$.broadcasts.group', expected: 'before', actual: 'after' }],
  };
  expect(compareSuiteTrace(suite, fixtures, trace(full), 'original', declarations))
    .toMatchObject({ total: 2, notCompared: [], problems: [] });
  for (const actual of [trace(), trace(truncated)]) {
    expect(compareSuiteTrace(suite, fixtures, actual, 'original', declarations).problems.map(problem => problem.test))
      .toEqual([title]);
  }
  for (const actual of [trace(), trace(truncated), trace(full)]) {
    const compared = compareSuiteTrace(suite, fixtures, actual, 'rust', declarations);
    expect(compared).toMatchObject({ total: 1, notCompared: [{ test: title, nativeCounterpart: counterpart }], problems: [] });
    expect(trackTraceRegressions(compared, suite, fixtures, 'rust'))
      .toMatchObject({ stale: [], open: [], unexpected: [] });
  }
  expect(compareSuiteTrace(suite, fixtures, new Map(), 'rust', declarations).problems.map(problem => problem.test))
    .toEqual(['shared']);
});

test('requires original-only parameterized trace names to fit the declared occurrence count', () => {
  const declarations = [{ file: 'tests/server/scenario.test.ts', classname: 'faults', name: 'holds %s checkpoint',
    occurrences: 2, reason: 'Bun preload', nativeCounterpart: 'rust/native-faults.rs' }];
  const titles = ['faults > holds 4 checkpoint', 'faults > holds 5 checkpoint', 'unrelated > holds 5 checkpoint'];
  expect([...originalOnlyTraceTitles(titles, declarations).keys()]).toEqual(titles.slice(0, 2));
  expect(() => originalOnlyTraceTitles([...titles, 'faults > holds 6 checkpoint'], declarations)).toThrow('Ambiguous original-only');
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

test('strict receive order shares group exclusions with both broadcast streams', () => {
  const suite = 'integration-tests/tests/server/synthetic.test.ts';
  const testName = 'receives broadcasts';
  const record = (chat: string | null, type: string, socket = 1): Omit<TraceRecord, 'test' | 'order'> => ({
    stream: 'broadcasts', group: traceGroup(chat, type), socket, value: { type, chatId: chat },
  });
  const payload = record('chat', 'chat-messages');
  const settings = record(null, 'settings-changed');
  const refresh = record(null, 'chat-list-refresh-requested');
  const processing = record('chat', 'chat-processing-updated');
  const trace = (...records: Omit<TraceRecord, 'test' | 'order'>[]) => groupTrace(
    records.map((entry, order) => ({ ...entry, order, test: testName })), true,
  );
  const original = trace(payload, refresh, processing, settings, { ...refresh, socket: 2 })[testName];
  if (!isObject(original)) throw new Error('No projected trace');
  const fixtures = {
    goldens: new Map([[suite, { [testName]: {
      ...original, unstableBroadcasts: [{ group: processing.group! }],
    } }]]),
    known: [],
    exclusions: [{ suite, chat: null, type: 'chat-list-refresh-requested', reason: 'Timer versus attach.' }],
  };
  const candidate = new Map([[suite, trace(payload, settings)]]);
  expect(compareSuiteTrace(suite, fixtures, candidate, 'original'))
    .toMatchObject({ total: 1, excludedBroadcasts: 2, problems: [] });
  const reordered = new Map([[suite, trace(settings, payload)]]);
  expect(compareSuiteTrace(suite, fixtures, reordered, 'original')).toMatchObject({
    problems: [], receiveOrder: [{ kind: 'accepted interleaving', difference: { path: expect.stringContaining('$.receiveOrder') } }],
  });
});

test('loads exclusions and exact known differences for receive-order paths', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-receive-order-exclusions-'));
  const suite = 'integration-tests/tests/server/synthetic.test.ts';
  const testName = 'compares socket order';
  const omitted = '$.receiveOrder["1"][0][2]';
  const approved = '$.receiveOrder["1"][1][2]';
  const sample = (first: string, second: string): Traces => new Map([[suite, { [testName]: {
    projection: PROJECTION_VERSION, broadcasts: {},
    receiveOrder: { 1: [['chat', 'chat-processing-updated', first], ['chat', 'chat-activity-updated', second]] },
  } }]]);
  try {
    await writeTraces(join(root, 'server/parity/suite-traces/local'), sample('running', 'complete'));
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([
      { suite, test: testName, path: omitted, reason: 'The first phase varies on the original.' },
    ]));
    await writeFile(join(root, 'server/parity/known-differences.json'), JSON.stringify([
      { suite, case: testName, path: approved, result: 'working', reason: 'Exact known native status.' },
    ]));
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    const fixtures = await loadSuiteTraces(root, 'local');
    expect(fixtures?.exclusions.map(entry => 'path' in entry && entry.path)).toEqual([omitted]);
    expect(fixtures?.known.map(entry => entry.path)).toEqual([approved]);
    expect(compareSuiteTrace(suite, fixtures!, sample('different', 'complete'), 'original').problems).toEqual([]);
    const changed = sample('different', 'working');
    expect(compareSuiteTrace(suite, fixtures!, changed, 'original').receiveOrder[0]?.difference.path).toBe(approved);
    expect(compareSuiteTrace(suite, fixtures!, changed, 'rust')).toMatchObject({ problems: [], receiveOrder: [] });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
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
  expect(compareSuiteTrace(suite, fixtures, reversed, 'rust').problems[0]?.difference.path).toContain('chatOrder.turnRows["2"]');
});

test('reports cross-chat and global reordering without accepting a missing reply', () => {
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
  ]) {
    expect(compareSuiteTrace(suite, { ...fixtures, goldens: legacy }, changed, 'rust')).toMatchObject({ problems: [], receiveOrder: [] });
    expect(compareSuiteTrace(suite, fixtures, changed, 'rust')).toMatchObject({ problems: [], receiveOrder: [{
      kind: 'accepted interleaving', difference: { path: expect.stringContaining('receiveOrder["1"]') },
    }] });
  }
  const missingReply = trace([running, activity, socketTwo, created, settings, idle]);
  expect(compareSuiteTrace(suite, fixtures, missingReply, 'rust')).toMatchObject({
    problems: [{ difference: { path: expect.stringContaining('$.replyPayloads') } }],
    receiveOrder: [{ kind: 'contract also differs' }],
  });
  expect(compareSuiteTrace(suite, fixtures, legacy, 'rust').problems[0]?.difference)
    .toMatchObject({ path: '$.chatOrder', kind: 'missing' });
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
  expect(compareNamedTrace({ ...fixtures, known: [] }, suite, testName, original, candidate).problems[0]?.difference.path).toBe(path);
  expect(compareNamedTrace(fixtures, suite, testName, original, candidate).problems).toEqual([]);
  expect(compareNamedTrace(fixtures, suite, testName, original, candidate, 'original').problems[0]?.difference.path).toBe(path);
  expect(compareNamedTrace(fixtures, suite, testName, original, original).problems[0]?.difference.actual).toBe('matches the original recording');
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
  expect(compareNamedTrace(fixtures, suite, selected, original, original).problems).toEqual([]);

  const onlySelected = new Map([[suite, { [selected]: original }]]);
  const full = compareSuiteTrace(suite, { ...fixtures, goldens: onlySelected }, onlySelected, 'rust');
  expect(full.problems.map(({ test, difference }) => [test, difference.actual])).toEqual([[unselected, '(case no longer recorded)']]);
});
