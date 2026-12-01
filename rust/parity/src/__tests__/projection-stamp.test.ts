import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { PIN } from '../bun-version.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareSuiteTrace, loadSuiteTraces, trackTraceRegressions } from '../suite-trace-check.js';
import { laneBackends, parseLane } from '../suite-lanes.js';
import { suitesCli } from '../suites-cli.js';
import { retainedOriginalSample, tracesCli } from '../traces-cli.js';
import { RAW_TRACES_VARIABLE, compareTraces, groupTrace, mergeTraces, readTraces, recordStrictTraces, retainRawCapture, strictGolden, writeTraces,
  type Traces } from '../traces.js';
import type { TraceRecord } from '../trace-sink.js';
import { isObject, type Json } from '../wildcard.js';

const suite = 'integration-tests/tests/server/projection-stamp.test.ts';
const title = 'one turn';
const chat = '{{chatId1}}';
const created = { type: 'chat-session-created', chatId: chat };
const rows = { type: 'chat-messages', chatId: chat, turnId: '{{turn1}}', firstOrdinal: 1, lastOrdinal: 1, messages: [] };
const end = { type: 'agent-run-finished', chatId: chat, turnId: '{{turn1}}' };
const capture = (...values: Json[]): Traces => new Map([[suite, groupTrace(values.map((value, order) => ({
  test: title, order, stream: 'broadcasts', socket: 1, group: JSON.stringify([chat, (value as { type: string }).type]), value,
}) as TraceRecord), true)]]);
const traceOf = (traces: Traces): Record<string, Json> => {
  const trace = traces.get(suite)?.[title];
  if (!isObject(trace)) throw new Error('missing capture');
  return trace;
};

for (const lane of Object.keys(laneBackends).map(parseLane)) {
  test(`the committed ${lane} golden inventory respects the trace exclusions`, async () => {
    const root = resolve(import.meta.dir, '../../../..');
    const traces = await loadSuiteTraces(root, lane);
    expect(traces?.goldens.size).toBeGreaterThan(0);
    for (const [suite, tests] of traces!.goldens) for (const [title, trace] of Object.entries(tests)) {
      if (isObject(trace) && trace.projection === PROJECTION_VERSION) {
        expect(trace.unstableBroadcasts, `${suite} > ${title}`).toBeUndefined();
      }
    }
  });
}

test('the projection stamps its traces, and only a strict golden carries the stamp', async () => {
  const sample = capture(rows, end);
  expect(traceOf(sample)).toMatchObject({ projection: PROJECTION_VERSION });
  const legacy = mergeTraces([sample, capture(rows, end)]).golden;
  expect(traceOf(legacy)).not.toHaveProperty('projection');
  expect(traceOf(legacy)).not.toHaveProperty('chatOrder');
  const recorded = strictGolden([sample, capture(rows, end)], legacy);
  expect(recorded.unstable).toEqual([]);
  expect(recorded.golden.get(suite)?.[title]).toMatchObject({
    projection: PROJECTION_VERSION, chatOrder: traceOf(sample).chatOrder, receiveOrder: traceOf(sample).receiveOrder,
  });
  // The original's own order differs between samples, so the title keeps only the legacy streams.
  const unstable = strictGolden([sample, capture(rows)], legacy);
  expect(unstable.unstable.map(entry => entry.test)).toEqual([title]);
  expect(traceOf(unstable.golden)).not.toHaveProperty('projection');
  const directory = await mkdtemp(join(tmpdir(), 'garcon-projection-stamp-'));
  try {
    await writeTraces(directory, recorded.golden);
    expect(traceOf(await readTraces(directory, 'json'))).toMatchObject({ projection: PROJECTION_VERSION });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('refuses to load a stamped golden with an omitted broadcast group', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'garcon-stamped-hole-'));
  try {
    const trace = capture(rows, end);
    traceOf(trace).unstableBroadcasts = [{ group: JSON.stringify([null, 'executors-changed']) }];
    await writeTraces(directory, trace);
    await expect(readTraces(directory, 'json')).rejects.toThrow('Strict golden omits unstable broadcast groups');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('projection 3 retains the projection 2 tracks without either added notice kind', () => {
  const messages = (ordinal: number, message: Json, turnId?: string) => ({
    type: 'chat-messages', chatId: chat, transcriptViewId: 'view',
    firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [{ ordinal, message }],
    ...(turnId ? { turnId } : {}),
  });
  const sample = capture(created, messages(1, { type: 'bash-tool-use' }, '{{turn1}}'),
    messages(2, { type: 'transcript-notice', detail: { type: 'inter-agent-message-outcome' } }),
    messages(3, { type: 'read-tool-use' }, '{{turn1}}'),
    messages(4, { type: 'transcript-notice', detail: { type: 'chat-id-discovery-failure' } }), end);
  const track = (events: Array<[string, Json?]>) => ({
    1: { [chat]: events.map(([type, detail]) => ({ type, chat, ...(detail === undefined ? {} : { detail }) })) },
  });
  const first: [string, Json] = ['chat-messages', ['view', 1, 1, [1]]];
  const second: [string, Json] = ['chat-messages', ['view', 2, 2, [2]]];
  const unlisted: [string, Json] = ['chat-messages', ['view', 3, 3, [3]]];
  const finished: [string, Json] = ['agent-run-finished', '{{turn1}}'];
  expect(traceOf(sample).chatOrder).toEqual({
    transcript: track([first, second, unlisted]),
    turnRows: track([first, second, finished]),
    viewMessages: track(Array.from({ length: 3 }, () => ['chat-messages', 'view'])),
    viewNotices: track([['chat-messages', ['view', [['fixed', 2]]]]]),
    processing: track([finished]),
    lifetime: track([['chat-session-created'], finished]),
  });
});

test('a strict golden wildcards a value the original varies between runs, but not a moved frame', () => {
  const titled = (name: string) => capture(created, { type: 'chat-title-updated', chatId: chat, title: name }, rows, end);
  const runs = [titled('GENERATED_TITLE_572d5b7f'), titled('GENERATED_TITLE_4979b8c8'), titled('GENERATED_TITLE_51afdafe')];
  const recorded = strictGolden(runs, mergeTraces(runs as [Traces, Traces, Traces]).golden);
  expect(recorded.unstable).toEqual([]);
  const golden = traceOf(recorded.golden);
  expect(recorded.noise).toContain(`${suite} > ${title} at $.chatOrder["chat-title-updated"]["1"]["{{chatId1}}"][0].detail`);
  expect(golden.chatOrder).toMatchObject({ 'chat-title-updated': { 1: { [chat]: [{ type: 'chat-title-updated', chat, detail: '[..base64url:24]' }] } } });
  expect(golden.broadcasts).toMatchObject({ [JSON.stringify([chat, 'chat-title-updated'])]: { 1: [{ title: '[..base64url:24]' }] } });
  expect(compareTraces(recorded.golden, titled('GENERATED_TITLE_544f7c18'))).toMatchObject({ total: 1, problems: [], stale: [] });
  expect(compareTraces(recorded.golden, titled('GENERATED_TITLE_short')).problems[0]?.difference.path)
    .toBe('$.chatOrder["chat-title-updated"]["1"]["{{chatId1}}"][0].detail');
  const renamed = [titled('First fixed title'), titled('Another fixed title')] as const;
  expect(strictGolden(renamed, mergeTraces([...renamed]).golden).unstable[0]?.difference.path)
    .toBe('$.chatOrder["chat-title-updated"]["1"]["{{chatId1}}"][0].detail');
  // The session creation and the run end trade places between runs, which the legacy order does not
  // record, so no one contract order is the original's.
  const moved = [capture(rows, created, end), capture(rows, end, created)];
  const unstable = strictGolden(moved, mergeTraces(moved as [Traces, Traces]).golden);
  expect(unstable.unstable.map(entry => entry.test)).toEqual([title]);
  expect(traceOf(unstable.golden)).not.toHaveProperty('chatOrder');
});

test('a re-publication count that differs between runs does not make a title unstable', () => {
  const activity = (status: string) => ({ type: 'chat-activity-updated', chatId: chat, activityStatus: status });
  const group = JSON.stringify([chat, 'chat-activity-updated']);
  const runs = [capture(created, activity('working'), activity('working'), activity('working'), rows, end),
    capture(created, activity('working'), activity('working'), rows, end), capture(created, activity('working'), rows, end)];
  const legacy = mergeTraces(runs as [Traces, Traces, Traces]);
  expect(legacy.unstableBroadcasts.map(entry => entry.difference.path)).toEqual([`$.broadcasts[${JSON.stringify(group)}]["1"].length`]);
  const recorded = strictGolden(runs, legacy.golden);
  expect(recorded.unstable).toEqual([]);
  expect(recordStrictTraces(runs as [Traces, Traces, Traces]).unstableBroadcasts).toEqual([]);
  const golden = traceOf(recorded.golden);
  expect(golden.chatOrder).toMatchObject({ 'chat-activity-updated': { 1: { [chat]: [{ type: 'chat-activity-updated', chat, detail: 'working' }] } } });
  expect(golden.broadcasts).toMatchObject({ [group]: { 1: [activity('working')] } });
  expect(golden).not.toHaveProperty('unstableBroadcasts');
  expect(compareTraces(recorded.golden, capture(created, activity('working'), activity('working'), rows, end)))
    .toMatchObject({ total: 1, problems: [], stale: [] });
  expect(compareTraces(recorded.golden, capture(created, activity('idle'), rows, end)).problems[0]?.difference.path)
    .toBe('$.chatOrder["chat-activity-updated"]["1"]["{{chatId1}}"][0].detail');
});

test('strict recording rejects reply shape, frame type, status and boolean variation', () => {
  const reply = { type: 'chat-page', status: 'ok', hasMore: true, firstOrdinal: 1 };
  const withReplies = (...frames: Json[]): Traces => {
    const sample = capture(created, rows, end);
    traceOf(sample).replyPayloads = { 1: { '{{request1}}': frames } };
    return sample;
  };
  const first = withReplies(reply);
  const variants: [Traces, string][] = [
    [withReplies(reply, reply), '.length'],
    [withReplies({ type: reply.type, status: reply.status, hasMore: true }), '.firstOrdinal'],
    [withReplies({ ...reply, type: 'client-request-error' }), '.type'],
    [withReplies({ ...reply, status: 'error' }), '.status'],
    [withReplies({ ...reply, hasMore: false }), '.hasMore'],
    [withReplies({ ...reply, firstOrdinal: '1' }), '.firstOrdinal'],
  ];
  for (const [next, suffix] of variants) {
    const recorded = strictGolden([first, next], mergeTraces([first, next]).golden);
    expect(recorded.unstable[0]?.difference.path).toBe(`$.replyPayloads["1"]["{{request1}}"]${suffix === '.length' ? '' : '[0]'}${suffix}`);
    expect(traceOf(recorded.golden)).not.toHaveProperty('projection');
  }
  const withTimestamp = (nextFireAt: number) => withReplies({ ...reply, nextFireAt });
  const samples = [withTimestamp(4), withTimestamp(7)] as const;
  const allowed = strictGolden(samples, mergeTraces([...samples]).golden);
  expect(allowed.unstable).toEqual([]);
  expect(allowed.noise).toEqual([`${suite} > ${title} at $.replyPayloads["1"]["{{request1}}"][0].nextFireAt`]);
});

test('strict recording never wildcards order-track coordinates and transitions', () => {
  const cases: [string, Json, Json][] = [
    ['processing', 'running', 'idle'],
    ['chat-activity-updated', 'working', 'idle'],
    ['transcript', ['{{view1}}', 1, 2, [1, 2]], ['{{view1}}', 1, 3, [1, 3]]],
    ['turnRows', ['{{view1}}', 1, 2, [1, 2]], ['{{view1}}', 1, 2, [1, 1]]],
    ['reload', ['running', 2], ['running', 3]],
    ['transient', ['{{server1}}', '{{view1}}', 1, 'upsert'], ['{{server1}}', '{{view1}}', 2, 'upsert']],
    ['transient', ['{{server1}}', '{{view1}}', 1, 'upsert'], ['{{server1}}', '{{view1}}', 1, 'remove']],
    ['terminalStatus', ['running', 'attached'], ['closed', 'attached']],
    ['transcript-search-status', 'rebuilding', 'idle'],
  ];
  for (const [track, left, right] of cases) {
    const sample = (detail: Json) => {
      const traces = capture(created, rows, end);
      traceOf(traces).chatOrder = { [track]: { 1: { [chat]: [{ type: 'frame', chat, detail }] } } };
      return traces;
    };
    const first = sample(left), second = sample(right);
    const recorded = strictGolden([first, second], mergeTraces([first, second]).golden);
    expect(recorded.unstable[0]?.difference.path).toStartWith('$.chatOrder');
    expect(recorded.unstable[0]?.difference.path).toContain('.detail');
  }
});

test('strict recording rejects literal broadcast differences even if the legacy merge rescued or wildcarded them', () => {
  for (const field of ['phase', 'activityStatus', 'outcome', 'intent', 'code', 'errorCode', 'reason', 'revision', 'version',
    'firstOrdinal', 'lastOrdinal', 'ordinal', 'transientRevision', 'rows', 'sequence', 'processStatus', 'attachmentStatus']) {
    const make = (value: string | number) => capture({ chatId: chat, type: 'example', [field]: value });
    const left = make(1), right = make(2);
    const recorded = strictGolden([left, right], mergeTraces([left, right]).golden);
    expect(recorded.unstable[0]?.difference.path).toEndWith('.' + field);
  }
  const sample = (revision: number, extra: boolean) => {
    const make = { chatId: chat, type: 'tickets-invalidated', revision };
    return extra ? capture(make, make) : capture(make);
  };
  const left = sample(1, true), right = sample(2, false);
  const recorded = strictGolden([left, right], mergeTraces([left, right]).golden);
  expect(recorded.unstable[0]?.difference.path).toEndWith('.revision');
  const withTime = (updatedAt: number, repeat: boolean) => {
    const frame = { chatId: chat, type: 'tickets-invalidated', revision: 1, updatedAt };
    return repeat ? capture(frame, frame) : capture(frame);
  };
  const varyingTime = [withTime(4, true), withTime(7, false)] as const;
  const allowed = strictGolden(varyingTime, mergeTraces([...varyingTime]).golden);
  expect(allowed.unstable).toEqual([]);
  expect(allowed.noise).toEqual([
    `${suite} > ${title} at $.broadcasts[${JSON.stringify(JSON.stringify([chat, 'tickets-invalidated']))}]["1"][0].updatedAt`,
  ]);
  const snapshots = (count: number) => capture(...Array.from({ length: count }, (_, index) => ({
    type: 'executors-changed', executors: [{ id: 'remote', availability: index === 0 ? 'ready' : 'reconnecting' }],
  })));
  const runs = [snapshots(1), snapshots(2)] as const;
  const shortened = recordStrictTraces([...runs]);
  expect(shortened.unstable).toHaveLength(1);
  expect(traceOf(shortened.golden)).not.toHaveProperty('projection');

  const ordered = (count: number) => capture(...Array.from({ length: count }, (_, index) => ({
    chatId: chat, type: 'custom-notice', position: index,
  })));
  const unresolved = recordStrictTraces([ordered(1), ordered(2)]);
  expect(unresolved.unstable[0]?.difference.path).toContain('custom-notice');
  expect(traceOf(unresolved.golden)).not.toHaveProperty('projection');
});

test('review invalidations coalesce per run without weakening another revisioned type', () => {
  const type = 'pull-request-reviews-invalidated';
  const group = JSON.stringify([null, type]);
  const before = [12, 13, 15, 16, 19, 19, 20, 21, 23];
  const after = [12, 13, 16, 19, 20, 21, 25];
  const sample = (revisions: number[], wrongPayload = false, frameType = type) => {
    const traces = capture();
    const frames = revisions.map((revision, index) => ({ type: frameType, revision,
      ...(wrongPayload && index === 1 ? { reason: 'wrong' } : {}) }));
    const records: TraceRecord[] = frames.map((value, order) => ({
      test: title, order, stream: 'broadcasts', socket: 1, group: JSON.stringify([null, frameType]), value,
    }));
    traces.set(suite, groupTrace(records, true));
    return traces;
  };
  const originals = [sample(before), sample(after)] as const;
  const rebuilt = strictGolden(originals, mergeTraces([...originals]).golden);
  expect(rebuilt.unstable).toEqual([]);
  expect(traceOf(rebuilt.golden)).not.toHaveProperty('unstableBroadcasts');
  expect(compareTraces(rebuilt.golden, sample(after))).toMatchObject({
    problems: [], freeFrameCounts: [{ group, socket: '1', expected: 8, actual: 7 }],
  });
  expect(compareTraces(rebuilt.golden, sample([12, 16, 13, 25])).problems[0]?.difference.path).toEndWith('[2].revision');
  expect(compareTraces(rebuilt.golden, sample(after, true)).problems[0]?.difference.path).toEndWith('[1].reason');
  expect(compareTraces(sample(before, false, 'tickets-invalidated'), sample(after, false, 'tickets-invalidated')).problems)
    .toHaveLength(1);
});

test('a full review trace checks its own final GET and catches a dropped final publication', () => {
  const type = 'pull-request-reviews-invalidated';
  const group = JSON.stringify([null, type]);
  const sample = (revisions: number[], final: number): Traces => new Map([[suite, {
    [title]: {
      http: [{ request: { method: 'GET', path: '/api/v1/pull-request-reviews' }, status: 200,
        body: { kind: 'json', value: { revision: final, inbox: [] } } }],
      replies: [], broadcasts: { [group]: revisions.map(revision => ({ type, revision })) },
    },
  }]]);
  const original = sample([12, 13, 15, 16, 19, 19, 20, 21, 23], 23);
  expect(compareTraces(original, sample([12, 13, 16, 19, 20, 21, 25], 25)).problems).toEqual([]);
  const stale = compareTraces(original, sample([12, 13, 16, 19, 20, 21], 25)).problems[0]?.difference;
  expect(stale).toMatchObject({ expected: 'final GET revision 25', actual: '21' });
});

test('learns a varying UUID inside literal text and checks its identity across frames and replies', () => {
  const uuid = (n: number) => `70f94080-2c13-4eb9-922e-${String(n).padStart(12, '0')}`;
  const fixed = uuid(99);
  const sample = (first: string, second = first, word = 'steer', stable = fixed) => {
    const captures = capture(
      { ...rows, messages: [{ ordinal: 1, message: { type: 'user', content: `Please ${word} with ${first}; keep ${stable}` } }] },
      { type: 'agent-run-failed', chatId: chat, error: `Failed to deliver ${second}.` },
    );
    traceOf(captures).replyPayloads = { 1: { request: [{ type: 'reconnect-state', content: `Queued ${second}` }] } };
    return captures;
  };
  const merged = recordStrictTraces([sample(uuid(1)), sample(uuid(2)), sample(uuid(3))]);
  expect(merged.unstable).toEqual([]);
  expect(merged.noise).toEqual([]);
  const golden = JSON.stringify(traceOf(merged.golden));
  expect(golden).toContain(`Please steer with {{token1}}; keep ${fixed}`);
  expect(golden).toContain('Failed to deliver {{token1}}.');
  expect(golden).toContain('Queued {{token1}}');
  expect(golden).not.toContain(uuid(1));
  expect(compareTraces(merged.golden, sample(uuid(4))).problems).toEqual([]);
  for (const invalid of [sample(uuid(4), uuid(5)), sample(uuid(4), uuid(4), 'stop'),
    sample(uuid(4), uuid(4), 'steer', uuid(100)), sample('{{token1}}')]) {
    expect(compareTraces(merged.golden, invalid).problems).toHaveLength(1);
  }
  const unstable = recordStrictTraces([sample(uuid(1)), sample(uuid(2), uuid(2), 'stop')]);
  expect(unstable.unstable).toHaveLength(1);
});

test('correlates image data by bytes without making its media type variable', () => {
  const data = (text: string, media = 'image/png') => `data:${media};base64,${Buffer.from(text).toString('base64')}`;
  const sample = (first: string, second = first) => capture(
    { ...rows, messages: [{ ordinal: 1, message: { type: 'user', images: [{ data: first }] } }] },
    { ...rows, firstOrdinal: 2, lastOrdinal: 2, messages: [{ ordinal: 2, message: { type: 'user', images: [{ data: second }] } }] },
  );
  const merged = recordStrictTraces([sample(data('first')), sample(data('second')), sample(data('third'))]);
  expect(merged.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(merged.golden))).toContain('data:image/png;base64,{{token1}}');
  expect(compareTraces(merged.golden, sample(data('fresh'))).problems).toEqual([]);
  expect(compareTraces(merged.golden, sample(data('fresh'), data('different'))).problems).toHaveLength(1);
  expect(compareTraces(merged.golden, sample(data('fresh', 'image/jpeg'))).problems).toHaveLength(1);
});

test('does not learn contract discriminants even when they look like tokens', () => {
  const sample = (code: string) => capture({ chatId: chat, type: 'example', code });
  const result = recordStrictTraces([sample('a87ac4f57befde34'), sample('4a8bfa7d37680b51')]);
  expect(result.unstable[0]?.difference.path).toEndWith('.code');
  expect(traceOf(result.golden)).not.toHaveProperty('tokenAnchors');
});

test('recognizes the complete session ID even when its base64 suffix starts with hex', () => {
  const sample = (id: string) => capture({ chatId: chat, type: 'agent-run-failed', error: `Session not found: ses_${id}` });
  const result = recordStrictTraces([sample('0123456789abcdefG123456789'), sample('aaaaaa0000000zXABCDE000000')]);
  expect(result.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(result.golden))).toContain('Session not found: ses_{{token1}}');
});

test('a golden recorded by an older projection is re-recorded instead of compared', async () => {
  const native = capture(rows, end);
  const unstamped = capture(rows, end);
  delete traceOf(unstamped).projection;
  const compared = compareTraces(unstamped, native);
  expect(compared).toMatchObject({ total: 0, problems: [], receiveOrder: [], stale: [{ suite, test: title, found: null }] });
  const older = capture(rows, end);
  traceOf(older).projection = PROJECTION_VERSION - 1;
  expect(compareTraces(older, native).stale).toEqual([{ suite, test: title, found: PROJECTION_VERSION - 1 }]);
  expect(compareTraces(native, native)).toMatchObject({ total: 1, problems: [], stale: [] });
  expect(compareTraces(mergeTraces([native, native]).golden, mergeTraces([native, native]).golden)).toMatchObject({ total: 1, stale: [] });

  // A listed divergence of a stale title waits for the re-recording instead of being judged.
  const root = await mkdtemp(join(tmpdir(), 'garcon-stale-golden-'));
  try {
    await mkdir(join(root, 'rust/parity/suite-traces/local', suite), { recursive: true });
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), JSON.stringify({ lanes: { local: [
      { suite, test: title, path: '$.chatOrder.lifetime', expected: 'a', actual: 'b' },
    ] } }));
    await writeTraces(join(root, 'rust/parity/suite-traces/local'), unstamped);
    const fixtures = (await loadSuiteTraces(root, 'local'))!;
    expect(fixtures.regressions).toHaveLength(1);
    const comparison = compareSuiteTrace(suite, fixtures, native, 'rust');
    expect(comparison.stale).toEqual([{ suite, test: title, found: null }]);
    expect(trackTraceRegressions(comparison, suite, fixtures, 'rust')).toMatchObject({
      open: [], moved: [], unexpected: [], accepted: [], unclassified: [], stale: [], intermittentMatches: [],
    });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('a raw capture is kept only when GARCON_PARITY_RAW_TRACES names a directory', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-raw-captures-'));
  const previous = process.env[RAW_TRACES_VARIABLE];
  try {
    const run = join(root, 'run');
    const trace = join(run, 'trace');
    await mkdir(join(trace, dirname(suite)), { recursive: true });
    await writeFile(join(trace, `${suite}.jsonl`), '{}\n');
    await writeFile(join(run, 'left.xml'), '<testsuite/>');
    const keep = (...names: Parameters<typeof retainRawCapture>) => retainRawCapture(...names);
    const launches = new Set(['controller:rust', 'worker:original']);
    const proof = { launches };
    delete process.env[RAW_TRACES_VARIABLE];
    expect(await keep('local', suite, ['rust', 'original', 'rust'], 'compare-left', trace, join(run, 'left.xml'), proof))
      .toBeUndefined();
    process.env[RAW_TRACES_VARIABLE] = join(root, 'kept');
    const mixed = await keep('local', suite, ['rust', 'original', 'rust'], 'compare-left', trace, join(run, 'left.xml'), proof);
    expect(mixed).toBe(join(root, 'kept', 'local', suite, 'rust-original-rust-compare-left'));
    expect(await readFile(join(mixed!, 'trace', `${suite}.jsonl`), 'utf8')).toBe('{}\n');
    expect(await readFile(join(mixed!, 'left.xml'), 'utf8')).toBe('<testsuite/>');
    expect(await keep('controller-dials', suite, ['original'], 'record-3', trace, join(run, 'left.xml'), proof))
      .toBe(join(root, 'kept', 'controller-dials', suite, 'original-record-3'));
    expect(JSON.parse(await readFile(join(mixed!, 'capture.json'), 'utf8'))).toEqual({ launches: [...launches] });
    expect(await Bun.file(join(root, 'run', 'trace', `${suite}.jsonl`)).exists()).toBe(true);
  } finally {
    if (previous === undefined) delete process.env[RAW_TRACES_VARIABLE];
    else process.env[RAW_TRACES_VARIABLE] = previous;
    await rm(root, { recursive: true, force: true });
  }
});

test('a remote rebuild requires proof, and a rejected rerun replaces stale raw files', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-remote-raw-'));
  const previous = process.env[RAW_TRACES_VARIABLE];
  try {
    process.env[RAW_TRACES_VARIABLE] = join(root, 'kept');
    const trace = join(root, 'trace'), junit = join(root, 'junit.xml');
    await mkdir(trace);
    await writeFile(join(trace, 'previous.jsonl'), 'old\n');
    await writeFile(junit, '<testsuites><testsuite><testcase name="one" /></testsuite></testsuites>');
    const save = (launches: string[], rejection?: string) => retainRawCapture('controller-dials', suite,
      ['original'], 'record-1', trace, junit, { launches: new Set(launches), rejection });
    const kept = (await save(['controller:original', 'worker:original']))!;
    expect(await retainedOriginalSample(kept, 'controller-dials')).toBe(join(kept, 'trace'));
    await rm(join(trace, 'previous.jsonl'));
    await save(['controller:original'], 'No original worker launch');
    expect(await Bun.file(join(kept, 'trace/previous.jsonl')).exists()).toBeFalse();
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('Rejected original capture');
    await rm(join(kept, 'capture.json'));
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('No original worker launch');
    await writeFile(join(kept, 'junit.xml.launches'), 'controller:original\nworker:original\n');
    expect(await retainedOriginalSample(kept, 'controller-dials')).toBe(join(kept, 'trace'));
  } finally {
    if (previous === undefined) delete process.env[RAW_TRACES_VARIABLE];
    else process.env[RAW_TRACES_VARIABLE] = previous;
    await rm(root, { recursive: true, force: true });
  }
});

test('the recorder writes a stamped strict golden and the runner lists a golden without the stamp', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-strict-recording-'));
  const out = join(root, 'rust/parity/suite-traces/local');
  const report = join(root, 'outcomes.md');
  const raw = join(root, 'raw');
  const previous = process.env[RAW_TRACES_VARIABLE];
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'rust/parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(root, suite), `
import { test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
test(${JSON.stringify(title)}, async () => {
  const trace = join(process.env.GARCON_TEST_TRACE_DIR!, ${JSON.stringify(suite + '.jsonl')});
  await mkdir(dirname(trace), { recursive: true });
  await writeFile(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:original\\n');
  const values = ${JSON.stringify([created, rows, end])};
  await writeFile(trace, values.map((value, order) => JSON.stringify({
    test: ${JSON.stringify(title)}, order, stream: 'broadcasts', socket: 1, group: JSON.stringify([${JSON.stringify(chat)}, value.type]), value,
  })).join('\\n') + '\\n');
});`);
    process.env[RAW_TRACES_VARIABLE] = raw;
    expect(await tracesCli(['record', '--strict', '--runs', '3', '--suite', suite, '--out', out], root)).toBe(0);
    const recorded = await readFile(join(out, `${suite}.json`), 'utf8');
    const golden = JSON.parse(recorded);
    expect(golden[title]).toMatchObject({ projection: PROJECTION_VERSION, chatOrder: { lifetime: { 1: { [chat]: [
      { type: 'chat-session-created' }, { type: 'agent-run-finished' },
    ] } } } });
    expect(Object.keys(golden[title])).toEqual(['projection', 'broadcastOrder', 'broadcasts', 'chatOrder', 'receiveOrder', 'replyPayloads']);
    const suiteDir = join(raw, 'local', suite);
    for (const sample of ['original-record-1', 'original-record-2', 'original-record-3']) {
      expect(await Bun.file(join(suiteDir, sample, 'trace', `${suite}.jsonl`)).exists()).toBe(true);
    }
    expect((await Bun.file(join(suiteDir, 'original-record-2', '1.xml')).text())).toContain('<testsuite');

    const run = ['--lanes', 'local', '--require-traces', '--report', report,
      '--left', 'original,original,original', '--right', 'original,original,original', suite];
    expect(await suitesCli(run, root)).toBe(0);
    const matched = await readFile(report, 'utf8');
    expect(matched).not.toContain('TRACE STALE GOLDEN');
    expect(matched).toContain(`| local | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |`);
    expect(await Bun.file(join(suiteDir, 'original-compare-left', 'trace', `${suite}.jsonl`)).exists()).toBe(true);
    expect(await Bun.file(join(suiteDir, 'original-compare-right', 'right.xml')).exists()).toBe(true);

    delete golden[title].projection;
    await writeFile(join(out, `${suite}.json`), `${JSON.stringify(golden, null, 2)}\n`);
    expect(await suitesCli(run, root)).toBe(1);
    const outdated = await readFile(report, 'utf8');
    expect(outdated).toContain(`TRACE STALE GOLDEN local ${suite} :: ${title} (left): golden recorded with projection none, re-record with ${PROJECTION_VERSION}`);
    expect(outdated).not.toContain('TRACE DIFFERS');
    expect(outdated).toContain(`| local | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 2 |`);
    expect(await tracesCli(['replay', '--suite', suite, '--test', title], root)).toBe(1);

    await writeFile(join(root, suite), 'throw new Error("Offline recording launched the suite");\n');
    const offline = join(root, 'offline');
    const rebuild = ['record', '--strict', '--from-raw', raw, '--suite', suite, '--out', offline];
    expect(await tracesCli(rebuild, root)).toBe(1);
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(0);
    expect(await readFile(join(offline, `${suite}.json`), 'utf8')).toBe(recorded);
    const declaration = { suite, test: title, path: '$.broadcasts', reason: 'The original varies.' };
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), JSON.stringify([{ ...declaration, lane: 'worker-dials' }]));
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(0);
    expect(await readFile(join(offline, `${suite}.json`), 'utf8')).toBe(recorded);
    await writeFile(join(suiteDir, 'original-record-3', '2.xml'), '<testsuites>');
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(1);
    expect(await readFile(join(offline, `${suite}.json`), 'utf8')).toBe(recorded);
    await writeFile(join(suiteDir, 'original-record-3', '2.xml'), await readFile(join(suiteDir, 'original-record-2', '1.xml')));
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), JSON.stringify([{ ...declaration, lane: 'local' }]));
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(0);
    expect(await Bun.file(join(offline, `${suite}.json`)).exists()).toBe(false);
  } finally {
    if (previous === undefined) delete process.env[RAW_TRACES_VARIABLE];
    else process.env[RAW_TRACES_VARIABLE] = previous;
    await rm(root, { recursive: true, force: true });
  }
});
