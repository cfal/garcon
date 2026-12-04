import { describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { alignSearchRebuildProgress, readSearchRebuildProgress, type SearchRebuildProgress } from '../search-rebuild-progress.js';
import type { Lane } from '../suite-lanes.js';
import { loadSuiteTraces } from '../suite-trace-check.js';
import { decodeTraceTests, serializeTraceTests } from '../trace-storage.js';
import { compareTraces, groupTrace, recordStrictTraces } from '../traces.js';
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
    expect(alignSearchRebuildProgress(expected, actual, declaration).sampled?.actual.samples).toEqual([KEPT]);
    const cases: ((trace: Trace) => void)[] = [
      trace => { trace.chatOrder[type]['1'].global.pop(); },
      trace => { trace.chatOrder[type]['1'].global.push({ type, chat: null, detail: 'ready' }); },
      trace => { trace.receiveOrder['1'].push([null, type, 'ready']); },
      trace => { delete trace.chatOrder[type]['1'].global; },
      trace => { trace.chatOrder[type]['1'].global = null; },
      trace => { trace.chatOrder[type]['1'].chat = [{ type, chat: 'chat', detail: 'rebuilding' }]; },
      trace => { trace.receiveOrder['1'] = trace.receiveOrder['1'].filter((entry: Json[]) => entry[2] !== 'opening'); },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].detail = 'failed'; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].chat = 'chat'; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].extra = true; },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!][2] = 'failed'; },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!].push('extra'); },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!][0] = 'chat'; },
      trace => { delete trace.chatOrder[type]['1']; },
      trace => { delete trace.chatOrder[type]; },
      trace => { delete trace.chatOrder; },
      trace => { delete trace.receiveOrder['1']; },
      trace => { delete trace.receiveOrder; },
    ];
    for (const change of cases) {
      const changed = structuredClone(actual);
      change(changed);
      const forward = alignSearchRebuildProgress(expected, changed, declaration);
      expect(forward.sampled).toBeUndefined();
      expect(forward.difference?.expected).toContain('actual socket 1');
      const reverse = alignSearchRebuildProgress(changed, expected, declaration);
      expect(reverse.sampled).toBeUndefined();
      expect(reverse.difference?.expected).toContain('expected socket 1');
    }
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

  test('identifies which side has malformed progress even against an identical capture', () => {
    const bad = traceOf(OPENING, EDGE, progress({}, undefined, { queuedJobs: 0 }), READY);
    for (const [before, after, side] of [[quiet(), bad, 'actual'], [bad, quiet(), 'expected'], [bad, bad, 'expected']] as const) {
      expect(compare(before, after, []).problems[0]?.difference).toMatchObject({
        path: `$.broadcasts[${JSON.stringify(group)}]["1"][2].status.queuedJobs`,
        expected: expect.stringContaining(`${side} socket 1`),
      });
    }
    const recorded = recordStrictTraces([titled(quiet()), titled(bad)]);
    expect(recorded.unstable).toHaveLength(1);
    expect(recordStrictTraces([titled(bad), titled(bad)]).unstable[0]?.difference.expected).toContain('expected socket 1');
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
