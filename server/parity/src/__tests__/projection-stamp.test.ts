import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import legacyLaunchCohorts from '../../legacy-launch-cohorts.json';
import { PIN } from '../bun-version.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareSuiteTrace, loadSuiteTraces, trackTraceRegressions } from '../suite-trace-check.js';
import { laneBackends, parseLane } from '../suite-lanes.js';
import { suitesCli } from '../suites-cli.js';
import { matchLegacyLaunchCohorts, retainedOriginalCohort, retainedOriginalSample, tracesCli } from '../traces-cli.js';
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
    sample(uuid(4), uuid(4), 'steer', uuid(100)), sample(uuid(4).toUpperCase()), sample('{{token1}}')]) {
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
  const merged = recordStrictTraces([sample(data('first')), sample(data('other')), sample(data('third'))]);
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
  const sample = (id: string, joined = id) => capture({ chatId: chat, type: 'agent-run-failed',
    error: `Session not found: ses_${id}; retry_ses_${joined}_now` });
  const result = recordStrictTraces([sample('0123456789abcdefG123456789'), sample('aaaaaa0000000zXABCDE000000')]);
  expect(result.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(result.golden))).toContain('Session not found: ses_{{token1}}');
  expect(JSON.stringify(traceOf(result.golden))).toContain('retry_ses_{{token1}}_now');
  expect(compareTraces(result.golden, sample('0123456789abcdefG123456789', 'aaaaaa0000000zXABCDE000000')).problems).toHaveLength(1);
});

test('keeps literal fixture marker stems and does not mistake identifiers for base64', () => {
  const sample = (token: string) => capture({ ...rows, messages: [{ ordinal: 1, message: { type: 'user', content: token } }] });
  const recorded = recordStrictTraces([sample('RESTART_FIRST_PROMPT_12345678'), sample('RESTART_FIRST_PROMPT_abcdefab')]);
  expect(recorded.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(recorded.golden))).toContain('RESTART_FIRST_PROMPT_{{token1}}');
  for (const valid of ['RESTART_FIRST_PROMPT_deadbeef', 'RESTART_FIRST_PROMPT_87654321']) {
    expect(compareTraces(recorded.golden, sample(valid)).problems).toEqual([]);
  }
  for (const invalid of ['RESTART_FIRST_PROMPT_ABCDEFAB', 'RESTART_SECOND_REPLY_abcdefab']) {
    expect(compareTraces(recorded.golden, sample(invalid)).problems).toHaveLength(1);
  }
  for (const joiner of ['_', '-', '/']) {
    const nonToken = (part: string) => sample(['ordinary', 'snake12', 'or', part, 'identifier'].join(joiner));
    expect(recordStrictTraces([nonToken('kebab'), nonToken('dashed')]).unstable).toHaveLength(1);
  }
});

test('does not turn short padded words in free text into binary aliases', () => {
  const sample = (attr: string) => capture({ ...rows, messages: [{
    ordinal: 1, message: { type: 'user', content: `html ${attr}"x" ok` },
  }] });
  for (const [left, right] of [['src=', 'tag='], ['tag=', 'msg='], ['aQ==', 'ag==']] as const) {
    const recorded = recordStrictTraces([sample(left), sample(right)]);
    expect(recorded.unstable).toHaveLength(1);
    expect(traceOf(recorded.golden)).not.toHaveProperty('tokenAnchors');
  }
  const stable = recordStrictTraces([sample('src='), sample('src=')]);
  expect(stable.unstable).toEqual([]);
  expect(compareTraces(stable.golden, sample('msg=')).problems).toHaveLength(1);
});

test('anchors provider suffixes after order-free pairing and correlates the endpoint', () => {
  const settings = (version: number, hex: string, endpointHex = hex, label = 'named_compaction_provider', protocol = 'anthropic'): Json => {
    const ui: Record<string, Json> = version === 1 ? { enabled: true } : {
      apiProviderId: `${label}_${hex}`, modelEndpointId: `${label}_${endpointHex}_${protocol}`,
    };
    return { type: 'settings-changed', settings: { version, ui } };
  };
  const first = settings(1, 'unused');
  const sample = (hex: string) => capture(first, settings(2, hex));
  const recorded = recordStrictTraces([sample('a11bce'), capture(settings(2, 'fedaaa'), first)]);
  expect(recorded.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(recorded.golden))).toContain('named_compaction_provider_{{token1}}_anthropic');
  expect(JSON.stringify(traceOf(recorded.golden))).not.toContain('{{token2}}');
  expect(compareTraces(recorded.golden, capture(settings(2, '555555', '555555'), first)).problems).toEqual([]);
  for (const bad of [settings(2, '555555', '666666'), settings(2, '555555', '555555', 'another_compaction_provider'),
    settings(2, '555555', '555555', 'named_compaction_provider', 'openai')]) {
    expect(compareTraces(recorded.golden, capture(bad, first)).problems).toHaveLength(1);
  }
  const ambiguous = recordStrictTraces([capture(settings(2, 'aaaaaa'), settings(2, 'bbbbbb')),
    capture(settings(2, 'cccccc'), settings(2, 'dddddd'))]);
  expect(ambiguous.unstable).toHaveLength(1);
  expect(traceOf(ambiguous.golden)).not.toHaveProperty('tokenAnchors');
});

test('links deliberate case variants without accepting a different spelling or a base64 substring as hex', () => {
  const sample = (uuid: string, hex: string, bytes: string, repeat = uuid.toUpperCase()) => capture({ ...rows, messages: [{
    ordinal: 1, message: { type: 'user', content: `${uuid} then ${repeat}; RESTART_FIRST_PROMPT_${hex} then RESTART_FIRST_PROMPT_${hex.toUpperCase()}; ${bytes}` },
  }] });
  const a = '70f94080-2c13-4eb9-922e-4e4e03aa82b7', b = '70f94080-2c13-4eb9-922e-4e4e03aa82b8';
  const bytes = (hex: string) => `Qz9x${hex}zSg4Go3KgPxA`;
  const recorded = recordStrictTraces([sample(a, 'abcdefab', bytes('0123456789abcdef')), sample(b, 'aaaaabbb', bytes('fedcba9876543210'))]);
  expect(recorded.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(recorded.golden))).toContain('{{token1}} then {{token2}}; RESTART_FIRST_PROMPT_{{token3}} then RESTART_FIRST_PROMPT_{{token4}}; {{token5}}');
  expect(traceOf(recorded.golden).tokenAnchors).toMatchObject([
    { kind: 'uuid:36/lower' }, { kind: 'uuid:36/upper', sameCoreAs: 1 },
    { kind: 'hex:8/lower' }, { kind: 'hex:8/upper', sameCoreAs: 3 }, { kind: 'binary:32:0' },
  ]);
  expect(compareTraces(recorded.golden, sample(a, 'abcdefab', bytes('0123456789abcdef'))).problems).toEqual([]);
  expect(compareTraces(recorded.golden, sample(a.toUpperCase(), 'abcdefab', bytes('0123456789abcdef'))).problems).toHaveLength(1);
  expect(compareTraces(recorded.golden, sample(a, 'abcdefab', bytes('0123456789abcdef'), b)).problems).toHaveLength(1);
  expect(compareTraces(recorded.golden, sample(a, 'abcdefab', bytes('0123456789abcdef'), b.toUpperCase())).problems).toHaveLength(1);
});

test('a digit-only core can occupy both linked case aliases in recording and replay', () => {
  const sample = (core: string, upper = core.toUpperCase(), suffix = 'done') => capture({ ...rows, messages: [{
    ordinal: 1, message: { type: 'user', content: `RESTART_FIRST_PROMPT_${core} then RESTART_FIRST_REPLY_${upper} ${suffix}` },
  }] });
  const concrete = sample('abcdef12');
  const second = sample('aaaaabbb');
  const neutral = sample('12345678');
  for (const runs of [[concrete, second], [neutral, concrete], [concrete, neutral, second]] as const) {
    const [first, next, ...rest] = runs;
    const recorded = recordStrictTraces([first, next, ...rest]);
    expect(recorded.unstable).toEqual([]);
    expect(traceOf(recorded.golden).tokenAnchors).toMatchObject([
      { kind: 'hex:8/lower' }, { kind: 'hex:8/upper', sameCoreAs: 1 },
    ]);
    expect(compareTraces(recorded.golden, neutral).problems).toEqual([]);
    expect(compareTraces(recorded.golden, sample('87654321')).problems).toEqual([]);
    expect(compareTraces(recorded.golden, sample('12345678', '12345679')).problems).toHaveLength(1);
    expect(compareTraces(recorded.golden, sample('abcdef12', 'abcdef12')).problems).toHaveLength(1);
  }
  expect(recordStrictTraces([concrete, sample('12345678', '12345678', 'wrong')]).unstable).toHaveLength(1);
});

test('preserves path components around a temporary-directory nonce', () => {
  const sample = (suffix: string, repeat = suffix) => capture({ chatId: chat, type: 'agent-run-failed',
    error: `Could not read /tmp/garcon-fixture-${suffix}/input; retry hint_garcon-fixture-${repeat}_output` });
  const recorded = recordStrictTraces([sample('Aa0011'), sample('Zy5420')]);
  expect(recorded.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(recorded.golden))).toContain('/tmp/garcon-fixture-{{token1}}/input');
  expect(compareTraces(recorded.golden, sample('654321')).problems).toEqual([]);
  expect(compareTraces(recorded.golden, sample('654321', '123456')).problems).toHaveLength(1);
});

test('preserves the context of provider message IDs, Claude tasks, and scripted permission markers', () => {
  const sample = (nonce: string, tail: string, child: string, derivedChild = child) => capture(
    { chatId: chat, type: 'agent-run-failed',
      error: `Expected Message: msg_${tail}; agentId: ${child}; /tmp/tasks/${derivedChild}.output; SCRIPTED_OPENCODE_PERMISSION_start_${nonce}` },
    { ...rows, messages: [{ ordinal: 1, message: { type: 'user', content: child } }] },
  );
  const first = sample('0123456789abcdef0123456789abcdef', '0123456789abcdefG123456789', 'a0123456789abcdef');
  const second = sample('abcdef0123456789abcdef0123456789', 'aaaaaa0000000zXABCDE000000', 'aabcdef0123456789');
  const recorded = recordStrictTraces([first, second]);
  expect(recorded.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(recorded.golden))).toContain(
    'Expected Message: msg_{{token1}}; agentId: a{{token2}}; /tmp/tasks/a{{token2}}.output; SCRIPTED_OPENCODE_PERMISSION_start_{{token3}}');
  expect(JSON.stringify(traceOf(recorded.golden))).toContain('"content":"a{{token2}}"');
  expect(compareTraces(recorded.golden, sample('0123456789abcdef0123456789abcdef', '0123456789abcdefG123456789',
    'a9876543210fedcba')).problems).toEqual([]);
  expect(compareTraces(recorded.golden, sample('0123456789abcdef0123456789abcdef', '0123456789abcdefG123456789',
    'a0123456789abcdef', 'aabcdef0123456789')).problems).toHaveLength(1);
  expect(compareTraces(recorded.golden, sample('0123456789abcdef0123456789abcdef', '0123456789abcdefG123456789',
    'b0123456789abcdef')).problems).toHaveLength(1);
});

test('binds one base64 encoding across image data and text and distinguishes invalid padding', () => {
  const sample = (data: string, text = data) => capture({ ...rows, messages: [{ ordinal: 1, message: { type: 'user',
    images: [{ data: `data:image/png;base64,${data}` }], content: `Bytes: ${text}` } }] });
  const recorded = recordStrictTraces([sample('YWI='), sample('YWM=')]);
  expect(recorded.unstable).toEqual([]);
  const golden = JSON.stringify(traceOf(recorded.golden));
  expect(golden).toContain('Bytes: {{token1}}');
  expect(golden).toContain('data:image/png;base64,{{token1}}');
  expect(compareTraces(recorded.golden, sample('YWQ=')).problems).toEqual([]);
  // An unused padding bit changes the string but not its decoded bytes.
  expect(Buffer.from('YWJ=', 'base64')).toEqual(Buffer.from('YWI=', 'base64'));
  for (const invalid of [sample('YWI'), sample('YWI', 'YWI='), sample('YWI==', 'YWI='), sample('YWJ='), sample('YWI=', 'YWM=')]) {
    expect(compareTraces(recorded.golden, invalid).problems).toHaveLength(1);
  }
});

test('binds after notice lifting and never anchors to an excluded group', () => {
  const uuid = (n: number) => `70f94080-2c13-4eb9-922e-${String(n).padStart(12, '0')}`;
  const batch = { type: 'chat-messages', chatId: chat, transcriptViewId: '{{view1}}' };
  const notice = (ordinal: number) => ({ ...batch, firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [{ ordinal,
    message: { type: 'transcript-notice', detail: { type: 'inter-agent-message-outcome' } } }] });
  const user = (ordinal: number, type: string, token: string) => ({ ...batch, firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [{ ordinal,
    message: { type, content: `Token: ${token}` } }] });
  const initial = user(1, 'assistant-message', 'trigger');
  const ignored = (n: number) => ({ type: 'aaa-excluded', chatId: chat, content: `Token: ${uuid(n)}` });
  const exclusions = [{ suite, chat, type: 'aaa-excluded', reason: 'not part of the stream' }];
  const original = (n: number) => capture(ignored(n), initial, notice(2), user(3, 'user-message', uuid(n)));
  const recorded = recordStrictTraces([original(1), original(2)], exclusions);
  expect(recorded.unstable).toEqual([]);
  expect(JSON.stringify(traceOf(recorded.golden).tokenAnchors)).not.toContain('aaa-excluded');
  const moved = capture(initial, user(2, 'user-message', uuid(3)), notice(3));
  expect(compareTraces(recorded.golden, moved, [], exclusions).problems).toEqual([]);
  expect(compareTraces(recorded.golden, capture(initial, user(2, 'user-message', 'invalid'), notice(3)), [], exclusions).problems).toHaveLength(1);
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
    await mkdir(join(root, 'server/parity/suite-traces/local', suite), { recursive: true });
    await writeFile(join(root, 'server/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'server/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), JSON.stringify({ lanes: { local: [
      { suite, test: title, path: '$.chatOrder.lifetime', expected: 'a', actual: 'b' },
    ] } }));
    await writeTraces(join(root, 'server/parity/suite-traces/local'), unstamped);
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
    const launchLog = 'controller:rust\nworker:original\ncontroller:rust\n';
    await writeFile(join(run, 'left.xml.launches'), launchLog);
    delete process.env[RAW_TRACES_VARIABLE];
    expect(await keep('local', suite, ['rust', 'original', 'rust'], 'compare-left', trace, join(run, 'left.xml')))
      .toBeUndefined();
    process.env[RAW_TRACES_VARIABLE] = join(root, 'kept');
    const mixed = await keep('local', suite, ['rust', 'original', 'rust'], 'compare-left', trace, join(run, 'left.xml'));
    expect(mixed).toBe(join(root, 'kept', 'local', suite, 'rust-original-rust-compare-left'));
    expect(await readFile(join(mixed!, 'trace', `${suite}.jsonl`), 'utf8')).toBe('{}\n');
    expect(await readFile(join(mixed!, 'left.xml'), 'utf8')).toBe('<testsuite/>');
    expect(await keep('controller-dials', suite, ['original'], 'record-3', trace, join(run, 'left.xml')))
      .toBe(join(root, 'kept', 'controller-dials', suite, 'original-record-3'));
    expect(await readFile(join(mixed!, 'left.xml.launches'), 'utf8')).toBe(launchLog);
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
    await mkdir(join(trace, dirname(suite)), { recursive: true });
    await writeFile(join(trace, 'previous.jsonl'), 'old\n');
    await writeFile(join(trace, `${suite}.jsonl`), '{}\n');
    const xml = '<testsuites><testsuite><testcase name="one" /></testsuite></testsuites>';
    const launchLog = 'controller:original\nworker:original\n';
    await writeFile(junit, xml);
    await writeFile(`${junit}.launches`, launchLog);
    const save = (rejection?: string) => retainRawCapture('controller-dials', suite, ['original'], 'record-1', trace, junit, rejection);
    const kept = (await save())!;
    expect(await retainedOriginalSample(kept, 'controller-dials')).toBe(join(kept, 'trace'));
    const log = join(kept, 'junit.xml.launches');
    await rm(log);
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('Missing retained launch log');
    await expect(retainedOriginalCohort([kept], 'controller-dials', suite, true)).rejects.toThrow('Missing retained launch log');
    await writeFile(log, launchLog + '\n');
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('digest mismatch (launchLogSha256)');
    await writeFile(log, launchLog);
    await writeFile(join(kept, 'junit.xml'), xml + '\n');
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('digest mismatch (junitSha256)');
    await writeFile(join(kept, 'junit.xml'), xml);
    await writeFile(join(kept, 'trace', `${suite}.jsonl`), '{}\n\n');
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('digest mismatch (traceSha256)');
    await rm(join(trace, 'previous.jsonl'));
    await save('No original worker launch');
    expect(await Bun.file(join(kept, 'trace/previous.jsonl')).exists()).toBeFalse();
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('Rejected original capture');
    await rm(join(kept, 'capture.json'));
    await expect(retainedOriginalSample(kept, 'controller-dials')).rejects.toThrow('Missing capture-time proof');
  } finally {
    if (previous === undefined) delete process.env[RAW_TRACES_VARIABLE];
    else process.env[RAW_TRACES_VARIABLE] = previous;
    await rm(root, { recursive: true, force: true });
  }
});

test('the legacy flag rejects a planted sidecar or launch-set manifest', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-legacy-launch-proof-'));
  try {
    const junit = join(root, 'junit.xml'), proof = join(root, 'capture.json');
    await writeFile(junit, '<testsuites><testsuite><testcase name="one" /></testsuite></testsuites>');
    await mkdir(join(root, 'trace', dirname(suite)), { recursive: true });
    await writeFile(join(root, 'trace', suite + '.jsonl'), '{}\n');
    const rebuild = () => retainedOriginalCohort([root, root, root], 'controller-dials', suite, true);
    await expect(rebuild()).rejects.toThrow('Missing retained launch log');
    const launches = ['controller:original', 'worker:original'];
    await writeFile(proof, JSON.stringify({ rejection: 'No launch file retained' }));
    await expect(rebuild()).rejects.toThrow('Rejected original capture');
    await writeFile(proof, JSON.stringify({ launches }));
    await expect(retainedOriginalSample(root, 'controller-dials')).rejects.toThrow('Missing capture-time proof');
    await expect(rebuild()).rejects.toThrow('Missing retained launch log');
    await writeFile(`${junit}.launches`, launches.join('\n') + '\n');
    await expect(rebuild()).rejects.toThrow('No approved legacy launch cohort');
    await rm(proof);
    await expect(retainedOriginalSample(root, 'controller-dials')).rejects.toThrow('Missing capture-time proof');
    await expect(rebuild()).rejects.toThrow('No approved legacy launch cohort');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('legacy approval binds the lane, suite and every ordered sample digest to its cohort ID', () => {
  expect(legacyLaunchCohorts).toHaveLength(37);
  expect(new Set(legacyLaunchCohorts.map(cohort => cohort.id)).size).toBe(37);
  for (const cohort of legacyLaunchCohorts) {
    expect(cohort.samples).toHaveLength(3);
    const lane = parseLane(cohort.lane);
    expect(matchLegacyLaunchCohorts(lane, cohort.suite, cohort.samples)).toContain(cohort.id);
  }
  const { lane, suite, samples } = legacyLaunchCohorts.find(cohort => cohort.samples.some(sample => 'manifestSha256' in sample))!;
  const matches = (samplesToCheck: typeof samples) => matchLegacyLaunchCohorts(parseLane(lane), suite, samplesToCheck);
  expect(matchLegacyLaunchCohorts(lane === 'local' ? 'controller-dials' : 'local', suite, samples)).toEqual([]);
  expect(matchLegacyLaunchCohorts(parseLane(lane), suite + '.other', samples)).toEqual([]);
  expect(matches(samples.slice(1))).toEqual([]);
  expect(matches([...samples].reverse())).toEqual([]);
  for (const key of ['launchLogSha256', 'junitSha256', 'traceSha256', 'manifestSha256'] as const) {
    expect(matches([{ ...samples[0]!, [key]: '0'.repeat(64) }, ...samples.slice(1)])).toEqual([]);
  }
});

for (const [name, lane, launches, error] of [
  ['empty Local proof', 'local', [], 'No original controller launch'],
  ['Rust Local controller', 'local', ['controller:rust'], 'Non-original launch "controller:rust"'],
  ['mixed dial capture', 'controller-dials', ['controller:rust', 'worker:original'], 'Non-original launch "controller:rust"'],
  ['dial capture without a worker', 'controller-dials', ['controller:original'], 'No original worker launch'],
  ['other implementation beside original roles', 'worker-dials', ['controller:original', 'worker:original', 'cli:shadow'],
    'Non-original launch "cli:shadow"'],
] as const) {
  test(`the offline recorder rejects ${name} even with intact capture digests`, async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-original-launch-proof-'));
    const previous = process.env[RAW_TRACES_VARIABLE];
    try {
      process.env[RAW_TRACES_VARIABLE] = join(root, 'kept');
      const trace = join(root, 'trace'), junit = join(root, 'junit.xml');
      await mkdir(join(trace, dirname(suite)), { recursive: true });
      await writeFile(join(trace, `${suite}.jsonl`), '{}\n');
      await writeFile(junit, '<testsuites><testsuite><testcase name="one" /></testsuite></testsuites>');
      await writeFile(`${junit}.launches`, launches.join('\n') + '\n');
      const kept = (await retainRawCapture(lane, suite, ['original'], 'record-1', trace, junit))!;
      await expect(retainedOriginalSample(kept, lane)).rejects.toThrow(error);
    } finally {
      if (previous === undefined) delete process.env[RAW_TRACES_VARIABLE];
      else process.env[RAW_TRACES_VARIABLE] = previous;
      await rm(root, { recursive: true, force: true });
    }
  });
}

test('the recorder writes a stamped strict golden and the runner lists a golden without the stamp', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-strict-recording-'));
  const out = join(root, 'server/parity/suite-traces/local');
  const report = join(root, 'outcomes.md');
  const raw = join(root, 'raw');
  const previous = process.env[RAW_TRACES_VARIABLE];
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'server/parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'server/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'server/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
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
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([{ ...declaration, lane: 'worker-dials' }]));
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(0);
    expect(await readFile(join(offline, `${suite}.json`), 'utf8')).toBe(recorded);
    const thirdReport = join(suiteDir, 'original-record-3', '2.xml');
    const thirdXml = await readFile(thirdReport, 'utf8');
    await writeFile(thirdReport, '<testsuites>');
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(1);
    expect(await readFile(join(offline, `${suite}.json`), 'utf8')).toBe(recorded);
    await writeFile(thirdReport, thirdXml);
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([{ ...declaration, lane: 'local' }]));
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(0);
    expect(await Bun.file(join(offline, `${suite}.json`)).exists()).toBe(false);

    await writeFile(join(root, 'server/parity/trace-unstable.json'), '[]');
    const cohort = [1, 2, 3].map(n => join(suiteDir, `original-record-${n}`));
    await rm(join(cohort[0]!, 'capture.json'));
    await expect(retainedOriginalCohort(cohort, 'local', suite, true)).rejects.toThrow('Cannot mix legacy and capture-time');
    for (const sample of cohort.slice(1)) await rm(join(sample, 'capture.json'));
    expect(await tracesCli([...rebuild, '--runs', '3'], root)).toBe(1);
    expect(await Bun.file(join(offline, `${suite}.json`)).exists()).toBe(false);
    expect(await tracesCli([...rebuild, '--runs', '3', '--allow-legacy-launch-set'], root)).toBe(1);
    expect(await Bun.file(join(offline, `${suite}.json`)).exists()).toBe(false);
  } finally {
    if (previous === undefined) delete process.env[RAW_TRACES_VARIABLE];
    else process.env[RAW_TRACES_VARIABLE] = previous;
    await rm(root, { recursive: true, force: true });
  }
});
