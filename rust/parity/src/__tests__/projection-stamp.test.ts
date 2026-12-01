import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { PIN } from '../bun-version.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareSuiteTrace, loadSuiteTraces, trackTraceRegressions } from '../suite-trace-check.js';
import { laneBackends, parseLane } from '../suite-lanes.js';
import { suitesCli } from '../suites-cli.js';
import { tracesCli } from '../traces-cli.js';
import { RAW_TRACES_VARIABLE, compareTraces, groupTrace, mergeTraces, readTraces, retainRawCapture, strictGolden, writeTraces,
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
    expect((await loadSuiteTraces(root, lane))?.goldens.size).toBeGreaterThan(0);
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
    viewNotices: track([['chat-messages', 'view']]),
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
  expect(golden.chatOrder).toMatchObject({ 'chat-title-updated': { 1: { [chat]: [{ type: 'chat-title-updated', chat, detail: '[..base64url:24]' }] } } });
  expect(golden.broadcasts).toMatchObject({ [JSON.stringify([chat, 'chat-title-updated'])]: { 1: [{ title: '[..base64url:24]' }] } });
  expect(compareTraces(recorded.golden, titled('GENERATED_TITLE_544f7c18'))).toMatchObject({ total: 1, problems: [], stale: [] });
  expect(compareTraces(recorded.golden, titled('GENERATED_TITLE_short')).problems[0]?.difference.path)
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
  const golden = traceOf(recorded.golden);
  expect(golden.chatOrder).toMatchObject({ 'chat-activity-updated': { 1: { [chat]: [{ type: 'chat-activity-updated', chat, detail: 'working' }] } } });
  expect(golden.broadcasts).toMatchObject({ [group]: { 1: [activity('working')] } });
  expect(golden).not.toHaveProperty('unstableBroadcasts');
  expect(compareTraces(recorded.golden, capture(created, activity('working'), activity('working'), rows, end)))
    .toMatchObject({ total: 1, problems: [], stale: [] });
  expect(compareTraces(recorded.golden, capture(created, activity('idle'), rows, end)).problems[0]?.difference.path)
    .toBe('$.chatOrder["chat-activity-updated"]["1"]["{{chatId1}}"][0].detail');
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
    delete process.env[RAW_TRACES_VARIABLE];
    expect(await keep('local', suite, ['rust', 'original', 'rust'], 'compare-left', join(root, 'run', 'trace'), join(root, 'run', 'left.xml')))
      .toBeUndefined();
    process.env[RAW_TRACES_VARIABLE] = join(root, 'kept');
    const mixed = await keep('local', suite, ['rust', 'original', 'rust'], 'compare-left', join(root, 'run', 'trace'), join(root, 'run', 'left.xml'));
    expect(mixed).toBe(join(root, 'kept', 'local', suite, 'rust-original-rust-compare-left'));
    expect(await readFile(join(mixed!, 'trace', `${suite}.jsonl`), 'utf8')).toBe('{}\n');
    expect(await readFile(join(mixed!, 'left.xml'), 'utf8')).toBe('<testsuite/>');
    expect(await keep('controller-dials', suite, ['original'], 'record-3', join(root, 'run', 'trace'), join(root, 'run', 'left.xml')))
      .toBe(join(root, 'kept', 'controller-dials', suite, 'original-record-3'));
    expect(await Bun.file(join(root, 'run', 'trace', `${suite}.jsonl`)).exists()).toBe(true);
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
