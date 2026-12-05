import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { cp, mkdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { basename, dirname, join } from 'node:path';
import { observedActionOrder, type ActionObservation } from './action-order.js';
import { ChatOrderProjection, PROJECTION_VERSION, legacyChatOrderTypes, orderFreeFrame, type ChatOrder } from './chat-order.js';
import { DELEGATED_INTERRUPTION_SUITE, DELEGATED_INTERRUPTION_TITLE, delegatedInterruptionProblems, delegatedObservers } from './delegated-interruption-order.js';
import { compareWithKnown, missingKnownCase, type KnownDifference } from './known-differences.js';
import { NoticeRows } from './notice-order.js';
import { alignPiCompactionEstimates } from './pi-compaction-estimates.js';
import { receiveEvent, replyTypes, type ReceiveEvent } from './receive-order.js';
import { alignSearchRebuildProgress, recordedSearchRebuildProblem, SEARCH_STATUS_GROUP, type AcceptedRebuildProgress, type SearchRebuildProgress } from './search-rebuild-progress.js';
import type { Lane } from './suite-lanes.js';
import { comparableTerminalOrder, terminalStreamProjections } from './terminal-trace.js';
import { aliasRetainedOpenCodeTurnMarkers, CLAUDE_BACKGROUND_SETTLE_SUITE, CLAUDE_SCRIPTED_MODEL_SUITE,
  normalizeClaudeCronTime, normalizeClaudeMalformedLatency, normalizeFixtureToolPaths, normalizePiCodemodeWallTime,
  PI_SCRIPTED_TOOLS_SUITE } from './trace-literals.js';
import { variableTraceLeaf } from './trace-variation.js';
import { decodeTraceTests, serializeTraceTests } from './trace-storage.js';
import { isTraceStringDigest } from './trace-string-digest.js';
import { alignTokenView, applyTraceTokens, collapseNeutralAliases, learnTraceTokens, readTokenAnchors, storedTokenAnchors } from './trace-tokens.js';
import { RESTART_METADATA_REFRESH, isReceiveOrderPath, isUnstableOriginal, traceGroup, type TraceExclusion } from './trace-unstable.js';
import { childPath, firstDifference, isObject, mergeRecordings, wildcardPaths, type Difference, type Json } from './wildcard.js';
import type { TraceRecord } from './trace-sink.js';

type Tests = Record<string, Json>;
export type Traces = Map<string, Tests>;
type Streams = { http: Json[]; replies: Json[]; broadcasts: Record<string, Json[]> };
type Order = Record<string, Array<{ type: string }>>;
// The projection stamps what it produces, so a golden written from it names the projection that recorded it.
type BroadcastStreams = {
  projection: number;
  broadcasts: Record<string, Record<string, Json[]>>;
  broadcastOrder: Record<string, Order>;
  chatOrder: ChatOrder;
  replyPayloads: Record<string, Record<string, Json[]>>;
  receiveOrder: Record<string, ReceiveEvent[]>;
};

export interface ExcludedFrames {
  restartMetadataRefresh: number;
  lateOriginalFailures?: LateOriginalFailure[];
}

type LateOriginalFailure = { suite: string; test: string; socket: number; chat: string; turn: string; error: string };
type TraceController = 'original' | 'rust';

export function formatLateOriginalFailure({ suite, test, socket, chat, turn, error }: LateOriginalFailure): string {
  return `TRACE ORIGINAL LATE FAILURE ${suite} :: ${test} socket ${socket} chat ${chat} turn ${turn}: ${JSON.stringify(error)} (not gating)`;
}

// Reply positions are diagnostic, not a golden or a merge input.
const actionOrder = new WeakMap<object, ActionObservation[]>();

export function traceActionOrder(trace: Json | undefined): readonly ActionObservation[] {
  return isObject(trace) ? actionOrder.get(trace) ?? [] : [];
}

export function groupTrace(records: TraceRecord[], broadcastsOnly = false, excluded?: ExcludedFrames): Tests {
  const tests = new Map<string, Streams | BroadcastStreams>();
  const restartRefreshSockets = new Map<string, Set<string>>();
  const projections = new Map<string, ChatOrderProjection>();
  records.sort((a, b) => a.order - b.order);
  const terminalProjections = broadcastsOnly ? terminalStreamProjections(records) : undefined;
  for (const [index, { test, stream, group, socket, request, contractIds, afterControllerRestart, value }] of records.entries()) {
    if (stream === 'action-reply') continue;
    const streams = tests.get(test) ?? (broadcastsOnly
      ? { projection: PROJECTION_VERSION, broadcasts: {}, broadcastOrder: {}, chatOrder: {}, replyPayloads: {}, receiveOrder: {} }
      : { http: [], replies: [], broadcasts: {} });
    tests.set(test, streams);
    const socketId = String(socket ?? 1);
    const project = (chat: string | null, type: string, request?: string) => {
      if (!('chatOrder' in streams)) return;
      const projection = projections.get(test) ?? new ChatOrderProjection();
      projections.set(test, projection);
      const payload = contractIds && isObject(value) ? { ...value, ...contractIds } : value;
      projection.add({ socket: socketId, chat, type, payload, request });
      streams.chatOrder = projection.tracks;
    };
    const terminalProjection = terminalProjections?.get(index);
    if (stream === 'broadcasts' && group === RESTART_METADATA_REFRESH.group) {
      const received = restartRefreshSockets.get(test) ?? new Set<string>();
      restartRefreshSockets.set(test, received);
      const first = !received.has(socketId);
      received.add(socketId);
      if (first && afterControllerRestart && isObject(value) && Object.keys(value).length === 3
        && value.type === 'chat-list-refresh-requested' && value.chatId === null && value.reason === 'metadata-repaired') {
        if (excluded) excluded.restartMetadataRefresh++;
        continue;
      }
    }
    if (stream === 'broadcasts') {
      if (group === undefined) throw new Error(`A broadcast for ${test} has no chat/type group`);
      if ('broadcastOrder' in streams) {
        const [chat, type] = JSON.parse(group) as [string | null, string];
        (streams.receiveOrder[socketId] ??= []).push(receiveEvent(chat, type, value));
        project(chat, type);
        if (terminalProjection === null) continue;
        ((streams.broadcasts[group] ??= {})[socketId] ??= []).push(terminalProjection?.value ?? value);
        if (chat !== null && legacyChatOrderTypes.has(type)) ((streams.broadcastOrder[socketId] ??= {})[chat] ??= []).push({ type });
      } else (streams.broadcasts[group] ??= []).push(value);
    } else {
      if ('http' in streams) streams[stream].push(value);
      else if (stream === 'replies' && socket !== undefined && isObject(value) && typeof value.type === 'string') {
        const chat = typeof value.chatId === 'string' ? value.chatId : null;
        (streams.receiveOrder[socketId] ??= []).push(receiveEvent(chat, value.type, value));
        const requestId = request ?? (typeof value.clientRequestId === 'string' ? value.clientRequestId : undefined);
        project(chat, value.type, requestId);
        const { clientRequestId: _id, ...body } = value;
        if (value.type === 'ws-pong') delete body.sentAt;
        ((streams.replyPayloads[socketId] ??= {})[requestId ?? traceGroup(chat, value.type)] ??= []).push(body);
      }
    }
  }
  for (const projection of projections.values()) projection.finish();
  for (const [test, observations] of observedActionOrder(records)) {
    const trace = tests.get(test);
    if (trace) actionOrder.set(trace, observations);
  }
  return Object.fromEntries(tests);
}

function withoutLateOriginalFailures(suite: string, records: TraceRecord[], excluded?: ExcludedFrames): TraceRecord[] {
  const ended = new Set<string>();
  return records.sort((a, b) => a.order - b.order).filter(({ test, socket, stream, group, value, contractIds }) => {
    if (stream !== 'broadcasts' || socket === undefined || !isObject(value) || typeof value.chatId !== 'string') return true;
    const { type, chatId: chat, error } = value;
    if ((type !== 'agent-run-finished' && type !== 'agent-run-failed') || group !== traceGroup(chat, type)) return true;
    // The payload's {{uuid}} does not distinguish turns; the correlated raw alias does.
    const turn = contractIds?.turnId;
    if (!turn) return true;
    const key = JSON.stringify([test, socket, chat, turn]);
    if (type === 'agent-run-failed' && typeof error === 'string' && ended.has(key)) {
      if (excluded) (excluded.lateOriginalFailures ??= []).push({ suite, test, socket, chat, turn, error });
      return false;
    }
    ended.add(key);
    return true;
  });
}

export function readTraces(directory: string, ext: 'json', exclusions?: readonly TraceExclusion[]): Promise<Traces>;
export function readTraces(directory: string, ext: 'jsonl', broadcastsOnly?: boolean, excluded?: ExcludedFrames,
  controller?: TraceController): Promise<Traces>;
export async function readTraces(
  directory: string, ext: 'json' | 'jsonl', options: boolean | readonly TraceExclusion[] = false, excluded?: ExcludedFrames,
  controller?: TraceController,
): Promise<Traces> {
  const broadcastsOnly = options === true;
  const traces: Traces = new Map();
  const exists = await stat(directory).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!exists) return traces;
  const files = (await Array.fromAsync(new Bun.Glob(`**/*.{test,suite}.*.${ext}`).scan(directory))).sort();
  for (const file of files) {
    const text = await readFile(join(directory, file), 'utf8');
    const suite = file.slice(0, -ext.length - 1);
    if (ext === 'json') {
      const tests = decodeTraceTests(text);
      for (const [title, trace] of Object.entries(tests)) {
        if (isObject(trace) && typeof trace.projection === 'number'
          && Array.isArray(trace.unstableBroadcasts) && trace.unstableBroadcasts.length) {
          throw new Error(`Strict golden omits unstable broadcast groups: ${suite} > ${title}`);
        }
      }
      traces.set(suite, tests);
      continue;
    }
    let records = text.trimEnd().split('\n').map(line => JSON.parse(line) as TraceRecord);
    if (controller === 'original') records = withoutLateOriginalFailures(suite, records, excluded);
    // Applies to new and retained captures without rewriting their raw evidence.
    if (suite === PI_SCRIPTED_TOOLS_SUITE) {
      for (const record of records) {
        if (record.stream === 'broadcasts') record.value = normalizePiCodemodeWallTime(record.value);
      }
    }
    if (suite === CLAUDE_BACKGROUND_SETTLE_SUITE || suite === CLAUDE_SCRIPTED_MODEL_SUITE) {
      const normalize = suite === CLAUDE_BACKGROUND_SETTLE_SUITE ? normalizeClaudeCronTime : normalizeClaudeMalformedLatency;
      for (const record of records) if (record.stream !== 'http') record.value = normalize(record.value);
    }
    if (/^integration-tests\/tests\/server\/opencode-scripted-(queue|interrupt)\.test\.ts$/.test(suite)) {
      const byTest = new Map<string, Map<string, string>>();
      for (const record of records.sort((a, b) => a.order - b.order)) {
        const ids = byTest.get(record.test) ?? new Map<string, string>();
        byTest.set(record.test, ids);
        record.value = aliasRetainedOpenCodeTurnMarkers(record.value, ids);
      }
    }
    traces.set(suite, groupTrace(records, broadcastsOnly, excluded));
  }
  if (ext === 'json' && typeof options !== 'boolean') assertTraceGoldenExclusions(traces, options);
  return traces;
}

function stableJson(value: Json): string {
  if (isTraceStringDigest(value)) return `digest:${value.length}:${value.sha256}`;
  if (Array.isArray(value)) return `[${value.map(stableJson).join(',')}]`;
  if (isObject(value)) return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${stableJson(value[key])}`).join(',')}}`;
  return JSON.stringify(value);
}

// Structural and ordering differences are evidence, not wildcard candidates.
function unstable(left: Json | undefined, right: Json | undefined, path: string, strict: boolean): Difference | null {
  if (Object.is(left, right)) return null;
  const literalDifference = () => firstDifference(left, right, path) ?? (strict ? {
    path, kind: 'value' as const, expected: JSON.stringify(left) ?? '<missing>', actual: JSON.stringify(right) ?? '<missing>',
  } : null);
  if (left === undefined || right === undefined) return literalDifference();
  if (Array.isArray(left) && Array.isArray(right)) {
    if (left.length !== right.length) return firstDifference(left, right, path + '.length');
    const before = left.map(stableJson);
    const after = right.map(stableJson);
    const moved = before.findIndex((key, index) => key !== after[index]);
    const asSet = (values: string[]) => JSON.stringify([...values].sort());
    if (moved !== -1 && asSet(before) === asSet(after)) {
      return { path: childPath(path, moved), kind: 'order', expected: before[moved], actual: after[moved] };
    }
    for (let i = 0; i < left.length; i++) {
      const difference = unstable(left[i], right[i], childPath(path, i), strict);
      if (difference) return difference;
    }
    return null;
  }
  if (isObject(left) && isObject(right)) {
    for (const key of keys(left, right)) {
      const a = Object.hasOwn(left, key) ? left[key] : undefined;
      const b = Object.hasOwn(right, key) ? right[key] : undefined;
      const field = childPath(path, key);
      const discriminant = key === 'type' || key === 'status' || key === 'method' || path.endsWith('.request') && key === 'path';
      const difference = !strict && discriminant && !isObject(a) && !isObject(b)
        ? firstDifference(a, b, field) : unstable(a, b, field, strict);
      if (difference) return difference;
    }
    return null;
  }
  if (Array.isArray(left) || Array.isArray(right) || isObject(left) || isObject(right)
    || typeof left !== typeof right || left === null || right === null || typeof left === 'boolean') {
    return literalDifference();
  }
  if (strict && !variableTraceLeaf(path, left, right)) {
    return literalDifference();
  }
  return null;
}

const keys = (a: object, b: object) => [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
const suites = (...runs: Traces[]) => [...new Set(runs.flatMap((run) => [...run.keys()]))].sort();

export interface TraceDifference {
  suite: string;
  test: string;
  difference: Difference;
}

function differing(samples: (Json | undefined)[], path = '$', strict = false): Difference | null {
  for (let i = 1; i < samples.length; i++) {
    for (let j = 0; j < i; j++) {
      const difference = unstable(samples[j], samples[i], path, strict);
      if (difference) return difference;
    }
  }
  return null;
}

function withoutGroups(sample: Json | undefined, groups: ReadonlySet<string>): Json | undefined {
  if (!isObject(sample) || !isObject(sample.broadcasts) || !groups.size) return sample;
  const excluded = (group: string) => groups.has(group)
    || group.endsWith(',"independent-transcript-notices"]')
      && groups.has(group.replace(/,"independent-transcript-notices"\]$/, ',"chat-messages"]'));
  const projected: Record<string, Json> = {
    ...sample, broadcasts: Object.fromEntries(Object.entries(sample.broadcasts).filter(([key]) => !excluded(key))),
  };
  if (isObject(sample.receiveOrder)) {
    projected.receiveOrder = Object.fromEntries(Object.entries(sample.receiveOrder).flatMap<[string, Json]>(([socket, events]) => {
      if (!Array.isArray(events)) return [[socket, events]];
      const retained = events.filter(event => {
        if (!Array.isArray(event)) return true;
        const [chat, type] = event;
        return (chat !== null && typeof chat !== 'string') || typeof type !== 'string' || !groups.has(traceGroup(chat, type));
      });
      return retained.length ? [[socket, retained]] : [];
    }));
  }
  for (const field of ['chatOrder', 'replyPayloads'] as const) {
    const filter = (node: Json, depth: number): Json | undefined => {
      if (depth === 0 && Array.isArray(node)) {
        const retained = node.filter(event => {
          if (!isObject(event) || typeof event.type !== 'string') return true;
          const chat = field === 'chatOrder' ? event.chat : event.chatId;
          return !groups.has(traceGroup(typeof chat === 'string' ? chat : null, event.type));
        });
        return retained.length ? retained : undefined;
      }
      if (!isObject(node)) return node;
      const entries = Object.entries(node).flatMap(([key, child]) => {
        const retained = filter(child, depth - 1);
        return retained === undefined ? [] : [[key, retained]];
      });
      return entries.length ? Object.fromEntries(entries) : undefined;
    };
    const node = sample[field];
    if (node !== undefined) projected[field] = filter(node, field === 'chatOrder' ? 3 : 2) ?? {};
  }
  for (const field of ['broadcastOrder'] as const) {
    const bySocket = sample[field];
    if (!isObject(bySocket)) continue;
    projected[field] = Object.fromEntries(Object.entries(bySocket).flatMap<[string, Json]>(([socket, chats]) => {
      if (!isObject(chats)) return [[socket, chats]];
      const kept = Object.entries(chats).flatMap<[string, Json]>(([chat, order]) => {
        if (!Array.isArray(order)) return [[chat, order]];
        const retained = order.filter(event => !isObject(event) || typeof event.type !== 'string' || !groups.has(traceGroup(chat, event.type)));
        return retained.length ? [[chat, retained]] : [];
      });
      return kept.length ? [[socket, Object.fromEntries(kept)]] : [];
    }));
  }
  return projected;
}

function withoutPaths(sample: Json | undefined, paths: ReadonlySet<string> | undefined, path = '$'): Json | undefined {
  if (!paths?.size) return sample;
  if (paths.has(path)) return undefined;
  if (Array.isArray(sample)) {
    return sample.map((item, index) => withoutPaths(item, paths, childPath(path, index)) ?? null);
  }
  if (!isObject(sample)) return sample;
  return Object.fromEntries(Object.entries(sample).flatMap(([key, item]) => {
    const value = withoutPaths(item, paths, childPath(path, key));
    return value === undefined ? [] : [[key, value]];
  }));
}

function withoutFields(sample: Json | undefined, fields: readonly string[]): Json | undefined {
  if (!isObject(sample) || !fields.some(field => Object.hasOwn(sample, field))) return sample;
  const streams = { ...sample };
  for (const field of fields) delete streams[field];
  return streams;
}

function suiteExclusions(exclusions: readonly TraceExclusion[], suite: string) {
  const tests = new Map<string, string>();
  const unstableOriginal = new Map<string, string>();
  const groups = new Map<string, string>();
  const paths = new Map<string, Set<string>>();
  for (const entry of exclusions) {
    if (entry.suite !== suite) continue;
    if (isUnstableOriginal(entry)) unstableOriginal.set(entry.test, entry.reason);
    else if ('test' in entry && entry.path !== undefined) {
      const omitted = paths.get(entry.test) ?? new Set<string>();
      omitted.add(entry.path);
      paths.set(entry.test, omitted);
    } else if ('test' in entry) tests.set(entry.test, entry.reason);
    else groups.set(traceGroup(entry.chat, entry.type), entry.reason);
  }
  return { tests, unstableOriginal, groups, paths };
}

function stableStreams(
  samples: (Json | undefined)[],
  declaredGroups: ReadonlyMap<string, string>,
  report: (difference: Difference) => void,
): { values: (Json | undefined)[]; excluded: Json[] } {
  const broadcasts = samples.map((value) => isObject(value) && isObject(value.broadcasts) ? value.broadcasts : {});
  const omitted = new Set(declaredGroups.keys());
  const excluded: Json[] = [];
  for (const group of [...new Set(broadcasts.flatMap((value) => Object.keys(value)))].sort()) {
    if (omitted.has(group)) continue;
    const path = childPath('$.broadcasts', group);
    const difference = differing(broadcasts.map((value) => Object.hasOwn(value, group) ? value[group] : undefined), path);
    if (!difference) continue;
    report(difference);
    excluded.push({ group, path: difference.path, kind: difference.kind });
    omitted.add(group);
  }
  return { values: samples.map((value) => withoutGroups(value, omitted)), excluded };
}

function mergeSamples(samples: Json[]): Json {
  const [first, ...rest] = samples;
  if (Array.isArray(first)) return first.map((_, i) => mergeSamples(samples.map((value) => (value as Json[])[i])));
  if (isObject(first)) return Object.fromEntries(Object.keys(first).sort().map((key) => [
    key, mergeSamples(samples.map((value) => (value as typeof first)[key])),
  ]));
  const merged = rest.reduce((pattern, value) => firstDifference(pattern, value) ? mergeRecordings(pattern, value) : pattern, first!);
  return samples.every((sample) => !firstDifference(merged, sample)) ? merged : '[..]';
}

export function mergeTraces(runs: [Traces, Traces, ...Traces[]], exclusions: readonly TraceExclusion[] = []): {
  golden: Traces;
  problems: TraceDifference[];
  noise: string[];
  unstableBroadcasts: TraceDifference[];
} {
  const golden: Traces = new Map();
  const problems: TraceDifference[] = [];
  const noise: string[] = [];
  const unstableBroadcasts: TraceDifference[] = [];
  for (const suite of suites(...runs)) {
    const declarations = suiteExclusions(exclusions, suite);
    const sampleTests = runs.map((run) => run.get(suite) ?? {});
    const tests = new Map<string, Json>();
    for (const test of [...new Set(sampleTests.flatMap((sample) => Object.keys(sample)))].sort()) {
      if (declarations.tests.has(test) || declarations.unstableOriginal.has(test)) continue;
      const paths = declarations.paths.get(test);
      // Recording the legacy streams does not opt a title into either additional projection.
      const samples = sampleTests.map((sample) =>
        withoutPaths(withoutFields(Object.hasOwn(sample, test) ? sample[test] : undefined,
          ['receiveOrder', 'chatOrder', 'replyPayloads', 'projection']), paths));
      const aligned = alignPiCompactionEstimates(suite, samples);
      if (aligned.difference) { problems.push({ suite, test, difference: aligned.difference }); continue; }
      const streams = stableStreams(aligned.values, declarations.groups, (difference) => unstableBroadcasts.push({ suite, test, difference }));
      const difference = differing(streams.values);
      if (difference) {
        problems.push({ suite, test, difference });
        continue;
      }
      const merged = mergeSamples(streams.values as Json[]);
      const value = streams.excluded.length && isObject(merged)
        ? { ...merged, unstableBroadcasts: streams.excluded }
        : merged;
      tests.set(test, value);
      for (const path of wildcardPaths(value)) noise.push(`${suite} > ${test} at ${path}`);
    }
    golden.set(suite, Object.fromEntries(tests));
  }
  return { golden, problems, noise, unstableBroadcasts };
}

// A strict golden records the client-dependent order, so it names the projection that produced it.
export function isStrictGolden(trace: Json | undefined): boolean {
  return isObject(trace) && (Object.hasOwn(trace, 'chatOrder') || Object.hasOwn(trace, 'receiveOrder'));
}

// A golden recorded by an older projection, or before the stamp existed, lacks tracks a native capture now
// has. Comparing it would report every such track, so it is re-recorded instead.
export function staleGolden(trace: Json | undefined): { found: number | null } | undefined {
  if (!isStrictGolden(trace) || isObject(trace) && trace.projection === PROJECTION_VERSION) return undefined;
  return { found: isObject(trace) && typeof trace.projection === 'number' ? trace.projection : null };
}

// Collapses the re-publications of one trace, so runs that differ only in how often the original repeated a
// value share one contract.
function collapseRepublications(value: Json | undefined, path: readonly string[], trace: Record<string, Json>): Json | undefined {
  if (Array.isArray(value)) return withoutRepublications(value, republicationKey(value, path, trace), republicationRule(path)).retained;
  if (!isObject(value)) return value;
  return Object.fromEntries(Object.entries(value).map(([key, child]) => [key, collapseRepublications(child, [...path, key], trace)])) as Json;
}

// Merges recordings of the same shape into one expectation, keeping the first recording's key order.
function mergedAcross(values: readonly Json[]): Json {
  const [first, ...rest] = values;
  const merged = rest.reduce((pattern, value) => firstDifference(pattern, value) ? mergeRecordings(pattern, value) : pattern, first!);
  return values.every(value => !firstDifference(merged, value)) ? merged : mergeSamples([...values]);
}

// Adds the order projections to a merged legacy golden. Re-publications are collapsed before the runs are
// compared. As with the legacy streams, a value the runs disagree on becomes a wildcard. A title keeps only
// the legacy streams when its frames or their order differ between runs, since no one sequence is then its
// contract.
export function strictGolden(samples: readonly Traces[], legacyTraces: Traces): { golden: Traces; unstable: TraceDifference[]; noise: string[] } {
  const golden: Traces = new Map();
  const unstable: TraceDifference[] = [];
  const noise: string[] = [];
  for (const [suite, tests] of legacyTraces) {
    const recorded: Tests = {};
    for (const [test, legacy] of Object.entries(tests)) {
      const { values: captured, difference: estimates } = alignPiCompactionEstimates(suite, samples.map(run => run.get(suite)?.[test]));
      if (estimates) {
        unstable.push({ suite, test, difference: estimates });
        recorded[test] = legacy;
        continue;
      }
      const complete = isObject(legacy) && captured.every(trace => isObject(trace) && isObject(trace.chatOrder) && isObject(trace.receiveOrder));
      if (!complete) {
        recorded[test] = legacy;
        continue;
      }
      // Every capture passed the checks above, so each is an object with the order projections.
      const traces = captured as Record<string, Json>[];
      const sample = traces[0]!;
      const collapsed = (field: string): Json[] => traces.map(trace => collapseRepublications(trace[field], [field], trace) ?? null);
      let orders = collapsed('chatOrder');
      let difference = differing(orders, '$.chatOrder', true);
      if (difference) {
        difference = differing(orders.map(order => comparableTerminalOrder(order, legacy.broadcasts)), '$.chatOrder', true);
        if (!difference) {
          // A strict golden still stores representative raw chunk coordinates.
          const representative = orders[0]!;
          orders = orders.map(order => comparableTerminalOrder(order, legacy.broadcasts, representative));
        }
      }
      const replies = collapsed('replyPayloads');
      difference ??= differing(replies, '$.replyPayloads', true);
      if (difference) {
        unstable.push({ suite, test, difference });
        recorded[test] = legacy;
        continue;
      }
      const streams: Json = { ...legacy };
      // A broadcast group that the runs disagree on only by re-publications is compared like the others.
      const groups = (Array.isArray(legacy.unstableBroadcasts) ? legacy.unstableBroadcasts : []).flatMap(entry =>
        isObject(entry) && typeof entry.group === 'string' ? [entry.group] : []);
      const stable = new Map<string, Json[]>();
      const rescued = new Set<string>();
      let scoped: (Json | undefined)[] | undefined;
      const groupValues = (group: string) => traces.map(trace => collapseRepublications(
        isObject(trace.broadcasts) ? trace.broadcasts[group] : undefined, ['broadcasts', group], trace));
      const preserved = isObject(legacy.broadcasts) ? legacy.broadcasts : {};
      let unstableNotification: Difference | null = null;
      for (const [group, payload] of Object.entries(preserved)) {
        // The legacy merge may have wildcarded an otherwise stable group's payload.
        if (!wildcardPaths(payload).length && broadcastType(['broadcasts', group, 'socket']) !== coalescedReviewInvalidation) continue;
        const values = groupValues(group);
        const path = childPath('$.broadcasts', group);
        if (broadcastType(['broadcasts', group, 'socket']) === coalescedReviewInvalidation) {
          unstableNotification ??= differingReviewInvalidations(values, path);
          if (wildcardPaths(payload).length && !unstableNotification) stable.set(group, [values[0]!]);
        } else {
          unstableNotification ??= differing(values, path, true);
        }
      }
      for (const group of groups) {
        const type = broadcastType(['broadcasts', group, 'socket']);
        if (type === 'chat-messages') {
          scoped ??= traces.map(trace => scopedPayloads(trace).projected);
          const [chat] = JSON.parse(group) as [string];
          const replacements = new Map<string, Json[]>();
          let difference: Difference | null = null;
          for (const projectedGroup of [group, traceGroup(chat, 'independent-transcript-notices')]) {
            const frames = scoped.map(trace => isObject(trace) && isObject(trace.broadcasts)
              ? trace.broadcasts[projectedGroup] ?? null : null);
            difference ??= differing(frames, childPath('$.broadcasts', projectedGroup), true);
            if (frames.some(frame => frame !== null)) replacements.set(projectedGroup, frames);
          }
          if (difference) unstableNotification ??= difference;
          else {
            rescued.add(group);
            for (const [key, frames] of replacements) stable.set(key, frames);
          }
          continue;
        }
        const payloads = groupValues(group).map(payload => payload ?? null);
        const path = childPath('$.broadcasts', group);
        if (type === coalescedReviewInvalidation) {
          const difference = differingReviewInvalidations(payloads, path);
          if (difference) unstableNotification ??= difference;
          else { rescued.add(group); stable.set(group, [payloads[0]!]); }
          continue;
        }
        const unordered = type !== undefined && orderFreeFrame(type);
        const ordered = unordered ? payloads.map(payload => isObject(payload)
          ? Object.fromEntries(Object.entries(payload).map(([socket, frames]) => [socket,
            Array.isArray(frames) ? [...frames].sort((left, right) => stableJson(left).localeCompare(stableJson(right))) : frames,
          ])) as Json : payload) : payloads;
        const difference = differing(ordered, path, true);
        if (!difference) { rescued.add(group); stable.set(group, ordered); }
        else unstableNotification ??= difference;
      }
      if (Array.isArray(legacy.unstableBroadcasts) && legacy.unstableBroadcasts.length !== rescued.size) {
        unstableNotification ??= {
          path: '$.unstableBroadcasts', kind: 'value', expected: 'every broadcast group is compared',
          actual: 'unresolved broadcast group',
        };
      }
      if (unstableNotification) {
        unstable.push({ suite, test, difference: unstableNotification });
        recorded[test] = legacy;
        continue;
      }
      if (stable.size || rescued.size) {
        const broadcasts = isObject(legacy.broadcasts) ? { ...legacy.broadcasts } : {};
        for (const [group, payloads] of stable) broadcasts[group] = mergedAcross(payloads);
        streams.broadcasts = broadcasts;
        delete streams.unstableBroadcasts;
      }
      recorded[test] = { projection: PROJECTION_VERSION, ...streams, chatOrder: mergedAcross(orders),
        receiveOrder: sample.receiveOrder, replyPayloads: mergedAcross(replies) };
      for (const path of wildcardPaths(recorded[test])) noise.push(`${suite} > ${test} at ${path}`);
    }
    golden.set(suite, recorded);
  }
  return { golden, unstable, noise };
}

function tokenView(trace: Json | undefined): Record<string, Json> {
  const scoped = scopedPayloads(trace).projected;
  if (!isObject(scoped)) return {};
  return Object.fromEntries(['broadcasts', 'replyPayloads', 'chatOrder'].map(field =>
    [field, collapseRepublications(scoped[field], [field], scoped) ?? null]));
}

function bindTraceTokens(expected: Record<string, Json>, actual: Record<string, Json>,
  anchors: ReturnType<typeof readTokenAnchors>): [Record<string, Json>, Record<string, Json>] {
  const view = alignTokenView(tokenView(expected), tokenView(actual), anchors);
  const bound = applyTraceTokens(actual, view, anchors);
  return [collapseNeutralAliases(expected, bound.neutralAliases), bound.trace];
}

/** Prepares the unfurled settings payloads using the strict comparator's path omissions and aliases. */
export function unfurledTracePayloads(suite: string, title: string, expected: Json, actual: Json | undefined,
  exclusions: readonly TraceExclusion[]): [Json | undefined, Json | undefined] {
  const paths = suiteExclusions(exclusions, suite).paths.get(title);
  const anchors = isObject(expected) ? readTokenAnchors(expected.tokenAnchors) : [];
  const before = normalizeFixtureToolPaths(suite, withoutPaths(withoutFields(expected, ['tokenAnchors']), paths));
  const after = normalizeFixtureToolPaths(suite, withoutPaths(actual, paths));
  return anchors.length && isObject(before) && isObject(after) ? bindTraceTokens(before, after, anchors) : [before, after];
}

function searchStatusGroup(trace: Json | undefined): Json | undefined {
  return isObject(trace) && isObject(trace.broadcasts) ? trace.broadcasts[SEARCH_STATUS_GROUP] : undefined;
}

export function recordStrictTraces(runs: [Traces, Traces, ...Traces[]], exclusions: readonly TraceExclusion[] = [],
  rebuildProgress: readonly SearchRebuildProgress[] = []) {
  const delegated = (traces: Traces) => traces.get(DELEGATED_INTERRUPTION_SUITE)?.[DELEGATED_INTERRUPTION_TITLE];
  const originals = runs.map(delegated);
  const observers = originals.some(trace => trace !== undefined) ? delegatedObservers(originals) : undefined;
  const delegatedProblems = (trace: Json | undefined, side: string): TraceDifference[] => observers === undefined ? []
    : delegatedInterruptionProblems(trace, observers, side).map(difference => ({
      suite: DELEGATED_INTERRUPTION_SUITE, test: DELEGATED_INTERRUPTION_TITLE, difference,
    }));
  const rejected = (problems: TraceDifference[]) => ({ golden: new Map<string, Tests>(), problems, noise: [], unstableBroadcasts: [], unstable: [] });
  const invalidOriginals = originals.flatMap((trace, run) => delegatedProblems(trace, `original sample ${run + 1}`));
  if (invalidOriginals.length) return rejected(invalidOriginals);

  // Assess the raw runs because the merge can omit a differing group.
  const progressProblems: TraceDifference[] = [];
  for (const run of runs) {
    for (const [suite, tests] of run) {
      const declared = suiteExclusions(exclusions, suite);
      if (declared.groups.has(SEARCH_STATUS_GROUP)) continue;
      for (const [test, trace] of Object.entries(tests)) {
        if (declared.tests.has(test) || declared.unstableOriginal.has(test) || declared.paths.get(test)?.size
          || !isStrictGolden(trace) || staleGolden(trace)) continue;
        const declaration = rebuildProgress.find(entry => entry.suite === suite && entry.test === test);
        const difference = recordedSearchRebuildProblem(trace, declaration);
        if (difference) progressProblems.push({ suite, test, difference });
      }
    }
  }
  const merged = mergeTraces(runs, exclusions);
  const strict = strictGolden(runs, merged.golden);
  const unstable: TraceDifference[] = [];
  for (const issue of strict.unstable) {
    const { suite, test } = issue;
    const raw = runs.map(run => run.get(suite)?.[test]);
    if (!raw.every(isObject)) { unstable.push(issue); continue; }
    const declarations = suiteExclusions(exclusions, suite);
    const groups = new Set(declarations.groups.keys());
    const paths = declarations.paths.get(test);
    const representative = raw[0]!;
    if (!groups.size && !paths?.size && isStrictGolden(representative) && isObject(representative.broadcasts)
      && Object.hasOwn(representative.broadcasts, SEARCH_STATUS_GROUP)) {
      const samples = raw.map(trace => new Map([[suite, { [test]: trace }]]));
      const comparisons = samples.map(trace => compareTraces(samples[0]!, trace, [], exclusions, rebuildProgress));
      if (comparisons.some(result => result.acceptedRebuildProgress.length)
        && comparisons.every(result => result.total === 1 && !result.problems.length && !result.stale.length)) {
        // The raw representative retains its status samples in all three streams.
        strict.golden.get(suite)![test] = representative;
        continue;
      }
    }
    const views = raw.map(trace => tokenView(withoutPaths(withoutGroups(trace, groups), paths)));
    const { anchors, neutralRuns, traces } = learnTraceTokens(raw, views.map(view => alignTokenView(views[0]!, view)));
    if (!anchors.length) { unstable.push(issue); continue; }
    // A run where two case variants become identical cannot supply their template.
    // Replay it against the result instead, with no allowances beyond the ordinary gate.
    const [first, second, ...rest] = traces.filter((_, run) => !neutralRuns.has(run)).map(trace => new Map([[suite, { [test]: trace }]]));
    if (!first) { unstable.push(issue); continue; }
    const samples: [Traces, Traces, ...Traces[]] = [first, second ?? first, ...rest];
    const retry = mergeTraces(samples, exclusions);
    const recorded = strictGolden(samples, retry.golden);
    const golden = recorded.golden.get(suite)?.[test];
    const problem = retry.problems[0] ?? recorded.unstable[0];
    if (problem || !isObject(golden) || golden.projection !== PROJECTION_VERSION) {
      unstable.push(problem ?? issue);
      continue;
    }
    const previous = merged.golden.get(suite)?.[test];
    const excluded = isObject(previous) && Array.isArray(previous.unstableBroadcasts) ? previous.unstableBroadcasts : [];
    const missing = (Array.isArray(golden.unstableBroadcasts) ? golden.unstableBroadcasts : []).some(entry =>
      isObject(entry) && !excluded.some(group => isObject(group) && group.group === entry.group));
    if (missing) { unstable.push(issue); continue; }
    const reference = tokenView(withoutPaths(withoutGroups(golden, groups), paths));
    const tokenAnchors = storedTokenAnchors(reference, anchors);
    if (!tokenAnchors) { unstable.push(issue); continue; }
    const candidate = { ...golden, tokenAnchors };
    if (raw.some((trace, run) => neutralRuns.has(run) ? compareTraces(new Map([[suite, { [test]: candidate }]]),
      new Map([[suite, { [test]: trace }]]), [], exclusions, rebuildProgress).problems.length > 0
      : stableJson(applyTraceTokens(trace, alignTokenView(reference, views[run]!, tokenAnchors), tokenAnchors).trace)
        !== stableJson(traces[run]!))) {
      unstable.push(issue);
      continue;
    }
    strict.golden.get(suite)![test] = candidate;
  }
  const searchPath = childPath('$.broadcasts', SEARCH_STATUS_GROUP);
  const searchOrderPath = childPath('$.chatOrder', 'transcript-search-status');
  const statusOrder = (trace: Json | undefined) =>
    isObject(trace) && isObject(trace.chatOrder) ? trace.chatOrder['transcript-search-status'] : undefined;
  const rejectedSearch = new Set<string>();
  for (const [suite, tests] of strict.golden) {
    const declared = suiteExclusions(exclusions, suite);
    if (declared.groups.has(SEARCH_STATUS_GROUP)) continue;
    for (const [test, mergedTrace] of Object.entries(tests)) {
      const paths = declared.paths.get(test);
      const raw = runs.map(run => run.get(suite)?.[test]);
      const scoped = raw.map(trace => withoutPaths(trace, paths));
      const broadcasts = scoped.map(searchStatusGroup);
      if (!broadcasts.some(value => value !== undefined)) continue;
      const disagreement = differing(broadcasts, searchPath, true) ?? differing(scoped.map(statusOrder), searchOrderPath, true);
      if (!disagreement && !isStrictGolden(mergedTrace)) continue;
      const incomplete = { suite, test, difference: disagreement ?? {
        path: searchPath, kind: 'value' as const, expected: 'a literal strict status representative', actual: 'no matching representative',
      } };
      let representative = mergedTrace;
      const firstBroadcasts = searchStatusGroup(raw[0]);
      const firstOrder = statusOrder(raw[0]);
      if (!paths?.size && isObject(mergedTrace) && isObject(mergedTrace.broadcasts) && isObject(mergedTrace.chatOrder)
        && searchStatusGroup(mergedTrace) !== undefined && firstBroadcasts !== undefined && firstOrder !== undefined) {
        // The stored receive order is literal, so its status projections must use the same sample.
        representative = {
          ...mergedTrace,
          broadcasts: { ...mergedTrace.broadcasts, [SEARCH_STATUS_GROUP]: firstBroadcasts },
          chatOrder: { ...mergedTrace.chatOrder, 'transcript-search-status': firstOrder },
        };
      }
      let problem: TraceDifference | undefined = incomplete;
      const keptBroadcasts = searchStatusGroup(representative);
      const keptOrder = statusOrder(representative);
      if (isStrictGolden(representative) && keptBroadcasts !== undefined && keptOrder !== undefined
        && (!disagreement || (!wildcardPaths(keptBroadcasts).length && !wildcardPaths(keptOrder).length))) {
        problem = undefined;
        const golden = new Map([[suite, { [test]: representative }]]);
        for (const trace of raw) {
          if (trace === undefined) { problem = incomplete; break; }
          const comparison = compareTraces(golden, new Map([[suite, { [test]: trace }]]), [], exclusions, rebuildProgress);
          if (comparison.total !== 1 || comparison.stale.length) { problem = incomplete; break; }
          if (comparison.problems.length) { problem = comparison.problems[0]; break; }
        }
      }
      if (problem) {
        rejectedSearch.add(JSON.stringify([suite, test]));
        if (!progressProblems.some(issue => issue.suite === suite && issue.test === test)) progressProblems.push(problem);
      } else tests[test] = representative;
    }
  }
  const invalidRepresentative = delegatedProblems(delegated(strict.golden), 'strict representative');
  if (invalidRepresentative.length) return rejected(invalidRepresentative);

  const noise = [...strict.golden].flatMap(([suite, tests]) => Object.entries(tests).flatMap(([test, trace]) =>
    wildcardPaths(trace).map(path => `${suite} > ${test} at ${path}`)));
  return { ...merged, ...strict, problems: [...progressProblems, ...merged.problems], unstable, noise,
    unstableBroadcasts: merged.unstableBroadcasts.filter(({ suite, test, difference }) => !isStrictGolden(strict.golden.get(suite)?.[test])
      && !(rejectedSearch.has(JSON.stringify([suite, test])) && (difference.path === searchPath || difference.path.startsWith(`${searchPath}[`)))) };
}

export async function writeTraces(directory: string, traces: Traces): Promise<void> {
  for (const [suite, tests] of traces) {
    const file = join(directory, `${suite}.json`);
    await mkdir(dirname(file), { recursive: true, mode: 0o700 });
    await writeFile(file, serializeTraceTests(tests), { mode: 0o600 });
  }
}

export const RAW_TRACES_VARIABLE = 'GARCON_PARITY_RAW_TRACES';
export const RAW_CAPTURE_PROOF = 'capture.json';

export async function readRawCaptureEvidence(trace: string, junit: string) {
  const launchLog = `${junit}.launches`;
  const [report, launches] = await Promise.all([readFile(junit), readFile(launchLog).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') throw new Error(`Missing retained launch log ${launchLog}`);
    throw error;
  })]);
  const traceHash = createHash('sha256');
  const paths = (await Array.fromAsync(new Bun.Glob('**/*.{test,suite}.*.jsonl').scan(trace))).sort();
  for (const file of paths) {
    const hash = createHash('sha256');
    for await (const chunk of createReadStream(join(trace, file))) hash.update(chunk);
    traceHash.update(JSON.stringify([file, hash.digest('hex')]) + '\n');
  }
  const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
  return { xml: report.toString('utf8'), launchLog: launches.toString('utf8'), traceFiles: paths.length, digests: {
    launchLogSha256: sha256(launches), junitSha256: sha256(report), traceSha256: traceHash.digest('hex'),
  } };
}

// Keeps a sample's raw capture when GARCON_PARITY_RAW_TRACES names a directory. Each capture lands in
// <directory>/<lane>/<suite>/<stack>-<sample>/ as the trace tree beside its JUnit report, so a golden can
// be projected again with a later projection without running the suite again.
export async function retainRawCapture(
  lane: Lane, suite: string, stack: readonly string[], sample: string, trace: string, junit: string,
  rejection?: string, options: { allowEmpty?: boolean } = {},
): Promise<string | undefined> {
  const root = process.env[RAW_TRACES_VARIABLE];
  if (!root) return undefined;
  const name = stack.length > 0 && stack.every(part => part === stack[0]) ? stack[0]! : stack.join('-');
  const directory = join(root, lane, suite, `${name}-${sample}`);
  await rm(directory, { recursive: true, force: true });
  await mkdir(directory, { recursive: true, mode: 0o700 });
  const copy = (source: string, target: string, recursive = false) => cp(source, target, { recursive }).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT' || rejection === undefined) throw error;
  });
  const manifest = join(directory, RAW_CAPTURE_PROOF);
  // An interrupted copy must not look like a legacy sample with a standalone log.
  await writeFile(manifest, JSON.stringify({ rejection: rejection ?? 'Capture proof not completed' }), { mode: 0o600 });
  const keptTrace = join(directory, 'trace');
  const keptJunit = join(directory, basename(junit));
  await copy(trace, keptTrace, true);
  await copy(junit, keptJunit);
  const logged = await cp(`${junit}.launches`, `${keptJunit}.launches`).then(() => true, (error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return false;
    throw error;
  });
  if (rejection === undefined && logged) {
    const { digests, traceFiles } = await readRawCaptureEvidence(keptTrace, keptJunit);
    if (traceFiles || options.allowEmpty) await writeFile(manifest, JSON.stringify(digests), { mode: 0o600 });
  }
  return directory;
}

export function assertTraceGoldenExclusions(goldens: Traces, exclusions: readonly TraceExclusion[]): void {
  const pathless: string[] = [];
  for (const entry of exclusions) {
    if (isUnstableOriginal(entry) && Object.hasOwn(goldens.get(entry.suite) ?? {}, entry.test)) {
      throw new Error(`Unstable original trace still has a golden: ${entry.suite} > ${entry.test}`);
    }
    if ('test' in entry && entry.path === undefined && isStrictGolden(goldens.get(entry.suite)?.[entry.test])) {
      pathless.push(`${entry.suite} > ${entry.test}`);
    }
  }
  if (pathless.length) throw new Error(`Strict goldens have test-level exclusions:\n${pathless.join('\n')}`);
}

export type ReceiveOrderObservation = TraceDifference & {
  kind: 'accepted interleaving' | 'contract also differs' | 'chatOrder not recorded' | 'frame inventory differs';
};

function receiveInventory(order: Json | undefined): Json | undefined {
  if (!isObject(order)) return;
  return Object.fromEntries(Object.entries(order).map(([socket, events]) =>
    [socket, Array.isArray(events) ? events.map(event => JSON.stringify(event)).sort() : events]));
}

function replyInventory(order: Json | undefined): Json | undefined {
  if (!isObject(order)) return;
  return Object.fromEntries(Object.entries(order).flatMap(([socket, events]) => {
    if (!Array.isArray(events)) return [];
    const replies = events.filter(event => Array.isArray(event) && typeof event[1] === 'string' && replyTypes.has(event[1]));
    return replies.length ? [[socket, replies.map(event => JSON.stringify(event)).sort()]] : [];
  }));
}

type FreeFrameCount = { suite: string; test: string; socket: string; group: string; expected: number; actual: number };

function scopedPayloads(sample: Json | undefined): { projected: Json | undefined; notices: boolean } {
  if (!isObject(sample) || !isObject(sample.broadcasts)) return { projected: sample, notices: false };
  let notices = false;
  const broadcasts = { ...sample.broadcasts };
  for (const [group, value] of Object.entries(sample.broadcasts)) {
    let identity: unknown;
    try { identity = JSON.parse(group); } catch { continue; }
    if (!Array.isArray(identity) || !isObject(value) || typeof identity[1] !== 'string') continue;
    const [chat, type] = identity;
    if (type.startsWith('terminal-')) {
      const terminal = (frame: Json) => {
        if (!isObject(frame)) return '';
        return JSON.stringify([isObject(frame.terminal) ? frame.terminal.terminalId : frame.terminalId, frame.attachmentId]);
      };
      broadcasts[group] = Object.fromEntries(Object.entries(value).map(([socket, frames]) => [socket,
        Array.isArray(frames) ? [...frames].sort((a, b) => terminal(a).localeCompare(terminal(b))) : frames,
      ]));
    } else if (type === 'chat-messages' && typeof chat === 'string') {
      const rows: Record<string, Json> = {};
      const noticesBySocket: Record<string, Json> = {};
      for (const [socket, frames] of Object.entries(value)) {
        if (!Array.isArray(frames)) { rows[socket] = frames; continue; }
        const projector = new NoticeRows();
        const kept: Json[] = [];
        const independent: Json[] = [];
        for (const frame of frames) {
          if (!isObject(frame)) { kept.push(frame); continue; }
          const projected = projector.project(frame);
          if (projected.rows !== undefined) kept.push(projected.rows);
          if (projected.notices) independent.push(...projected.notices);
        }
        if (kept.length) rows[socket] = kept;
        if (independent.length) noticesBySocket[socket] = independent;
      }
      if (Object.keys(rows).length === 0) delete broadcasts[group];
      else broadcasts[group] = rows;
      if (Object.keys(noticesBySocket).length > 0) {
        broadcasts[traceGroup(chat, 'independent-transcript-notices')] = noticesBySocket;
        notices = true;
      }
    }
  }
  return { projected: { ...sample, broadcasts }, notices };
}

const coalescedReviewInvalidation = 'pull-request-reviews-invalidated';

function finalReviewSnapshot(trace: Json | undefined) {
  if (!isObject(trace) || !Array.isArray(trace.http)) return;
  for (let index = trace.http.length - 1; index >= 0; index--) {
    const exchange = trace.http[index];
    if (!isObject(exchange) || !isObject(exchange.request) || exchange.request.method !== 'GET'
      || exchange.request.path !== '/api/v1/pull-request-reviews' || exchange.status !== 200
      || !isObject(exchange.body) || exchange.body.kind !== 'json' || !isObject(exchange.body.value)) continue;
    const revision = exchange.body.value.revision;
    return typeof revision === 'number' && Number.isSafeInteger(revision)
      ? { index, revision, http: trace.http, exchange, body: exchange.body, snapshot: exchange.body.value } : undefined;
  }
}

// Revisions belong to one run. The full trace can check freshness against its
// final GET; broadcast-only traces rely on the suite's HTTP state assertions.
function compareReviewInvalidations(original: Json[], candidate: Json[], path: string,
  originalRevision?: number, candidateRevision?: number): Difference | null {
  if (!original.length || !candidate.length) return firstDifference(original, candidate, path);
  const shared = withoutFields(original[0], ['revision']);
  for (const [series, final] of [[original, originalRevision], [candidate, candidateRevision]] as const) {
    let previous = -1;
    for (const [index, frame] of series.entries()) {
      const at = childPath(path, index);
      const revision = isObject(frame) ? frame.revision : undefined;
      if (typeof revision !== 'number' || !Number.isSafeInteger(revision) || revision <= previous) {
        return { path: childPath(at, 'revision'), kind: 'value', expected: `a safe integer revision after ${previous}`,
          actual: JSON.stringify(revision) ?? 'missing' };
      }
      previous = revision;
      const payload = withoutFields(frame, ['revision']);
      if (stableJson(payload!) !== stableJson(shared!)) {
        const difference = firstDifference(shared, payload, at);
        if (difference) return difference;
        if (wildcardPaths(shared!).length) {
          return { path: at, kind: 'value', expected: stableJson(shared!), actual: stableJson(payload!) };
        }
      }
    }
    if (final !== undefined && previous !== final) {
      return { path: childPath(childPath(path, series.length - 1), 'revision'), kind: 'value',
        expected: `final GET revision ${final}`, actual: String(previous) };
    }
  }
  return null;
}

function differingReviewInvalidations(values: (Json | undefined)[], path: string): Difference | null {
  const [baseline, ...others] = values;
  for (const candidate of [baseline, ...others]) {
    if (!isObject(baseline) || !isObject(candidate)) {
      const difference = firstDifference(baseline, candidate, path);
      if (difference) return difference;
      continue;
    }
    for (const socket of keys(baseline, candidate)) {
      const before = baseline[socket];
      const after = candidate[socket];
      const socketPath = childPath(path, socket);
      const difference = Array.isArray(before) && Array.isArray(after)
        ? compareReviewInvalidations(before, after, socketPath) : firstDifference(before, after, socketPath);
      if (difference) return difference;
    }
  }
  return null;
}

function alignFreePayloads(expected: Json | undefined, actual: Json | undefined, approvals: readonly KnownDifference[],
  report: (count: Omit<FreeFrameCount, 'suite' | 'test'>) => void): [Json | undefined, Json | undefined, Difference | null] {
  if (!isObject(expected) || !isObject(expected.broadcasts) || !isObject(actual) || !isObject(actual.broadcasts)) return [expected, actual, null];
  const baseline = { ...expected.broadcasts };
  const broadcasts = { ...actual.broadcasts };
  let coalescedDifference: Difference | null = null;
  for (const group of keys(expected.broadcasts, actual.broadcasts)) {
    let encoded: unknown;
    try { encoded = JSON.parse(group); } catch { continue; }
    if (!Array.isArray(encoded) || typeof encoded[1] !== 'string' || !orderFreeFrame(encoded[1])) continue;
    const before = expected.broadcasts[group];
    const after = actual.broadcasts[group];
    if (before !== undefined && !isObject(before) || after !== undefined && !isObject(after)) continue;
    const beforeSockets = { ...before };
    const sockets = { ...after };
    for (const socket of keys(before ?? {}, after ?? {})) {
      const original = before?.[socket] ?? [];
      const candidate = after?.[socket] ?? [];
      if (!Array.isArray(original) || !Array.isArray(candidate)) continue;
      if (original.length !== candidate.length) report({ socket, group, expected: original.length, actual: candidate.length });
      if (!original.length || !candidate.length) continue;
      if (encoded[1] === coalescedReviewInvalidation) {
        const difference = compareReviewInvalidations(original, candidate, childPath(childPath('$.broadcasts', group), socket),
          finalReviewSnapshot(expected)?.revision, finalReviewSnapshot(actual)?.revision);
        coalescedDifference ??= difference;
        if (!difference) {
          beforeSockets[socket] = [withoutFields(original[0], ['revision'])!];
          sockets[socket] = [withoutFields(candidate[0], ['revision'])!];
        }
        continue;
      }
      const scoped = approvals.filter(entry => entry.parts[0] === 'broadcasts' && entry.parts[1] === group
        && (entry.parts.length === 2 || entry.parts[2] === socket));
      if (scoped.some(entry => typeof entry.parts[3] !== 'number')) continue;
      const perFrame = original.map((_, index) => scoped.filter(entry => entry.parts[3] === index).map(entry => {
        const parts = entry.parts.slice(4);
        return { ...entry, parts, path: parts.reduce<string>(childPath, '$') };
      }));
      const canPair = original.map((frame, index) => candidate.map(peer => !compareWithKnown(frame, peer, perFrame[index]!)));
      const paired = pairing(original.length, candidate.length, (index, peer) => canPair[index]![peer]!);
      // ADR-033 frees the position of an order-free frame, not its presence or payload: an unpaired frame on
      // either side stays in place, and the positional comparison reports it.
      if (paired) {
        beforeSockets[socket] = original;
        sockets[socket] = paired.map(peer => candidate[peer]!);
      }
    }
    if (before !== undefined) baseline[group] = beforeSockets;
    if (after !== undefined) broadcasts[group] = sockets;
  }
  return [{ ...expected, broadcasts: baseline }, { ...actual, broadcasts }, coalescedDifference];
}

function alignFullReviewInvalidations(expected: Json | undefined, actual: Json | undefined,
  report: (count: Omit<FreeFrameCount, 'suite' | 'test'>) => void): [Json | undefined, Json | undefined, Difference | null] {
  const group = traceGroup(null, coalescedReviewInvalidation);
  if (!isObject(expected) || !isObject(expected.broadcasts) || !isObject(actual) || !isObject(actual.broadcasts)) return [expected, actual, null];
  const before = expected.broadcasts[group];
  const after = actual.broadcasts[group];
  if (!Array.isArray(before) || !Array.isArray(after) || !before.length || !after.length) return [expected, actual, null];
  const dedup = (frames: Json[]) => withoutRepublications(frames, frame => latestValueKey(frame, ['broadcasts', group, 'all']), identity).retained;
  const left = dedup(before), right = dedup(after);
  if (left.length !== right.length) report({ socket: 'all', group, expected: left.length, actual: right.length });
  const original = finalReviewSnapshot(expected), candidate = finalReviewSnapshot(actual);
  const difference = compareReviewInvalidations(left, right, childPath('$.broadcasts', group), original?.revision, candidate?.revision);
  if (difference) return [expected, actual, difference];
  const align = (trace: Record<string, Json>, frame: Json, snapshot: ReturnType<typeof finalReviewSnapshot>): Json => {
    const projected = { ...trace, broadcasts: { ...(trace.broadcasts as Record<string, Json>), [group]: [withoutFields(frame, ['revision'])!] } };
    if (!snapshot || !original || !candidate) return projected;
    const http = [...snapshot.http];
    http[snapshot.index] = { ...snapshot.exchange, body: { ...snapshot.body, value: withoutFields(snapshot.snapshot, ['revision'])! } };
    return { ...projected, http };
  };
  return [align(expected, left[0]!, original), align(actual, right[0]!, candidate), null];
}

// Gives each expected frame its own candidate, or nothing when a frame is missing, repeated or extra.
function pairing(count: number, peers: number, matches: (index: number, peer: number) => boolean): number[] | undefined {
  const owner = new Array<number>(peers).fill(-1);
  const augment = (index: number, visited: Set<number>): boolean => {
    for (let peer = 0; peer < peers; peer++) {
      if (visited.has(peer) || !matches(index, peer)) continue;
      visited.add(peer);
      if (owner[peer] === -1 || augment(owner[peer]!, visited)) {
        owner[peer] = index;
        return true;
      }
    }
    return false;
  };
  for (let index = 0; index < count; index++) if (!augment(index, new Set())) return undefined;
  if (count !== peers) return undefined;
  const paired = new Array<number>(count);
  owner.forEach((index, peer) => { paired[index] = peer; });
  return paired;
}

export type RepublicationCount = { suite: string; test: string; path: string; expected: number; actual: number };
export type StaleGolden = { suite: string; test: string; found: number | null };

// ADR-033, re-publication of an unchanged value: these frame types carry the latest value of their track.
const latestValueFrames = new Set(['chat-processing-updated', 'chat-activity-updated', 'chat-reload-progress']);
const revisionedInvalidations = new Set([
  'chat-boards-invalidated', 'chat-preambles-invalidated', 'tickets-invalidated', coalescedReviewInvalidation,
]);
const revisionedFrame = (type: string) => revisionedInvalidations.has(type)
  || type === 'chat-execution-control-updated' || type === 'settings-changed';
const single = { period: 1, interrupted: true };
const pulse = { period: 2, interrupted: true };
const identity: RepublicationRule = { ...single, unique: true };

function broadcastType(path: readonly string[]): string | undefined {
  if (path[0] !== 'broadcasts' || path.length !== 3) return;
  try {
    const encoded: unknown = JSON.parse(path[1]!);
    if (Array.isArray(encoded) && typeof encoded[1] === 'string') return encoded[1];
  } catch { /* Not a broadcast group. */ }
}

function frameRevision(value: Record<string, Json>, type: string): Json | undefined {
  const snapshot = type === 'settings-changed' ? value.settings : type === 'chat-execution-control-updated' ? value.control : undefined;
  return revisionedInvalidations.has(type) ? value.revision : isObject(snapshot) ? snapshot.version : undefined;
}

// A search status is re-published a whole pulse at a time (ADR-033, A3); every other re-publication is one
// frame. Processing and activity frames repeat the last value of their track across the run ends between.
function republicationRule(path: readonly string[]): RepublicationRule {
  if (path[0] === 'chatOrder') {
    if (path[1] === 'transcript-search-status') return pulse;
    return path[1] === 'processing' || path[1] === 'chat-activity-updated' ? { period: 1, interrupted: false } : single;
  }
  const type = broadcastType(path);
  return type === 'transcript-search-status' ? pulse : type && revisionedFrame(type) ? identity : single;
}

function latestValueKey(value: Json, path: readonly string[]): string | undefined {
  if (path[0] === 'chatOrder') {
    const type = path[1] === 'processing' ? 'chat-processing-updated' : path[1] === 'reload' ? 'chat-reload-progress' : path[1];
    return type && latestValueFrames.has(type) && isObject(value) && value.type === type
      ? stableJson([value.detail ?? null]) : undefined;
  }
  if (!isObject(value)) return;
  const type = broadcastType(path);
  if (type === 'transcript-search-status') return isObject(value.status) && value.status.resync === null ? stableJson(value) : undefined;
  if (type && latestValueFrames.has(type)) return stableJson(value);
  const revision = type && revisionedFrame(type) ? frameRevision(value, type) : undefined;
  if (typeof revision === 'number' && Number.isSafeInteger(revision) && revision >= 0) return stableJson(value);
  return path[0] === 'replyPayloads' && path.length === 3 && value.type === 'chat-reload-progress'
    ? stableJson(value) : undefined;
}

// The projected phase alone cannot distinguish a resync from ordinary ingest.
function ordinarySearchPulseKeys(group: Json | undefined, socket: string, events: Json[],
  phaseOf: (event: Json) => Json | undefined) {
  const frames = isObject(group) ? group[socket] : undefined;
  const statuses = Array.isArray(frames) ? frames.map(frame => isObject(frame) ? frame.status : undefined) : [];
  const aligned = statuses.length === events.length && statuses.every((status, index) =>
    isObject(status) && typeof status.phase === 'string' && status.phase === phaseOf(events[index]!));
  return (event: Json, index: number) => {
    const status = statuses[index];
    return aligned && isObject(status) && status.resync === null ? stableJson(event) : undefined;
  };
}

function republicationKey(values: Json[], path: readonly string[], trace: Record<string, Json>) {
  if (path[0] === 'chatOrder' && path[1] === 'transcript-search-status' && path.length === 4 && path[3] === 'global') {
    return ordinarySearchPulseKeys(searchStatusGroup(trace), path[2]!, values, event =>
      isObject(event) && event.type === 'transcript-search-status' && event.chat === null ? event.detail : undefined);
  }
  return (value: Json) => latestValueKey(value, path);
}

// Drops re-publications from the arrays that share a key path on both sides. A re-publication repeats the
// frame or pulse before it, so a missing or extra transition stays visible.
function withoutRepublications<T>(values: readonly T[], keyOf: (value: T, index: number) => string | undefined, rule: RepublicationRule) {
  const retained: T[] = [];
  const kept = new Map<number, number>();
  const seen = rule.unique ? new Set<string>() : undefined;
  // The frame or pulse a repeat is measured against. An interrupted track resets it on any other frame, as a
  // reload reply ends its progress; the processing track holds the client's last value across run ends.
  const anchors: (string | undefined)[] = [];
  for (let index = 0; index < values.length;) {
    const value = values[index]!;
    const key = keyOf(value, index);
    const repeats = seen ? key !== undefined && seen.has(key) : anchors.length === rule.period && index + rule.period <= values.length
      && values.slice(index, index + rule.period).every((value, offset) => {
        const key = keyOf(value, index + offset);
        return key !== undefined && key === anchors[offset];
      });
    if (repeats) {
      index += rule.period;
      continue;
    }
    if (seen) {
      if (key !== undefined) seen.add(key);
    } else if (rule.period === 1 && !rule.interrupted) {
      if (key !== undefined) anchors[0] = key;
    } else {
      anchors.push(key);
      if (anchors.length > rule.period) anchors.shift();
    }
    kept.set(index, retained.length);
    retained.push(value);
    index += 1;
  }
  return { retained, kept, dropped: values.length - retained.length };
}

type RepublicationRule = { period: number; interrupted: boolean; unique?: true };

function withoutDeletionProcessingRepeats(values: Json[], trace: Record<string, Json>, socket: string, chat: string) {
  if (values.length < 2) return;
  const type = 'chat-processing-updated';
  const received = isObject(trace.receiveOrder) ? trace.receiveOrder[socket] : undefined;
  const group = isObject(trace.broadcasts) ? trace.broadcasts[traceGroup(chat, type)] : undefined;
  const payloads = isObject(group) ? group[socket] : undefined;
  if (!Array.isArray(received) || !Array.isArray(payloads)) return;
  const events = received.filter((event): event is Json[] => Array.isArray(event) && event[0] === chat);
  const deletedAt = events.findIndex(event => event[1] === 'chat-session-deleted');
  if (deletedAt === -1 || events.length - deletedAt !== values.length || !values.every((event, index) =>
    isObject(event) && event.chat === chat && event.type === events[deletedAt + index]![1])) return;
  const processing = events.filter(event => event[1] === type);
  // Receive order places the frames relative to deletion; the broadcast stream proves full payload equality.
  if (processing.length !== payloads.length || !payloads.every((payload, index) => isObject(payload)
    && payload.type === type && payload.chatId === chat && stableJson(receiveEvent(chat, type, payload)) === stableJson(processing[index]!))) return;
  const cursor = events.slice(0, deletedAt).filter(event => event[1] === type).length;
  if (cursor === 0 || cursor === payloads.length) return;
  const anchor = payloads[cursor - 1]!;
  if (wildcardPaths(anchor).length) return;
  const key = stableJson(anchor);
  let end = 1;
  while (end < values.length) {
    const event = values[end];
    if (!isObject(event) || event.type !== type || Object.keys(event).length !== 2
      || stableJson(payloads[cursor + end - 1]!) !== key) break;
    end++;
  }
  if (end === 1) return;
  const kept = new Map([[0, 0]]);
  for (let index = end; index < values.length; index++) kept.set(index, index - end + 1);
  return { retained: [values[0]!, ...values.slice(end)], kept, dropped: end - 1 };
}

function alignLatestValues(
  before: Json | undefined, after: Json | undefined, path: readonly string[],
  changes: { path: string[]; kept: Map<number, number>; expected: number; actual: number }[],
  traces: readonly [Record<string, Json>, Record<string, Json>],
): [Json | undefined, Json | undefined] {
  if (Array.isArray(before) || Array.isArray(after)) {
    const rule = republicationRule(path);
    const deletion = path[0] === 'chatOrder' && path[1] === 'deletion' && path.length === 4;
    const drop = (value: Json | undefined, trace: Record<string, Json>) => {
      if (!Array.isArray(value)) return;
      const repeats = deletion ? withoutDeletionProcessingRepeats(value, trace, path[2]!, path[3]!) : undefined;
      return repeats ?? withoutRepublications(value, republicationKey(value, path, trace), rule);
    };
    const left = drop(before, traces[0]);
    const right = drop(after, traces[1]);
    if (!left?.dropped && !right?.dropped) return [before, after];
    changes.push({ path: [...path], kept: left?.kept ?? new Map(), expected: left?.dropped ?? 0, actual: right?.dropped ?? 0 });
    return [left?.retained ?? before, right?.retained ?? after];
  }
  if (!isObject(before) || !isObject(after)) return [before, after];
  const left = { ...before };
  const right = { ...after };
  for (const key of new Set([...Object.keys(left), ...Object.keys(right)])) {
    const [a, b] = alignLatestValues(left[key], right[key], [...path, key], changes, traces);
    if (a !== undefined) left[key] = a;
    if (b !== undefined) right[key] = b;
  }
  return [left, right];
}

function alignRepublications(
  expected: Json | undefined, actual: Json | undefined, approvals: readonly KnownDifference[],
  report: (count: Omit<RepublicationCount, 'suite' | 'test'>) => void,
): [Json | undefined, Json | undefined, readonly KnownDifference[]] {
  if (!isObject(expected) || !isObject(actual)) return [expected, actual, approvals];
  const changes: { path: string[]; kept: Map<number, number>; expected: number; actual: number }[] = [];
  let before = expected;
  let after = actual;
  for (const name of ['chatOrder', 'broadcasts', 'replyPayloads']) {
    const [left, right] = alignLatestValues(expected[name], actual[name], [name], changes, [expected, actual]);
    if (left !== undefined) before = { ...before, [name]: left };
    if (right !== undefined) after = { ...after, [name]: right };
  }
  for (const { path, expected: dropped, actual: published } of changes) {
    report({ path: path.reduce<string>(childPath, '$'), expected: dropped, actual: published });
  }
  // Approvals index the expected frames, so they follow the frames that remain.
  const moved = approvals.flatMap(entry => {
    const change = changes.find(({ path }) => path.length < entry.parts.length && path.every((part, index) => entry.parts[index] === part));
    const index = change && entry.parts[change.path.length];
    if (!change || typeof index !== 'number') return [entry];
    const kept = change.kept.get(index);
    if (kept === undefined) return [];
    const parts = [...entry.parts.slice(0, change.path.length), kept, ...entry.parts.slice(change.path.length + 1)];
    return [{ ...entry, parts, path: parts.reduce<string>(childPath, '$') }];
  });
  return [before, after, moved];
}

const receiveKey = (event: Json): string | undefined => Array.isArray(event) && typeof event[1] === 'string'
  && (event[1] === 'transcript-search-status' || latestValueFrames.has(event[1])
    || revisionedFrame(event[1]) && typeof event[2] === 'number') ? JSON.stringify(event) : undefined;

function legacyRevisionEvent(event: Json): event is ReceiveEvent {
  return Array.isArray(event) && (event[0] === null || typeof event[0] === 'string')
    && (event[1] === 'settings-changed' && event.length === 2 || event[1] === 'chat-boards-invalidated' && event.length === 3);
}

// A lifted golden has the payload inventory, but cannot tell which revision
// occupied each old receive slot. Compare those slots at the recorded granularity.
function comparableReceiveOrder(original: Json | undefined, actual: Json | undefined): Json | undefined {
  if (!isObject(original) || !isObject(actual)) return actual;
  return Object.fromEntries(Object.entries(actual).map(([socket, events]) => {
    const previous = original[socket];
    if (!Array.isArray(events) || !Array.isArray(previous)) return [socket, events];
    const kinds = new Set(previous.filter(legacyRevisionEvent).map(event => event[1]));
    return [socket, events.map(event => !Array.isArray(event) || typeof event[1] !== 'string' || !kinds.has(event[1])
      ? event : event[1] === 'chat-boards-invalidated' && event.length === 4
        ? [event[0], event[1], event[3]] : event[1] === 'settings-changed' ? event.slice(0, 2) : event)];
  }));
}

// Re-published frames change the inventory without changing the contract, so the inventory check leaves them
// out. A socket receives other frames between them, so each chat and type is collapsed on its own.
function withoutLatestValues(order: Json | undefined, broadcasts: Json | undefined, searchStatuses: Json | undefined): Json | undefined {
  if (!isObject(order)) return order;
  return Object.fromEntries(Object.entries(order).map(([socket, events]) => {
    if (!Array.isArray(events)) return [socket, events];
    const groups = new Map<string, Json[]>();
    const recovered = new Set<string>();
    const unkeyed: Json[] = [];
    for (const event of events) {
      if (legacyRevisionEvent(event) && isObject(broadcasts)) {
        const group = traceGroup(event[0], event[1]);
        const scoped = broadcasts[group];
        const frames = isObject(scoped) ? scoped[socket] : undefined;
        if (Array.isArray(frames)) {
          if (!recovered.has(group)) groups.set(group, frames.map(frame => receiveEvent(event[0], event[1], frame)));
          recovered.add(group);
          continue;
        }
      }
      if (!Array.isArray(event) || receiveKey(event) === undefined) {
        unkeyed.push(event);
        continue;
      }
      const group = JSON.stringify(event.slice(0, 2));
      groups.set(group, [...(groups.get(group) ?? []), event]);
    }
    const collapsed = [...groups].flatMap(([group, series]) => {
      const [chat, type] = JSON.parse(group) as [Json, string];
      if (type === coalescedReviewInvalidation) return [[chat, type]];
      if (type === 'transcript-search-status') {
        const key = ordinarySearchPulseKeys(searchStatuses, socket, series, event =>
          Array.isArray(event) && event.length === 3 && event[0] === null ? event[2] : undefined);
        return withoutRepublications(series, key, pulse).retained;
      }
      return withoutRepublications(series, receiveKey, revisionedFrame(type) ? identity : single).retained;
    });
    return [socket, [...unkeyed, ...collapsed]];
  }));
}

export interface TraceTitle {
  suite: string;
  test: string;
  declared: boolean;
  recorded: Json | undefined;
  received: Json | undefined;
  stale: { found: number | null } | undefined;
}

function suiteTitles(suite: string, before: Tests, after: Tests, declarations: ReturnType<typeof suiteExclusions>): TraceTitle[] {
  return keys(before, after).map((test) => {
    const recorded = Object.hasOwn(before, test) ? before[test] : undefined;
    return {
      suite, test, recorded,
      declared: declarations.tests.has(test) || declarations.unstableOriginal.has(test),
      received: Object.hasOwn(after, test) ? after[test] : undefined,
      stale: staleGolden(recorded),
    };
  });
}

/** Classifies each title as the comparison does before it projects or compares any content. */
export function traceTitles(expected: Traces, actual: Traces, exclusions: readonly TraceExclusion[]): TraceTitle[] {
  return suites(expected, actual).flatMap((suite) =>
    suiteTitles(suite, expected.get(suite) ?? {}, actual.get(suite) ?? {}, suiteExclusions(exclusions, suite)));
}

export function compareTraces(expected: Traces, actual: Traces, known: readonly KnownDifference[] = [], exclusions: readonly TraceExclusion[] = [],
  rebuildProgress: readonly SearchRebuildProgress[] = []): {
  total: number;
  problems: TraceDifference[];
  receiveOrder: ReceiveOrderObservation[];
  freeFrameCounts: FreeFrameCount[];
  republications: RepublicationCount[];
  acceptedRebuildProgress: AcceptedRebuildProgress[];
  stale: StaleGolden[];
  excludedBroadcasts: number;
  excludedTests: number;
  excludedPaths: number;
  unstableOriginal: { suite: string; test: string; reason: string }[];
} {
  assertTraceGoldenExclusions(expected, exclusions);
  const problems: TraceDifference[] = [];
  const receiveOrder: ReceiveOrderObservation[] = [];
  const freeFrameCounts: FreeFrameCount[] = [];
  const republications: RepublicationCount[] = [];
  const acceptedRebuildProgress: AcceptedRebuildProgress[] = [];
  const stale: StaleGolden[] = [];
  const unstableOriginal: { suite: string; test: string; reason: string }[] = [];
  let total = 0;
  let excludedBroadcasts = 0;
  let excludedTests = 0;
  let excludedPaths = 0;
  for (const suite of suites(expected, actual)) {
    const before = expected.get(suite) ?? {};
    const after = actual.get(suite) ?? {};
    const approvals = known.filter((entry) => entry.scope === 'suite' && entry.name === suite);
    const declarations = suiteExclusions(exclusions, suite);
    for (const [test, reason] of declarations.unstableOriginal) unstableOriginal.push({ suite, test, reason });
    excludedTests += declarations.tests.size;
    excludedBroadcasts += declarations.groups.size;
    for (const paths of declarations.paths.values()) excludedPaths += paths.size;
    const titles = suiteTitles(suite, before, after, declarations);
    const names = new Set(titles.map(({ test }) => test));
    for (const { test, declared, recorded, received, stale: outdated } of titles) {
      if (declared) continue;
      if (outdated) {
        stale.push({ suite, test, ...outdated });
        continue;
      }
      total += 1;
      if (suite === DELEGATED_INTERRUPTION_SUITE && test === DELEGATED_INTERRUPTION_TITLE
        && (isStrictGolden(recorded) || isStrictGolden(received))) {
        const observers = delegatedObservers([recorded, received]);
        const invalid = [
          ...delegatedInterruptionProblems(recorded, observers, 'recorded'),
          ...delegatedInterruptionProblems(received, observers, 'captured'),
        ];
        if (invalid.length) {
          problems.push(...invalid.map(difference => ({ suite, test, difference })));
          continue;
        }
      }
      let expectedTest = recorded;
      const groups = new Set(declarations.groups.keys());
      if (isObject(expectedTest) && Array.isArray(expectedTest.unstableBroadcasts)) {
        const { unstableBroadcasts, ...streams } = expectedTest;
        expectedTest = streams;
        for (const entry of unstableBroadcasts) {
          if (!isObject(entry) || typeof entry.group !== 'string' || groups.has(entry.group)) continue;
          excludedBroadcasts += 1;
          groups.add(entry.group);
        }
      }
      const tokenAnchors = isObject(expectedTest) ? readTokenAnchors(expectedTest.tokenAnchors) : [];
      expectedTest = withoutFields(expectedTest, ['tokenAnchors']);
      const paths = declarations.paths.get(test);
      let testApprovals: readonly KnownDifference[] = approvals.filter(entry => entry.case === test);
      let actualTest = received;
      // A positional approval or omission must not move onto a different frame.
      if (isStrictGolden(expectedTest) && !paths?.size && !groups.has(SEARCH_STATUS_GROUP) && !testApprovals.some(({ parts }) =>
        parts[0] === 'receiveOrder' || parts[0] === 'broadcasts' && parts[1] === SEARCH_STATUS_GROUP
        || parts[0] === 'chatOrder' && parts[1] === 'transcript-search-status')) {
        const progress = rebuildProgress.find(entry => entry.suite === suite && entry.test === test);
        const aligned = alignSearchRebuildProgress(expectedTest, actualTest, progress);
        if (aligned.kind === 'problem') {
          problems.push({ suite, test, difference: aligned.difference });
          continue;
        }
        if (aligned.kind === 'sampled') {
          [expectedTest, actualTest] = aligned.values;
          acceptedRebuildProgress.push({ suite, test, ...aligned.sampled });
        }
      }
      let projectedExpected = normalizeFixtureToolPaths(suite, withoutPaths(withoutGroups(expectedTest, groups), paths));
      let projectedActual = normalizeFixtureToolPaths(suite, withoutPaths(withoutGroups(actualTest, groups), paths));
      const contract = isObject(projectedExpected) && Object.hasOwn(projectedExpected, 'chatOrder');
      const replies = isObject(projectedExpected) && Object.hasOwn(projectedExpected, 'replyPayloads');
      let noticeDifference: Difference | null = null;
      let coalescedDifference: Difference | null = null;
      let beforeSearchStatuses: Json | undefined;
      let afterSearchStatuses: Json | undefined;
      const freeCount = (count: Omit<FreeFrameCount, 'suite' | 'test'>) => freeFrameCounts.push({ suite, test, ...count });
      if (contract) {
        if (tokenAnchors.length && isObject(projectedExpected) && isObject(projectedActual)) {
          [projectedExpected, projectedActual] = bindTraceTokens(projectedExpected, projectedActual, tokenAnchors);
        }
        const beforePayloads = scopedPayloads(projectedExpected);
        const afterPayloads = scopedPayloads(projectedActual);
        if (beforePayloads.notices && afterPayloads.notices && isObject(projectedExpected) && isObject(projectedActual)) {
          const raw = firstDifference(projectedExpected.broadcasts, projectedActual.broadcasts, '$.broadcasts');
          if (raw?.path.includes('chat-messages')) noticeDifference = raw;
        }
        projectedExpected = beforePayloads.projected;
        projectedActual = afterPayloads.projected;
        // Receive tuples retain their raw ordinals until their inventory comparison.
        beforeSearchStatuses = searchStatusGroup(projectedExpected);
        afterSearchStatuses = searchStatusGroup(projectedActual);
        [projectedExpected, projectedActual, testApprovals] = alignRepublications(projectedExpected, projectedActual, testApprovals,
          count => republications.push({ suite, test, ...count }));
        [projectedExpected, projectedActual, coalescedDifference] = alignFreePayloads(projectedExpected, projectedActual, testApprovals, freeCount);
      } else {
        [projectedExpected, projectedActual, coalescedDifference] = alignFullReviewInvalidations(projectedExpected, projectedActual, freeCount);
      }
      const estimates = alignPiCompactionEstimates(suite, [projectedExpected, projectedActual]);
      [projectedExpected, projectedActual] = estimates.values;
      const contractApprovals = testApprovals.filter(entry => entry.parts[0] === 'chatOrder');
      const contractActual: Json = isObject(projectedActual) && Object.hasOwn(projectedActual, 'chatOrder')
        ? { chatOrder: comparableTerminalOrder(projectedActual.chatOrder!, projectedActual.broadcasts) } : {};
      let difference = contract && isObject(projectedExpected) && isObject(projectedActual)
        ? compareWithKnown({ chatOrder: comparableTerminalOrder(projectedExpected.chatOrder!, projectedExpected.broadcasts) },
          contractActual, contractApprovals)
        : null;
      const omitted = ['receiveOrder', 'chatOrder', 'projection', ...(contract ? ['broadcastOrder'] : [])];
      difference ??= coalescedDifference ?? estimates.difference;
      difference ??= compareWithKnown(withoutFields(projectedExpected, omitted),
        withoutFields(projectedActual, replies ? omitted : [...omitted, 'replyPayloads']),
        testApprovals.filter(entry => !omitted.includes(String(entry.parts[0]))));
      const original = isObject(projectedExpected) ? projectedExpected.receiveOrder : undefined;
      const candidate = isObject(projectedActual) ? projectedActual.receiveOrder : undefined;
      if (!difference && !replies && isObject(original) && isObject(candidate)) {
        difference = firstDifference(replyInventory(original), replyInventory(candidate), '$.replyInventory');
      }
      if (difference) problems.push({ suite, test, difference });
      if (original === undefined || !isObject(projectedActual)) continue;
      const comparable = comparableReceiveOrder(original, candidate);
      const rawOrderDifference = firstDifference(original, comparable, '$.receiveOrder');
      if (!rawOrderDifference) {
        if (noticeDifference && !difference) receiveOrder.push({ suite, test, difference: noticeDifference, kind: 'accepted interleaving' });
        continue;
      }
      const orderDifference = compareWithKnown({ receiveOrder: original! }, comparable === undefined ? {} : { receiveOrder: comparable },
        testApprovals.filter(entry => isReceiveOrderPath(entry.path)));
      if (!orderDifference) continue;
      const kind = difference ? 'contract also differs'
        : !contract ? 'chatOrder not recorded'
        : firstDifference(receiveInventory(withoutLatestValues(original, isObject(projectedExpected) ? projectedExpected.broadcasts : undefined,
          beforeSearchStatuses)), receiveInventory(withoutLatestValues(candidate, projectedActual.broadcasts, afterSearchStatuses)))
          ? 'frame inventory differs'
        : 'accepted interleaving';
      receiveOrder.push({ suite, test, difference: orderDifference, kind });
    }
    for (const entry of approvals) {
      if (isReceiveOrderPath(entry.path) || names.has(entry.case) || declarations.tests.has(entry.case) || declarations.unstableOriginal.has(entry.case)) continue;
      names.add(entry.case);
      total += 1;
      problems.push({ suite, test: entry.case, difference: missingKnownCase(entry) });
    }
  }
  return { total, problems, receiveOrder, freeFrameCounts, republications, acceptedRebuildProgress, stale, excludedBroadcasts,
    excludedTests, excludedPaths, unstableOriginal };
}

export function formatReceiveOrderObservation({ kind, difference }: ReceiveOrderObservation): string {
  return `${kind} at ${difference.path}: expected ${difference.expected}, got ${difference.actual}`;
}

export function formatTraceDifferences(problems: TraceDifference[], label = 'FAIL'): string {
  const lines: string[] = [];
  const groups = new Map<string, number>();
  for (const { suite, test, difference: { path, kind, expected, actual } } of problems) {
    lines.push(`${label} ${suite} > ${test} at ${path}: expected ${expected}, got ${actual}`);
    const key = `${path.replace(/\[\d+\]/g, '[]')} | ${kind}`;
    groups.set(key, (groups.get(key) ?? 0) + 1);
  }
  if (groups.size) {
    lines.push('', '| Path | Kind | Count |', '| --- | --- | ---: |');
    for (const [key, count] of [...groups].sort(([a], [b]) => a.localeCompare(b))) lines.push(`| ${key} | ${count} |`);
  }
  return lines.join('\n');
}
