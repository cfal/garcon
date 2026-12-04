import { describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { PIN } from '../bun-version.js';
import { alignSearchRebuildProgress, readSearchRebuildProgress, type SearchRebuildProgress } from '../search-rebuild-progress.js';
import type { Lane } from '../suite-lanes.js';
import { loadSuiteTraces } from '../suite-trace-check.js';
import { decodeTraceTests, serializeTraceTests } from '../trace-storage.js';
import { compareTraces, groupTrace, readRawCaptureEvidence, recordStrictTraces } from '../traces.js';
import { tracesCli } from '../traces-cli.js';
import { isObject, type Json } from '../wildcard.js';

const repoRoot = resolve(import.meta.dir, '../../..');
const suite = 'integration-tests/tests/server/transcript-corruption-isolation.test.ts';
const title = 'transcript corruption isolation > bounds failed-chat search details while preserving the complete failure count';
const type = 'transcript-search-status';
const group = JSON.stringify([null, type]);
const declaration: SearchRebuildProgress = { suite, test: title, socket: '1', separateSocket: '2', catalogChats: 22, reason: 'Socket 2 attaches after the rebuild.' };

type Trace = Record<string, any>;
type Status = Record<string, any>;
type Counts = { total: number; indexed: number; pending: number; failed: number };

// Socket 1 frames 433, 442 and 444 of the c277a2084 final-e Local hybrid right-side capture, verbatim.
const EDGE = { status: { version: 1, phase: 'rebuilding', chats: { total: 22, indexed: 0, pending: 0, failed: 0, unindexed: 22 },
  queuedJobs: 0, resync: { completedChats: 0, totalChats: 22 }, backlogRows: 0, activeChat: null, lastErrorCode: null,
  updatedAt: '{{timestamp}}' }, type };
const KEPT = { status: { version: 1, phase: 'rebuilding', chats: { total: 22, indexed: 19, pending: 1, failed: 0, unindexed: 2 },
  queuedJobs: 1, resync: { completedChats: 19, totalChats: 22 }, backlogRows: 4, activeChat: { position: 0, total: 4 },
  lastErrorCode: null, updatedAt: '{{timestamp}}' }, type };
const READY = { status: { version: 1, phase: 'ready', chats: { total: 22, indexed: 22, pending: 0, failed: 0, unindexed: 0 },
  queuedJobs: 0, resync: null, backlogRows: 0, activeChat: null, lastErrorCode: null, updatedAt: '{{timestamp}}' }, type };
const OPENING = { ...EDGE, status: { ...EDGE.status, phase: 'opening', resync: null } };

function variant(frame: Json, change: (status: Status) => void): Json {
  const copy = structuredClone(frame) as { status: Status };
  change(copy.status);
  return copy;
}

// A rebuilding snapshot derived from the kept one, with unindexed set by the publishers' formula.
function progress(counts: Partial<Counts>, resync?: Json, fields: Status = {}): Json {
  return variant(KEPT, status => {
    const chats = { ...status.chats, ...counts };
    chats.unindexed = Math.max(0, chats.total - chats.indexed - chats.pending - chats.failed);
    Object.assign(status, { chats }, resync === undefined ? {} : { resync }, fields);
  });
}

async function golden(lane = 'local'): Promise<Trace> {
  return decodeTraceTests(await Bun.file(join(repoRoot, 'parity/suite-traces', lane, `${suite}.json`)).text())[title] as Trace;
}

function phaseOf(frame: Json): string {
  return isObject(frame) && isObject(frame.status) ? String(frame.status.phase) : '';
}

function searchPositions(received: Json[][]): number[] {
  return received.flatMap((entry, position) => entry[0] === null && entry[1] === type ? [position] : []);
}

// Inserts frames on socket 1 before its search status frame at `index`, in all three projected streams.
function insert(trace: Trace, index: number, frames: Json[]): Trace {
  const copy = structuredClone(trace);
  copy.broadcasts[group]['1'].splice(index, 0, ...frames);
  copy.chatOrder[type]['1'].global.splice(index, 0, ...frames.map(frame => ({ type, chat: null, detail: phaseOf(frame) })));
  const positions = searchPositions(copy.receiveOrder['1']);
  const at = index < positions.length ? positions[index]! : positions.at(-1)! + 1;
  copy.receiveOrder['1'].splice(at, 0, ...frames.map(frame => [null, type, phaseOf(frame)]));
  return copy;
}

function remove(trace: Trace, index: number): Trace {
  const copy = structuredClone(trace);
  copy.broadcasts[group]['1'].splice(index, 1);
  copy.chatOrder[type]['1'].global.splice(index, 1);
  copy.receiveOrder['1'].splice(searchPositions(copy.receiveOrder['1'])[index]!, 1);
  return copy;
}

const titled = (trace: Json) => new Map([[suite, { [title]: trace }]]);

function traceOf(...frames: Json[]): Trace {
  return groupTrace(frames.map((value, order) => ({ test: title, stream: 'broadcasts', group, socket: 1, value, order })), true)[title] as Trace;
}

function compare(expected: Trace, actual: Trace, declarations: readonly SearchRebuildProgress[] = [declaration]) {
  return compareTraces(titled(expected), titled(actual), [], [], declarations);
}

const READY_INDEX = 3;
const withKept = (trace: Trace) => insert(trace, READY_INDEX, [KEPT]);

describe('search rebuild progress declarations', () => {
  test('declares its titles on socket 1 on Local and controller-dials only', async () => {
    const declared = async (lane: Lane) => (await readSearchRebuildProgress(repoRoot, lane)).map(({ suite, test, socket }) => ({ suite, test, socket }));
    expect(await declared('local')).toEqual([{ suite, test: title, socket: '1' }]);
    expect(await declared('controller-dials')).toEqual([{ suite, test: title, socket: '1' }]);
    expect(await declared('worker-dials')).toEqual([]);
  });

  test('uses the recorded edge and ready as fixtures', async () => {
    const frames = (await golden()).broadcasts[group]['1'];
    expect(frames.map(phaseOf)).toEqual(['opening', 'degraded', 'rebuilding', 'ready']);
    expect(frames[2]).toEqual(EDGE);
    expect(frames[READY_INDEX]).toEqual(READY);
  });

  test('accepts the kept intermediate snapshot and keeps every other frame strict', async () => {
    const expected = await golden();
    expect(compare(expected, expected).acceptedRebuildProgress).toEqual([]);
    const result = compare(expected, withKept(expected));
    expect(result.problems).toEqual([]);
    expect(result.receiveOrder.filter(observation => observation.test === title)).toEqual([]);
    expect(result.acceptedRebuildProgress).toEqual([{ suite, test: title, socket: '1',
      expected: { entry: 2, ready: 3, samples: [] }, actual: { entry: 2, ready: 4, samples: [KEPT] } }]);
    expect(compare(withKept(expected), expected).acceptedRebuildProgress[0]?.expected.samples).toEqual([KEPT]);
    const earlier = progress({ indexed: 7 }, { completedChats: 7, totalChats: 22 }, { backlogRows: 9, activeChat: { position: 2, total: 9 } });
    const several = compare(expected, insert(expected, READY_INDEX, [earlier, KEPT]));
    expect(several.problems).toEqual([]);
    expect(several.acceptedRebuildProgress[0]?.actual.samples).toHaveLength(2);
  });

  test.each([
    ['ready removed', 0, (trace: Trace) => remove(withKept(trace), READY_INDEX + 1)],
    ['progress regressing', 0, (trace: Trace) => insert(trace, READY_INDEX, [KEPT, progress({ indexed: 15 }, { completedChats: 15, totalChats: 22 })])],
    ['the failed count changed on socket 2', 1, (trace: Trace) => {
      const changed = withKept(trace);
      changed.broadcasts[group]['2'][0].status.chats.failed = 21;
      changed.broadcasts[group]['2'][0].status.chats.unindexed = 1;
      return changed;
    }],
    // An identical rebuilding/ready pulse repeated after ready is the existing A3 re-publication rule's case.
    ['an extra resync restarting inside the rebuild', 0, (trace: Trace) => insert(trace, READY_INDEX, [KEPT, structuredClone(EDGE)])],
    ['an extra resync after ready', 0, (trace: Trace) => insert(trace, READY_INDEX + 1,
      [variant(EDGE, status => Object.assign(status.chats, { indexed: 22, unindexed: 0 })), structuredClone(READY)])],
    ['a changed total', 0, (trace: Trace) => insert(trace, READY_INDEX, [progress({ total: 23 })])],
    ['unindexed outside the publishers\' accounting', 0, (trace: Trace) => insert(trace, READY_INDEX,
      [variant(KEPT, status => { status.chats.unindexed = 20; })])],
    ['a same-length wrong phase in the search status track', 0, (trace: Trace) => {
      const changed = withKept(trace);
      changed.chatOrder[type]['1'].global[READY_INDEX].detail = 'failed';
      return changed;
    }],
    ['a same-length wrong phase in the receive order', 0, (trace: Trace) => {
      const changed = withKept(trace);
      changed.receiveOrder['1'][searchPositions(changed.receiveOrder['1'])[READY_INDEX]!][2] = 'failed';
      return changed;
    }],
    ['a missing search status track', 0, (trace: Trace) => {
      const changed = withKept(trace);
      delete changed.chatOrder[type]['1'];
      return changed;
    }],
    ['a missing receive order', 0, (trace: Trace) => {
      const changed = withKept(trace);
      delete changed.receiveOrder['1'];
      return changed;
    }],
  ])('rejects %s', async (_name, accepted, mutate) => {
    const expected = await golden();
    const result = compare(expected, mutate(expected));
    expect(result.problems.length).toBeGreaterThan(0);
    expect(result.acceptedRebuildProgress.reduce((sum, entry) => sum + entry.actual.samples.length, 0)).toBe(accepted);
  });

  test('accepts nothing without the declaration, on another socket, title or suite', async () => {
    const expected = await golden();
    const actual = withKept(expected);
    for (const declarations of [[], [{ ...declaration, socket: '2' }], [{ ...declaration, test: `${title} (other)` }],
      [{ ...declaration, catalogChats: 19 }], [{ ...declaration, separateSocket: '3' }],
      [{ ...declaration, suite: 'integration-tests/tests/server/other.test.ts' }]]) {
      const result = compare(expected, actual, declarations);
      expect(result.problems.length).toBeGreaterThan(0);
      expect(result.acceptedRebuildProgress).toEqual([]);
    }
  });

  test('removes nothing unless all three streams hold the same frames ordinal by ordinal', async () => {
    const expected = await golden();
    const actual = withKept(expected);
    expect(alignSearchRebuildProgress(expected, actual, declaration)).toMatchObject({
      kind: 'sampled', sampled: { actual: { samples: [KEPT] } },
    });
    const contradictions: ((trace: Trace) => void)[] = [
      trace => { trace.chatOrder[type]['1'].global.pop(); },
      trace => { trace.chatOrder[type]['1'].global.push({ type, chat: null, detail: 'ready' }); },
      trace => { trace.receiveOrder['1'].push([null, type, 'ready']); },
      trace => { trace.receiveOrder['1'].splice(searchPositions(trace.receiveOrder['1'])[READY_INDEX]!, 1); },
      trace => { delete trace.chatOrder[type]['1'].global; },
      trace => { trace.chatOrder[type]['1'].global = null; },
      trace => { trace.chatOrder[type]['1'].chat = [{ type, chat: 'chat', detail: 'rebuilding' }]; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].detail = 'failed'; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].chat = 'chat'; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].extra = true; },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!][2] = 'failed'; },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!].push('extra'); },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!][0] = 'chat'; },
      trace => { delete trace.chatOrder[type]['1']; },
      trace => { delete trace.chatOrder[type]; },
      trace => { delete trace.chatOrder; },
    ];
    for (const change of contradictions) {
      const changed = structuredClone(actual);
      change(changed);
      const forward = alignSearchRebuildProgress(expected, changed, declaration);
      expect(forward).toMatchObject({ kind: 'problem', difference: { expected: expect.stringContaining('actual socket 1') } });
      const reverse = alignSearchRebuildProgress(changed, expected, declaration);
      expect(reverse).toMatchObject({ kind: 'problem', difference: { expected: expect.stringContaining('expected socket 1') } });
    }
    const ambiguous: ((trace: Trace) => void)[] = [
      trace => { delete trace.receiveOrder['1']; },
      trace => { delete trace.receiveOrder; },
    ];
    for (const change of ambiguous) {
      const changed = structuredClone(actual);
      change(changed);
      expect(alignSearchRebuildProgress(expected, changed, declaration).kind).toBe('unchanged');
      expect(alignSearchRebuildProgress(changed, expected, declaration).kind).toBe('unchanged');
      expect(compare(expected, changed).problems).toHaveLength(1);
    }
  });

  test('rejects a contradictory ready tuple even when the broadcast and global track are unchanged', async () => {
    const expected = await golden();
    const actual = structuredClone(expected);
    const ready = searchPositions(actual.receiveOrder['1'])[READY_INDEX]!;
    actual.receiveOrder['1'][ready][2] = 'failed';
    expect(compare(expected, actual).problems[0]?.difference).toMatchObject({
      path: `$.receiveOrder["1"][${ready}]`,
      expected: expect.stringContaining('actual socket 1'),
    });
    expect(compare(actual, expected).problems[0]?.difference.expected).toContain('expected socket 1');
  });

  test('a crossing does not excuse a contradictory ready tuple', () => {
    const actual = traceOf(OPENING, EDGE, KEPT, READY);
    actual.receiveOrder['1'].splice(3, 0, [null, 'ws-pong']);
    const expected = structuredClone(actual);
    actual.receiveOrder['1'][4][2] = 'failed';
    expect(compare(expected, actual, []).problems[0]?.difference).toMatchObject({
      path: '$.receiveOrder["1"][4]',
      expected: expect.stringContaining('actual socket 1'),
    });
  });

  test('a declaration does not bypass validation on either side', async () => {
    const expected = await golden();
    for (const queuedJobs of [0, 999]) {
      const changed = insert(expected, READY_INDEX, [progress({}, undefined, { queuedJobs })]);
      for (const [before, after, side] of [[expected, changed, 'actual'], [changed, expected, 'expected']] as const) {
        const result = compare(before, after);
        expect(result.acceptedRebuildProgress).toEqual([]);
        expect(result.problems[0]?.difference).toMatchObject({
          path: expect.stringContaining('[3].status.queuedJobs'),
          expected: expect.stringContaining(`${side} socket 1`),
        });
      }
    }
  });

  test('an ambiguous or malformed declared peer disqualifies the span without excusing payload differences', async () => {
    const expected = await golden();
    const sampled = withKept(expected);
    for (const value of [{}, [variant(READY, status => { status.phase = 'broken'; })]]) {
      const malformed = structuredClone(sampled);
      malformed.broadcasts[group]['2'] = value;
      expect(compare(malformed, malformed)).toMatchObject({ problems: [], acceptedRebuildProgress: [] });
      expect(compare(sampled, malformed).problems[0]?.difference.path).toContain('["2"]');
    }
    const ordinary = variant(KEPT, status => { status.resync = null; });
    const withPeerRebuilding = (trace: Trace) => {
      const changed = structuredClone(trace);
      changed.broadcasts[group]['2'].push(ordinary);
      changed.chatOrder[type]['2'].global.push({ type, chat: null, detail: 'rebuilding' });
      changed.receiveOrder['2'].push([null, type, 'rebuilding']);
      return changed;
    };
    const quiet = withPeerRebuilding(expected);
    const withProgress = withPeerRebuilding(sampled);
    expect(compare(quiet, withProgress).problems).toHaveLength(1);
    expect(compare(withProgress, quiet).problems).toHaveLength(1);
    expect(compare(withProgress, withProgress).problems).toEqual([]);
  });

  test('the recorded CLI search resync compares a sample without a declaration', async () => {
    const cliSuite = 'integration-tests/tests/server/garcon-cli-search.test.ts';
    const cliTitle = 'garcon-cli chat research > preserves identifier punctuation through HTTP paging and CLI forwarding';
    const expected = decodeTraceTests(await Bun.file(join(repoRoot, 'parity/suite-traces/controller-dials', `${cliSuite}.json`)).text())[cliTitle] as Trace;
    expect(Object.keys(expected.receiveOrder)).toEqual(['1']);
    const spanReady = (expected.broadcasts[group]['1'] as Json[]).findIndex(frame => phaseOf(frame) === 'ready');
    const frame = progress({ indexed: 7, total: 16 }, { completedChats: 7, totalChats: 16 });
    const sampled = insert(expected, spanReady, [frame]);
    for (const [a, b] of [[expected, sampled], [sampled, expected]]) {
      const result = compareTraces(new Map([[cliSuite, { [cliTitle]: a! }]]), new Map([[cliSuite, { [cliTitle]: b! }]]));
      expect(result.problems).toEqual([]);
      expect(result.acceptedRebuildProgress).toHaveLength(1);
    }
    const settingsGroup = JSON.stringify([null, 'settings-changed']);
    const changeVersion = (trace: Trace, revision: number, change: (frames: Status[], index: number) => void) => {
      const frames: Status[] = trace.broadcasts[settingsGroup]['1'];
      change(frames, frames.findIndex(frame => frame.settings.version === revision));
    };
    const controls: ((trace: Trace) => void)[] = [
      trace => changeVersion(trace, 18, (frames, i) => { frames[i]!.settings.features.transcriptSearch.enabled = false; }),
      trace => changeVersion(trace, 18, (frames, i) => { frames[i]!.settings.version = 19; }),
      trace => changeVersion(trace, 17, (frames, i) => { frames[i]!.settings.features.transcriptSearch.enabled = true; }),
      trace => changeVersion(trace, 18, (frames, i) => { frames.splice(i, 1); }),
    ];
    for (const mutate of controls) {
      const quiet = structuredClone(expected);
      const withProgress = structuredClone(sampled);
      mutate(quiet);
      mutate(withProgress);
      for (const [a, b] of [[quiet, withProgress], [withProgress, quiet]]) {
        const result = compareTraces(new Map([[cliSuite, { [cliTitle]: a! }]]), new Map([[cliSuite, { [cliTitle]: b! }]]));
        expect(result.problems).toHaveLength(1);
        expect(result.acceptedRebuildProgress).toEqual([]);
      }
    }
  });
});

describe('sampled catalog resync comparison', () => {
  const quiet = () => traceOf(OPENING, EDGE, READY);

  test('records a literal representative and checks each cohort member in both orientations', () => {
    const earlier = progress({ indexed: 7 }, { completedChats: 7, totalChats: 22 });
    const fresh = traceOf(OPENING, EDGE, earlier, KEPT, READY);
    const later = traceOf(OPENING, EDGE, progress({ indexed: 20 }, { completedChats: 20, totalChats: 22 }), READY);
    for (const [first, second, other] of [[fresh, quiet(), later], [quiet(), fresh, later], [fresh, fresh, fresh]] as const) {
      const copies = [first, second, other].map(value => structuredClone(value));
      const recorded = recordStrictTraces([titled(first), titled(second), titled(other)]);
      expect(recorded.unstable).toEqual([]);
      expect(recorded.unstableBroadcasts).toEqual([]);
      expect(recorded.problems).toEqual([]);
      const representative = recorded.golden.get(suite)![title] as Trace;
      expect(representative.broadcasts[group]).toEqual(first.broadcasts[group]);
      expect(representative.receiveOrder).toEqual(first.receiveOrder);
      for (const capture of [first, second, other]) {
        expect(compare(representative, capture, []).problems).toEqual([]);
        expect(compare(capture, representative, []).problems).toEqual([]);
      }
      expect([first, second, other]).toEqual(copies);
    }
  });

  test.each([
    ['no ready after the snapshots', [EDGE, KEPT]],
    ['a rebuild that ends in another phase', [EDGE, KEPT, variant(READY, status => { status.phase = 'degraded'; })]],
    ['a changed total', [EDGE, progress({ total: 23 }), variant(READY, status => Object.assign(status.chats, { total: 23, indexed: 23 }))]],
    ['indexed regressing', [EDGE, KEPT, progress({ indexed: 18 }, { completedChats: 20, totalChats: 22 }), READY]],
    ['failed regressing', [EDGE, progress({ failed: 1 }), progress({ failed: 0 }, { completedChats: 20, totalChats: 22 }), READY]],
    ['counts beyond the total', [EDGE, progress({ indexed: 22, pending: 0, failed: 1 }), READY]],
    ['counts beyond the total through ready', [EDGE, progress({ indexed: 22, pending: 0, failed: 1 }),
      variant(READY, status => Object.assign(status.chats, { failed: 1 }))]],
    ['pending beyond the total', [EDGE, progress({ pending: 99 }), READY]],
    ['another resync total', [EDGE, progress({}, { completedChats: 19, totalChats: 23 }), READY]],
    ['a snapshot without a resync', [EDGE, progress({}, null), READY]],
    ['neither the edge nor the snapshot naming a resync', [variant(EDGE, status => { status.resync = null; }), progress({}, null), READY]],
    ['completed regressing', [EDGE, KEPT, progress({ indexed: 20 }, { completedChats: 18, totalChats: 22 }), READY]],
    ['completed beyond the resync', [EDGE, progress({}, { completedChats: 23, totalChats: 22 }), READY]],
    ['a changed error code', [EDGE, progress({}, undefined, { lastErrorCode: 'SEARCH_FAILED' }), READY]],
    ['a ready that regresses', [EDGE, KEPT, variant(READY, status => Object.assign(status.chats, { indexed: 18, unindexed: 4 }))]],
    ['the kept snapshot with unindexed 20 instead of 2', [EDGE, variant(KEPT, status => { status.chats.unindexed = 20; }), READY]],
    ['an unknown status field', [EDGE, variant(KEPT, status => { status.note = 'extra'; }), READY]],
    ['a non-canonical time', [EDGE, variant(KEPT, status => { status.updatedAt = '2026-12-02'; }), READY]],
    ['an invalid active chat', [EDGE, progress({}, undefined, { activeChat: { position: 5, total: 4 } }), READY]],
    ['active work with no job', [EDGE, progress({}, undefined, { queuedJobs: 0 }), READY]],
    ['an incoherent number of jobs', [EDGE, progress({}, undefined, { queuedJobs: 999 }), READY]],
    ['active position regresses within the same job', [EDGE, progress({}, undefined, { activeChat: { position: 2, total: 4 } }), KEPT, READY]],
    ['a frame with another field', [EDGE, { ...KEPT, extra: true }, READY]],
    ['a frame of another type', [EDGE, { ...KEPT, type: 'transcript-search-progress' }, READY]],
  ])('keeps %s from comparing equal in either orientation', (_name, frames) => {
    const changed = traceOf(OPENING, ...frames as Json[]);
    for (const [before, after] of [[quiet(), changed], [changed, quiet()]] as const) {
      const match = compare(before, after, []);
      expect(match.problems).toHaveLength(1);
      expect(match.acceptedRebuildProgress).toEqual([]);
    }
  });

  test('eligible serial violations are ordinary problems even against an identical capture', () => {
    const bad = traceOf(OPENING, EDGE, progress({}, undefined, { queuedJobs: 0 }), READY);
    for (const [before, after, side] of [[quiet(), bad, 'actual'], [bad, quiet(), 'expected'], [bad, bad, 'expected']] as const) {
      expect(compare(before, after, []).problems[0]?.difference).toMatchObject({
        path: `$.broadcasts[${JSON.stringify(group)}]["1"][2].status.queuedJobs`,
        expected: expect.stringContaining(`${side} socket 1`),
      });
    }
    for (const cohort of [[titled(quiet()), titled(bad)], [titled(bad), titled(bad)]] as const) {
      const recorded = recordStrictTraces([...cohort]);
      expect(recorded.problems[0]?.difference.expected).toContain('expected socket 1');
    }
  });

  test.each([
    ['unknown interior phase', () => traceOf(OPENING, EDGE, variant(KEPT, status => { status.phase = 'broken'; }), READY)],
    ['missing interior status', () => traceOf(OPENING, EDGE, { type, status: null }, READY)],
    ['nonnumeric catalog', () => traceOf(OPENING, variant(EDGE, status => { status.resync.totalChats = '22'; }), READY)],
    ['unsafe catalog count', () => traceOf(OPENING, variant(EDGE, status => { status.resync.totalChats = 2 ** 53; }), READY)],
    ['active without a job with an intervening pong', () => {
      const trace = traceOf(OPENING, EDGE, progress({}, undefined, { queuedJobs: 0 }), READY);
      trace.receiveOrder['1'].splice(2, 0, [null, 'ws-pong']);
      return trace;
    }],
    ['literal sample timestamp in a redacted span', () =>
      traceOf(OPENING, EDGE, variant(KEPT, status => { status.updatedAt = '2026-12-02T09:00:00.000Z'; }), READY)],
  ])('compares ineligible input literally: %s', (_name, build) => {
    const malformed = build();
    expect(compare(malformed, malformed, [])).toMatchObject({ problems: [], acceptedRebuildProgress: [] });
    expect(compare(quiet(), malformed, []).problems).toHaveLength(1);
  });

  test('a closed nonempty catalog cannot claim an empty resync', () => {
    const bad = traceOf(OPENING, variant(EDGE, status => { status.resync.totalChats = 0; }), READY);
    expect(compare(bad, bad, []).problems[0]?.difference.path).toEndWith('[1].status.resync.totalChats');
  });

  test('interior literal timestamps are valid with literal-time anchors, which stay exact', () => {
    const at = (frame: Json, second: number) => variant(frame, status => { status.updatedAt = `2026-12-02T09:00:0${second}.000Z`; });
    const a = traceOf(OPENING, at(EDGE, 0), at(READY, 3));
    const b = traceOf(OPENING, at(EDGE, 0), at(KEPT, 2), at(READY, 3));
    expect(compare(a, b, []).acceptedRebuildProgress).toHaveLength(1);
    const shifted = traceOf(OPENING, at(EDGE, 1), at(KEPT, 2), at(READY, 3));
    expect(compare(a, shifted, []).problems).toHaveLength(1);
    const mixed = traceOf(OPENING, EDGE, at(READY, 3));
    const mixedWithSample = traceOf(OPENING, EDGE, KEPT, at(READY, 3));
    expect(compare(mixed, mixedWithSample, []).problems).toHaveLength(1);
    expect(compare(mixed, mixedWithSample, []).acceptedRebuildProgress).toEqual([]);
  });

  test('an unknown active sample does not forget progress within one job', () => {
    const position = progress({}, undefined, { activeChat: { position: 3, total: 4 } });
    const idle = progress({}, undefined, { activeChat: null });
    for (const activeChat of [{ position: 0, total: 4 }, { position: 3, total: 99 }]) {
      const malformed = traceOf(OPENING, EDGE, position, idle, progress({}, undefined, { activeChat }), READY);
      for (const [a, b] of [[quiet(), malformed], [malformed, quiet()], [malformed, malformed]]) {
        expect(compare(a!, b!, []).problems[0]?.difference.path).toEndWith('[4].status.activeChat');
      }
    }
    const nextJob = progress({ indexed: 20 }, { completedChats: 20, totalChats: 22 }, { activeChat: { position: 0, total: 9 } });
    expect(compare(quiet(), traceOf(OPENING, EDGE, position, idle, nextJob, READY), []).acceptedRebuildProgress).toHaveLength(1);
  });

  test('legacy non-strict traces stay on the literal comparator', () => {
    const legacy = ({ broadcasts, broadcastOrder }: Trace) => ({ broadcasts, broadcastOrder });
    const a = legacy(quiet());
    const b = legacy(traceOf(OPENING, EDGE, KEPT, READY));
    expect(compare(a, a, []).problems).toEqual([]);
    expect(compare(a, b, []).problems).toHaveLength(1);
    expect(compare(a, b, []).acceptedRebuildProgress).toEqual([]);
  });

  test('well-formed but unhealthy or nonserial anchors do not authorize progress comparison', () => {
    for (const entry of [
      variant(EDGE, status => { status.chats.failed = 1; status.chats.unindexed--; }),
      variant(EDGE, status => { status.queuedJobs = 2; }),
    ]) {
      const a = traceOf(OPENING, entry, READY);
      const b = traceOf(OPENING, entry, KEPT, READY);
      expect(compare(b, b, []).problems).toEqual([]);
      for (const [before, after] of [[a, b], [b, a]]) {
        const result = compare(before!, after!, []);
        expect(result.problems).toHaveLength(1);
        expect(result.problems[0]?.difference.expected).not.toContain('socket 1');
        expect(result.acceptedRebuildProgress).toEqual([]);
      }
    }
    const emptyChats = { total: 0, indexed: 0, pending: 0, failed: 0, unindexed: 0 };
    const emptyEntry = variant(EDGE, status => {
      status.chats = emptyChats;
      status.resync.totalChats = 0;
    });
    const emptyReady = variant(READY, status => { status.chats = emptyChats; });
    const empty = traceOf(OPENING, emptyEntry, emptyReady);
    expect(compare(empty, empty, []).problems).toEqual([]);
  });

  test('records concurrent catalog work literally instead of validating it as a serial rebuild', () => {
    const concurrent = progress({ total: 23 }, undefined, { queuedJobs: 2 });
    const frames = [OPENING, EDGE, concurrent, READY].map((value, i) => ({
      test: title, stream: 'broadcasts' as const, group, socket: 1, value, order: i * 2,
    }));
    const history = groupTrace([...frames, {
      test: title, stream: 'broadcasts', group: JSON.stringify(['chat-1', 'chat-session-deleted']), socket: 1,
      value: { type: 'chat-session-deleted', chatId: 'chat-1' }, order: 5,
    }], true)[title] as Trace;
    expect(compare(history, history, [])).toMatchObject({ problems: [], acceptedRebuildProgress: [] });
    const result = recordStrictTraces([titled(history), titled(history)]);
    expect(result).toMatchObject({ problems: [], unstable: [] });
    const representative = result.golden.get(suite)![title] as Trace;
    expect(representative.broadcasts[group]['1']).toEqual([OPENING, EDGE, concurrent, READY]);
    expect(compare(representative, history, []).problems).toEqual([]);
  });

  test('a foldable ordinary pulse cannot hide malformed progress at different entry positions', () => {
    const ordinary = variant(EDGE, status => { status.resync = null; status.queuedJobs = 1; });
    const make = (interior: Json) => [
      traceOf(OPENING, ordinary, READY, ordinary, READY, EDGE, interior, READY),
      traceOf(OPENING, ordinary, READY, EDGE, interior, READY),
    ] as const;
    const [repeat, single] = make(KEPT);
    expect(compare(repeat, single, [])).toMatchObject({ problems: [], acceptedRebuildProgress: [] });
    expect(compare(repeat, single, []).republications.length).toBeGreaterThan(0);
    const [badRepeat, badSingle] = make(progress({}, undefined, { queuedJobs: 0 }));
    for (const [expected, actual, index] of [[badRepeat, badSingle, 6], [badSingle, badRepeat, 4]] as const) {
      expect(compare(expected, actual, []).problems[0]).toMatchObject({
        difference: { path: expect.stringContaining(`[${index}].status.queuedJobs`), expected: expect.stringContaining('expected socket 1') },
      });
    }
  });

  test('pairs valid quiet and sampled spans despite an unrelated repeated prefix', () => {
    const ordinary = variant(EDGE, status => { status.resync = null; status.queuedJobs = 1; });
    const quietWithRepeat = traceOf(OPENING, ordinary, READY, ordinary, READY, EDGE, READY);
    const sampled = traceOf(OPENING, ordinary, READY, EDGE, KEPT, READY);
    for (const [expected, actual] of [[quietWithRepeat, sampled], [sampled, quietWithRepeat]]) {
      const result = compare(expected!, actual!, []);
      expect(result.problems).toEqual([]);
      expect(result.acceptedRebuildProgress).toHaveLength(1);
      expect(result.republications.length).toBeGreaterThan(0);
    }
    for (const other of [quietWithRepeat, sampled]) {
      const recorded = recordStrictTraces([titled(quietWithRepeat), titled(other)]);
      expect(recorded).toMatchObject({ problems: [], unstable: [] });
      const representative = recorded.golden.get(suite)![title] as Trace;
      expect(representative.broadcasts[group]).toEqual(quietWithRepeat.broadcasts[group]);
      expect(representative.chatOrder[type]).toEqual(quietWithRepeat.chatOrder[type]);
      expect(compare(representative, sampled, []).acceptedRebuildProgress).toHaveLength(1);
    }
  });

  test('validates one side before an unrelated repeated prefix or a repeated resync pair can hide regression', () => {
    const ordinary = variant(EDGE, status => { status.resync = null; status.queuedJobs = 1; });
    const a = progress({ indexed: 7 }, { completedChats: 7, totalChats: 22 });
    const b = progress({ indexed: 8 }, { completedChats: 8, totalChats: 22 });
    const valid = traceOf(OPENING, ordinary, READY, EDGE, a, b, READY);
    const regressing = traceOf(OPENING, ordinary, READY, ordinary, READY, EDGE, a, b, a, b, READY);
    for (const [expected, actual, side] of [[valid, regressing, 'actual'], [regressing, valid, 'expected']] as const) {
      const result = compare(expected, actual, []);
      expect(result.problems[0]?.difference).toMatchObject({
        path: expect.stringContaining('[8].status.chats'),
        expected: expect.stringContaining(`${side} socket 1`),
      });
      expect(result.acceptedRebuildProgress).toEqual([]);
    }
  });

  test('ordinary pulse folding cannot hide repeated samples in an ineligible resync', () => {
    const a = progress({ indexed: 7 }, { completedChats: 7, totalChats: 22 });
    const b = progress({ indexed: 8 }, { completedChats: 8, totalChats: 22 });
    const addPong = (trace: Trace, boundary: string) => {
      trace.replyPayloads['1'] = { probe: [{ type: 'ws-pong' }] };
      const events = trace.receiveOrder['1'];
      events.splice(events.findIndex((event: Json[]) => event[1] === type && event[2] === boundary), 0, [null, 'ws-pong']);
      return trace;
    };
    const valid = addPong(traceOf(OPENING, EDGE, a, b, READY), 'rebuilding');
    const intervening = addPong(traceOf(OPENING, EDGE, a, b, READY), 'ready');
    expect(compare(valid, intervening, []).problems).toEqual([]);
    const regressing = addPong(traceOf(OPENING, EDGE, a, b, a, b, READY), 'ready');
    for (const [before, after] of [[valid, regressing], [regressing, valid]]) {
      const result = compare(before!, after!, []);
      expect(result.problems).toHaveLength(1);
      expect(result.acceptedRebuildProgress).toEqual([]);
      expect(result.republications.filter(count => count.path.includes(type))).toEqual([]);
    }
  });

  test('partial, competing, and unproven spans are compared literally', () => {
    const bad = progress({}, undefined, { queuedJobs: 0 });
    const withQuietPeer = traceOf(OPENING, EDGE, bad, READY);
    withQuietPeer.receiveOrder['2'] = [[null, 'ws-pong']];
    for (const history of [traceOf(OPENING, EDGE, bad), traceOf(OPENING, EDGE, KEPT, READY, EDGE, bad, READY), withQuietPeer]) {
      expect(compare(history, history, [])).toMatchObject({ problems: [], acceptedRebuildProgress: [] });
    }
  });

  test('does not promote a cohort with a separate payload difference', () => {
    const a = traceOf(OPENING, EDGE, KEPT, READY);
    const b = quiet();
    a.broadcasts['[null,"executors-changed"]'] = { '1': [{ type: 'executors-changed', value: 'a' }] };
    b.broadcasts['[null,"executors-changed"]'] = { '1': [{ type: 'executors-changed', value: 'b' }] };
    expect(recordStrictTraces([titled(a), titled(b)]).unstable).toHaveLength(1);
  });

  test('leaves the entry, exit, outside samples, and ambiguous or witnessed work strict', () => {
    const sampled = () => traceOf(OPENING, EDGE, KEPT, READY);
    const ordinary = (v: Json) => variant(v, status => { status.resync = null; });
    const cases = [
      [quiet(), traceOf(OPENING, progress({ indexed: 7 }, { completedChats: 7, totalChats: 22 }), KEPT, READY)],
      [quiet(), traceOf(OPENING, EDGE, READY, KEPT)],
      [quiet(), traceOf(OPENING, READY, EDGE, KEPT)],
      [quiet(), traceOf(OPENING, EDGE, KEPT, variant(READY, status => { status.updatedAt = '2026-12-02T09:00:00.000Z'; }))],
      [traceOf(EDGE, READY), traceOf(EDGE, KEPT, READY)],
      [traceOf(OPENING, EDGE), traceOf(OPENING, EDGE, KEPT)],
      [traceOf({ type, status: { phase: 'opening' } }, EDGE, READY), traceOf({ type, status: { phase: 'opening' } }, EDGE, KEPT, READY)],
      [traceOf(OPENING, ordinary(EDGE), READY), traceOf(OPENING, ordinary(EDGE), ordinary(KEPT), READY)],
    ];
    for (const event of [[null, 'ws-pong'], ['chat-1', 'chat-session-deleted']]) {
      const before = quiet();
      const after = sampled();
      before.receiveOrder['1'].splice(2, 0, event);
      after.receiveOrder['1'].splice(3, 0, event);
      cases.push([before, after]);
    }
    for (const [before, after] of cases) {
      for (const [expected, actual] of [[before!, after!], [after!, before!]]) {
        const result = compare(expected, actual, []);
        expect(result.problems).toHaveLength(1);
        expect(result.acceptedRebuildProgress).toEqual([]);
      }
    }
  });

  test('does not infer recipient eligibility from a quiet socket or cross a replacement', async () => {
    const first = quiet();
    const second = traceOf(OPENING, EDGE, KEPT, READY);
    for (const trace of [first, second]) trace.receiveOrder['2'] = [[null, 'ws-pong']];
    const expected = await golden();
    const late = remove(withKept(expected), READY_INDEX + 1);
    late.broadcasts[group]['2'].push(READY);
    late.chatOrder[type]['2'].global.push({ type, chat: null, detail: 'ready' });
    late.receiveOrder['2'].push([null, type, 'ready']);
    const wrongPeer = withKept(expected);
    wrongPeer.broadcasts[group]['2'].push(KEPT);
    wrongPeer.chatOrder[type]['2'].global.push({ type, chat: null, detail: 'rebuilding' });
    wrongPeer.receiveOrder['2'].push([null, type, 'rebuilding']);
    for (const [a, b, declarations] of [[first, second, []], [expected, late, [declaration]], [expected, wrongPeer, [declaration]]] as const) {
      for (const [before, after] of [[a, b], [b, a]]) {
        const result = compare(before!, after!, declarations);
        expect(result.problems).toHaveLength(1);
        expect(result.acceptedRebuildProgress).toEqual([]);
      }
    }
  });
});

describe('search rebuild progress registry', () => {
  const entry = { lane: 'local', ...declaration };

  async function withRoot(run: (root: string) => Promise<void>): Promise<void> {
    const root = await mkdtemp(join(tmpdir(), 'garcon-rebuild-progress-'));
    try {
      await mkdir(join(root, 'parity'), { recursive: true });
      await writeFile(join(root, 'parity/trace-unstable.json'), '[]');
      await writeFile(join(root, 'parity/suite-trace-regressions.json'), '{"lanes":{}}');
      await run(root);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }

  const { reason: _reason, ...withoutReason } = entry;
  const invalid = (index: number) => `Invalid search rebuild progress declaration at index ${index}`;
  test.each([
    ['a registry that is not an array', { ...entry }, 'Search rebuild progress declarations must be an array'],
    ['an entry with another key', [{ ...entry, extra: true }], invalid(0)],
    ['an entry without a reason', [withoutReason], invalid(0)],
    ['an unknown lane', [{ ...entry, lane: 'remote' }], 'Unknown lane "remote"'],
    ['socket "0"', [{ ...entry, socket: '0' }], invalid(0)],
    ['socket "01"', [{ ...entry, socket: '01' }], invalid(0)],
    ['socket "abc"', [{ ...entry, socket: 'abc' }], invalid(0)],
    ['a numeric socket', [{ ...entry, socket: 1 }], invalid(0)],
    ['a peer that is the same socket', [{ ...entry, separateSocket: '1' }], invalid(0)],
    ['an empty catalog span', [{ ...entry, catalogChats: 0 }], invalid(0)],
    ['a blank reason', [{ ...entry, reason: '  ' }], invalid(0)],
    ['a second entry for the same lane and title', [entry, { ...entry, socket: '3', reason: 'Again.' }],
      'Duplicate search rebuild progress declaration at index 1'],
    ['a second entry for the same title on another lane', [{ ...entry, lane: 'worker-dials' }, { ...entry, lane: 'worker-dials' }],
      'Duplicate search rebuild progress declaration at index 1'],
  ])('rejects %s', (_name, registry, message) => withRoot(async root => {
    await writeFile(join(root, 'parity/search-rebuild-progress.json'), JSON.stringify(registry));
    await expect(readSearchRebuildProgress(root, 'local')).rejects.toThrow(message);
  }));

  test('keeps one entry per lane for the same title', () => withRoot(async root => {
    await writeFile(join(root, 'parity/search-rebuild-progress.json'), JSON.stringify([entry, { ...entry, lane: 'worker-dials' }]));
    expect(await readSearchRebuildProgress(root, 'local')).toHaveLength(1);
    expect(await readSearchRebuildProgress(root, 'worker-dials')).toHaveLength(1);
  }));

  test('requires a strict golden for each entry, even on a lane with no goldens', async () => {
    await withRoot(async root => {
      await writeFile(join(root, 'parity/search-rebuild-progress.json'), JSON.stringify([entry]));
      await expect(loadSuiteTraces(root, 'local')).rejects.toThrow('without a strict golden');
    });
    await withRoot(async root => {
      await writeFile(join(root, 'parity/search-rebuild-progress.json'), JSON.stringify([entry]));
      const file = join(root, 'parity/suite-traces/local', `${suite}.json`);
      await mkdir(dirname(file), { recursive: true });
      await writeFile(file, serializeTraceTests({ [title]: { broadcasts: {} } }));
      await expect(loadSuiteTraces(root, 'local')).rejects.toThrow('without a strict golden');
    });
    expect((await loadSuiteTraces(repoRoot, 'local'))?.rebuildProgress).toHaveLength(1);
    expect((await loadSuiteTraces(repoRoot, 'controller-dials'))?.rebuildProgress).toHaveLength(1);
  });
});

test('strict recording keeps declared samples and never overwrites with a weaker status history', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-search-progress-record-'));
  try {
    const raw = join(root, 'raw');
    const out = join(root, 'goldens');
    const output = join(out, `${suite}.json`);
    await mkdir(dirname(join(root, suite)), { recursive: true });
    await mkdir(dirname(join(root, PIN)), { recursive: true });
    await mkdir(join(root, 'parity'));
    await writeFile(join(root, suite), 'throw new Error("Offline recording must not launch the suite");\n');
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'parity/search-rebuild-progress.json'), JSON.stringify([{ ...declaration, lane: 'local' }]));
    const capture = async (run: number, frames: Json[], pongBefore?: string) => {
      const directory = join(raw, 'local', suite, `original-record-${run}`);
      const trace = join(directory, 'trace');
      const jsonl = join(trace, `${suite}.jsonl`);
      const junit = join(directory, 'junit.xml');
      const peer = variant(READY, status => { status.phase = 'degraded'; });
      const rows = [...frames, peer].map((value, order) => ({
        test: title, order, stream: 'broadcasts', group, socket: order < frames.length ? 1 : 2, value,
      }));
      if (pongBefore) {
        const i = frames.findIndex(frame => phaseOf(frame) === pongBefore);
        rows.splice(i, 0, { test: title, order: i, stream: 'replies', group: '', socket: 1, value: { type: 'ws-pong' } });
        rows.forEach((row, order) => { row.order = order; });
      }
      await mkdir(dirname(jsonl), { recursive: true });
      await writeFile(jsonl, rows.map(row => JSON.stringify(row)).join('\n') + '\n');
      await writeFile(junit, '<testsuites><testsuite><testcase name="one" /></testsuite></testsuites>');
      await writeFile(`${junit}.launches`, 'controller:original\n');
      const { digests } = await readRawCaptureEvidence(trace, junit);
      await writeFile(join(directory, 'capture.json'), JSON.stringify(digests));
    };
    const args = ['record', '--strict', '--from-raw', raw, '--suite', suite, '--out', out];
    const quiet = [OPENING, EDGE, READY];
    const sampled = [OPENING, EDGE, KEPT, READY];
    for (const [a, b] of [[sampled, quiet], [quiet, sampled]] as const) {
      await capture(1, a);
      await capture(2, b);
      expect(await tracesCli(args, root)).toBe(0);
      const representative = decodeTraceTests(await readFile(output, 'utf8'))[title] as Trace;
      expect(representative.broadcasts[group]['1']).toEqual(a);
      expect(representative.chatOrder[type]['1'].global).toHaveLength(a.length);
      const peer = variant(READY, status => { status.phase = 'degraded'; });
      expect(representative.broadcasts[group]['2']).toEqual([peer]);
      for (const frames of [a, b]) {
        const candidate = traceOf(...frames);
        candidate.broadcasts[group]['2'] = [peer];
        candidate.chatOrder[type]['2'] = { global: [{ type, chat: null, detail: 'degraded' }] };
        candidate.receiveOrder['2'] = [[null, type, 'degraded']];
        expect(compare(representative, candidate).problems).toEqual([]);
        expect(compare(candidate, representative).problems).toEqual([]);
      }
    }
    const recorded = await readFile(output, 'utf8');
    const malformed = [OPENING, EDGE, progress({}, undefined, { queuedJobs: 0 }), READY];
    await capture(2, malformed);
    const script = `import { tracesCli } from ${JSON.stringify(new URL('../traces-cli.ts', import.meta.url).href)};
      const [root, args] = process.argv.slice(-2);
      process.exit(await tracesCli(JSON.parse(args), root));`;
    const refuse = async () => {
      const cli = Bun.spawn([process.execPath, '-e', script, '--', root, JSON.stringify(args)], { stdout: 'ignore', stderr: 'pipe' });
      const [code, errors] = await Promise.all([cli.exited, new Response(cli.stderr).text()]);
      expect(code).toBe(1);
      expect(await readFile(output, 'utf8')).toBe(recorded);
      return errors;
    };
    for (const a of [quiet, malformed]) {
      await capture(1, a);
      const errors = await refuse();
      expect(errors).toContain('[2].status.queuedJobs');
      expect(errors).toContain('(expected socket 1)');
    }
    await capture(1, quiet, 'rebuilding');
    await capture(2, [OPENING, EDGE, progress({}, undefined, { queuedJobs: 999 }), READY], 'ready');
    expect(await refuse()).toContain('transcript-search-status');

    const ineligible = [OPENING, EDGE, variant(KEPT, status => { status.phase = 'broken'; }), READY];
    await capture(1, ineligible);
    await capture(2, ineligible);
    expect(await tracesCli(args, root)).toBe(0);
    const literal = decodeTraceTests(await readFile(output, 'utf8'))[title] as Trace;
    expect(literal.broadcasts[group]['1']).toEqual(ineligible);
    expect(literal.chatOrder[type]['1'].global).toHaveLength(4);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
