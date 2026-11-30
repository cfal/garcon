import { mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { ChatOrderProjection, legacyChatOrderTypes, orderFreeFrame, type ChatOrder } from './chat-order.js';
import { compareWithKnown, missingKnownCase, type KnownDifference } from './known-differences.js';
import { NoticeRows } from './notice-order.js';
import type { Lane } from './suite-lanes.js';
import { receiveEvent, replyTypes, type ReceiveEvent } from './receive-order.js';
import { terminalStreamProjections } from './terminal-trace.js';
import { RESTART_METADATA_REFRESH, STARTUP_SEARCH_STATUS, isReceiveOrderPath, isUnstableOriginal, traceGroup, type TraceExclusion } from './trace-unstable.js';
import { childPath, firstDifference, isObject, mergeRecordings, wildcardPaths, type Difference, type Json } from './wildcard.js';
import type { TraceRecord } from './trace-sink.js';

type Tests = Record<string, Json>;
export type Traces = Map<string, Tests>;
type Streams = { http: Json[]; replies: Json[]; broadcasts: Record<string, Json[]> };
type Order = Record<string, Array<{ type: string }>>;
type BroadcastStreams = {
  broadcasts: Record<string, Record<string, Json[]>>;
  broadcastOrder: Record<string, Order>;
  chatOrder: ChatOrder;
  replyPayloads: Record<string, Record<string, Json[]>>;
  receiveOrder: Record<string, ReceiveEvent[]>;
};

export interface ExcludedFrames {
  startupSearchStatus: number;
  startupExecutorBulkReady?: number;
  restartMetadataRefresh?: number;
}

export const STARTUP_EXECUTOR_BULK_READY = {
  group: traceGroup(null, 'executors-changed'),
  reason: 'first executor state broadcast at controller startup versus socket attach',
  pinnedBy: 'rust/garcon-server/tests/remote_client/bulk_status.rs: broadcasts_executors_changed_when_bulk_becomes_ready_in_both_dial_directions',
} as const;

function disabledSearchStatus(frame: Json): boolean {
  if (!isObject(frame) || frame.type !== 'transcript-search-status' || Object.keys(frame).length !== 2) return false;
  const { status } = frame;
  if (!isObject(status) || Object.keys(status).length !== 9 || status.version !== 1 || status.phase !== 'disabled') return false;
  const { chats, updatedAt } = status;
  return isObject(chats) && Object.keys(chats).length === 5
    && ['total', 'indexed', 'pending', 'failed', 'unindexed'].every(key => chats[key] === 0)
    && status.queuedJobs === 0 && status.backlogRows === 0 && status.resync === null
    && status.activeChat === null && status.lastErrorCode === null
    && typeof updatedAt === 'string'
    && (updatedAt === '{{timestamp}}' || /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/.test(updatedAt));
}

function changesTranscriptSearch(exchange: Json): boolean {
  if (!isObject(exchange) || !isObject(exchange.request)) return false;
  const { method, path } = exchange.request;
  if (method === 'POST' && path === '/api/v1/chats/search/rebuild') return true;
  if (method !== 'PUT' || path !== '/api/v1/app/settings') return false;
  const body = exchange.requestBody;
  const features = isObject(body) && isObject(body.value) ? body.value.features : undefined;
  return isObject(features) && Object.hasOwn(features, 'transcriptSearch');
}

function initialBulkReady(frame: Json, lane: Exclude<Lane, 'local'>, cliGrant: boolean): boolean {
  if (!isObject(frame) || Object.keys(frame).length !== 2 || frame.type !== 'executors-changed'
    || !Array.isArray(frame.executors) || frame.executors.length !== 2) return false;
  const [local, worker] = frame.executors;
  return isObject(local) && local.id === 'local' && local.kind === 'local' && local.bulk === null
    && isObject(worker) && typeof worker.id === 'string' && worker.id !== 'local'
    && worker.kind === 'remote' && worker.label === 'Integration worker'
    && worker.direction === (lane === 'controller-dials' ? 'controller-connects' : 'executor-connects')
    && worker.enabled === true && worker.availability === 'ready' && worker.lastError === null
    && worker.allowControllerCli === cliGrant && worker.allowExecutorManagement === false
    && isObject(worker.bulk) && Object.keys(worker.bulk).length === 2
    && worker.bulk.availability === 'ready' && worker.bulk.lastError === null;
}

function executorMutation(exchange: Json): { cliGrant?: boolean } | undefined {
  if (!isObject(exchange) || !isObject(exchange.request)) return;
  const { method, path } = exchange.request;
  if (typeof path !== 'string' || !/^\/api\/v1\/executors(?:[/?]|$)/.test(path)
    || (method !== 'POST' && method !== 'PATCH' && method !== 'DELETE')) return;
  const body = exchange.requestBody;
  const value = isObject(body) && isObject(body.value) ? body.value : undefined;
  const grant = value?.allowControllerCli;
  return method === 'PATCH' && exchange.status === 200 && typeof grant === 'boolean' ? { cliGrant: grant } : {};
}

export function groupTrace(records: TraceRecord[], broadcastsOnly = false, excluded?: ExcludedFrames, lane: Lane = 'local'): Tests {
  const executorStartup = new Map<string, { seen: Set<string>; closed: Set<string>; cliGrant: boolean; sawExecutorState: boolean }>();
  const tests = new Map<string, Streams | BroadcastStreams>();
  const searchSockets = new Map<string, { received: Set<string>; changed: Set<string> }>();
  const restartRefreshSockets = new Map<string, Set<string>>();
  const projections = new Map<string, ChatOrderProjection>();
  const socketsOf = (test: string) => {
    const sockets = searchSockets.get(test) ?? { received: new Set<string>(), changed: new Set<string>() };
    searchSockets.set(test, sockets);
    return sockets;
  };
  records.sort((a, b) => a.order - b.order);
  const terminalProjections = broadcastsOnly ? terminalStreamProjections(records) : undefined;
  for (const [index, { test, stream, group, socket, request, contractIds, afterControllerRestart, value }] of records.entries()) {
    const streams = tests.get(test) ?? (broadcastsOnly
      ? { broadcasts: {}, broadcastOrder: {}, chatOrder: {}, replyPayloads: {}, receiveOrder: {} } : { http: [], replies: [], broadcasts: {} });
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
        if (excluded) excluded.restartMetadataRefresh = (excluded.restartMetadataRefresh ?? 0) + 1;
        continue;
      }
    }
    if (stream === 'broadcasts' && group === STARTUP_SEARCH_STATUS.group) {
      const sockets = socketsOf(test);
      const first = !sockets.received.has(socketId);
      sockets.received.add(socketId);
      // The first status a socket receives is the startup frame unless that socket's client had
      // already changed the search setting; a later disabled status answers that change.
      if (first && disabledSearchStatus(value) && !sockets.changed.has(socketId)) {
        if (excluded) excluded.startupSearchStatus += 1;
        continue;
      }
    }
    if (lane !== 'local' && terminalProjection !== null) {
      const state = executorStartup.get(test) ?? { seen: new Set<string>(), closed: new Set<string>(), cliGrant: false, sawExecutorState: false };
      executorStartup.set(test, state);
      if (stream !== 'http' || socket !== undefined) state.seen.add(socketId);
      const executorState = stream === 'broadcasts' && group === STARTUP_EXECUTOR_BULK_READY.group;
      if (stream === 'http') {
        const mutation = executorMutation(value);
        if (mutation) {
          // The request is recorded in send order; its broadcast is never startup on an open socket.
          for (const seen of state.seen) state.closed.add(seen);
          if (mutation.cliGrant !== undefined) state.cliGrant = mutation.cliGrant;
        }
      } else if (executorState || (stream === 'broadcasts' && isObject(value) && typeof value.chatId === 'string')) {
        const startup = !state.sawExecutorState && !state.closed.has(socketId);
        state.closed.add(socketId);
        if (executorState) state.sawExecutorState = true;
        // A new socket does not reopen startup after the test has observed an executor change.
        if (startup && executorState && initialBulkReady(value, lane, state.cliGrant)) {
          if (excluded) excluded.startupExecutorBulkReady = (excluded.startupExecutorBulkReady ?? 0) + 1;
          continue;
        }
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
      if (stream === 'http' && changesTranscriptSearch(value)) socketsOf(test).changed.add(socketId);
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
  return Object.fromEntries(tests);
}

export async function readTraces(
  directory: string, ext: 'json' | 'jsonl', broadcastsOnly = false, excluded?: ExcludedFrames, lane: Lane = 'local',
): Promise<Traces> {
  const traces: Traces = new Map();
  const exists = await stat(directory).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!exists) return traces;
  const files = (await Array.fromAsync(new Bun.Glob(`**/*.{test,suite}.*.${ext}`).scan(directory))).sort();
  for (const file of files) {
    const text = await readFile(join(directory, file), 'utf8');
    const tests = ext === 'json' ? JSON.parse(text) as Tests
      : groupTrace(text.trimEnd().split('\n').map((line) => JSON.parse(line) as TraceRecord), broadcastsOnly, excluded, lane);
    traces.set(file.slice(0, -ext.length - 1), tests);
  }
  return traces;
}

function stableJson(value: Json): string {
  if (Array.isArray(value)) return `[${value.map(stableJson).join(',')}]`;
  if (isObject(value)) return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${stableJson(value[key])}`).join(',')}}`;
  return JSON.stringify(value);
}

// Structural and ordering differences are evidence, not wildcard candidates.
function unstable(left: Json | undefined, right: Json | undefined, path = '$'): Difference | null {
  if (left === undefined || right === undefined) return firstDifference(left, right, path);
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
      const difference = unstable(left[i], right[i], childPath(path, i));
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
      const difference = discriminant && !isObject(a) && !isObject(b) ? firstDifference(a, b, field) : unstable(a, b, field);
      if (difference) return difference;
    }
    return null;
  }
  if (Array.isArray(left) || Array.isArray(right) || isObject(left) || isObject(right)
    || typeof left !== typeof right || left === null || right === null || typeof left === 'boolean') {
    return firstDifference(left, right, path);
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

function differing(samples: (Json | undefined)[], path = '$'): Difference | null {
  for (let i = 1; i < samples.length; i++) {
    for (let j = 0; j < i; j++) {
      const difference = unstable(samples[j], samples[i], path);
      if (difference) return difference;
    }
  }
  return null;
}

function withoutGroups(sample: Json | undefined, groups: ReadonlySet<string>): Json | undefined {
  if (!isObject(sample) || !isObject(sample.broadcasts) || !groups.size) return sample;
  const projected: Record<string, Json> = {
    ...sample, broadcasts: Object.fromEntries(Object.entries(sample.broadcasts).filter(([key]) => !groups.has(key))),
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
        withoutPaths(withoutFields(Object.hasOwn(sample, test) ? sample[test] : undefined, ['receiveOrder', 'chatOrder', 'replyPayloads']), paths));
      const streams = stableStreams(samples, declarations.groups, (difference) => unstableBroadcasts.push({ suite, test, difference }));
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

export async function writeTraces(directory: string, traces: Traces): Promise<void> {
  for (const [suite, tests] of traces) {
    const file = join(directory, `${suite}.json`);
    await mkdir(dirname(file), { recursive: true, mode: 0o700 });
    await writeFile(file, `${JSON.stringify(tests, null, 2)}\n`, { mode: 0o600 });
  }
}

export function assertNoUnstableOriginalGoldens(goldens: Traces, exclusions: readonly TraceExclusion[]): void {
  for (const entry of exclusions) {
    if (isUnstableOriginal(entry) && Object.hasOwn(goldens.get(entry.suite) ?? {}, entry.test)) {
      throw new Error(`Unstable original trace still has a golden: ${entry.suite} > ${entry.test}`);
    }
  }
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
        broadcasts[traceGroup(chat, 'async-inter-agent-notices')] = noticesBySocket;
        notices = true;
      }
    }
  }
  return { projected: { ...sample, broadcasts }, notices };
}

function alignFreePayloads(expected: Json | undefined, actual: Json | undefined, approvals: readonly KnownDifference[],
  report: (count: Omit<FreeFrameCount, 'suite' | 'test'>) => void): [Json | undefined, Json | undefined] {
  if (!isObject(expected) || !isObject(expected.broadcasts) || !isObject(actual) || !isObject(actual.broadcasts)) return [expected, actual];
  const baseline = { ...expected.broadcasts };
  const broadcasts = { ...actual.broadcasts };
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
  return [{ ...expected, broadcasts: baseline }, { ...actual, broadcasts }];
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

// ADR-033, re-publication of an unchanged value: these frame types carry the latest value of their track.
const latestValueFrames = new Map<string, (frame: Json) => string>([
  ['chat-processing-updated', frame => stableJson([payloadField(frame, 'phase')])],
  ['chat-activity-updated', frame => stableJson([payloadField(frame, 'activityStatus')])],
  ['chat-reload-progress', frame => stableJson([payloadField(frame, 'phase'), payloadField(frame, 'rows')])],
]);
const payloadField = (value: Json, key: string): Json => isObject(value) ? value[key] ?? null : null;
const republished = (type: string): boolean => orderFreeFrame(type) || latestValueFrames.has(type);

// A search status is re-published a whole pulse at a time (ADR-033, A3); every other re-publication is one frame.
function republicationPeriod(path: readonly string[]): number {
  if (path[0] === 'chatOrder') return path[1] === 'transcript-search-status' ? 2 : 1;
  if (path[0] !== 'broadcasts' || path.length !== 3) return 1;
  let encoded: unknown;
  try { encoded = JSON.parse(path[1]!); } catch { return 1; }
  return Array.isArray(encoded) && encoded[1] === 'transcript-search-status' ? 2 : 1;
}

function latestValueKey(value: Json, path: readonly string[]): string | undefined {
  if (path[0] === 'chatOrder') {
    if (path[1] === 'transcript-search-status') return isObject(value) ? stableJson([value.detail ?? null]) : undefined;
    const type = path[1] === 'processing' ? 'chat-processing-updated' : path[1] === 'reload' ? 'chat-reload-progress' : path[1];
    return isObject(value) && value.type === type ? stableJson([value.detail ?? null]) : undefined;
  }
  if (path[0] === 'broadcasts' && path.length === 3) {
    let encoded: unknown;
    try { encoded = JSON.parse(path[1]!); } catch { return undefined; }
    const type = Array.isArray(encoded) && typeof encoded[1] === 'string' ? encoded[1] : undefined;
    // An order-free frame repeats only when its whole payload repeats, revision included.
    if (type === 'transcript-search-status' || type !== undefined && orderFreeFrame(type)) return isObject(value) ? stableJson(value) : undefined;
    return type === undefined ? undefined : latestValueFrames.get(type)?.(value);
  }
  return path[0] === 'replyPayloads' && path.length === 3 && isObject(value) && value.type === 'chat-reload-progress'
    ? latestValueFrames.get('chat-reload-progress')!(value) : undefined;
}

function withoutRepublications<T>(values: readonly T[], keyOf: (value: T) => string | undefined, period = 1) {
  const retained: T[] = [];
  const kept = new Map<number, number>();
  for (let index = 0; index < values.length;) {
    const repeats = index + period <= values.length && retained.length >= period && values.slice(index, index + period)
      .every((value, offset) => {
        const key = keyOf(value);
        return key !== undefined && key === keyOf(retained[retained.length - period + offset]!);
      });
    if (repeats) {
      index += period;
      continue;
    }
    kept.set(index, retained.length);
    retained.push(values[index]!);
    index += 1;
  }
  return { retained, kept, dropped: values.length - retained.length };
}

// Drops re-publications from the arrays that share a key path on both sides. A re-publication is dropped only
// next to the frame or pulse it repeats, so a missing or extra transition stays visible.
function alignLatestValues(
  before: Json | undefined, after: Json | undefined, path: readonly string[],
  changes: { path: string[]; kept: Map<number, number>; expected: number; actual: number }[],
): [Json | undefined, Json | undefined] {
  if (Array.isArray(before) || Array.isArray(after)) {
    const period = republicationPeriod(path);
    const keyOf = (value: Json) => latestValueKey(value, path);
    const left = Array.isArray(before) ? withoutRepublications(before, keyOf, period) : undefined;
    const right = Array.isArray(after) ? withoutRepublications(after, keyOf, period) : undefined;
    if (!left?.dropped && !right?.dropped) return [before, after];
    changes.push({ path: [...path], kept: left?.kept ?? new Map(), expected: left?.dropped ?? 0, actual: right?.dropped ?? 0 });
    return [left?.retained ?? before, right?.retained ?? after];
  }
  if (!isObject(before) || !isObject(after)) return [before, after];
  const left = { ...before };
  const right = { ...after };
  for (const key of new Set([...Object.keys(left), ...Object.keys(right)])) {
    const [a, b] = alignLatestValues(left[key], right[key], [...path, key], changes);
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
    const [left, right] = alignLatestValues(expected[name], actual[name], [name], changes);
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
  && (event[1] === 'transcript-search-status' || republished(event[1])) ? JSON.stringify(event) : undefined;

// Re-published frames change the inventory without changing the contract, so the inventory check leaves them
// out. A socket receives other frames between them, so each chat and type is collapsed on its own.
function withoutLatestValues(order: Json | undefined): Json | undefined {
  if (!isObject(order)) return order;
  return Object.fromEntries(Object.entries(order).map(([socket, events]) => {
    if (!Array.isArray(events)) return [socket, events];
    const groups = new Map<string, Json[]>();
    for (const event of events) {
      if (!Array.isArray(event) || receiveKey(event) === undefined) continue;
      const group = JSON.stringify(event.slice(0, 2));
      groups.set(group, [...(groups.get(group) ?? []), event]);
    }
    const collapsed = [...groups].flatMap(([group, series]) => withoutRepublications(series, receiveKey,
      JSON.parse(group)[1] === 'transcript-search-status' ? 2 : 1).retained);
    return [socket, [...events.filter(event => receiveKey(event) === undefined), ...collapsed]];
  }));
}

export function compareTraces(expected: Traces, actual: Traces, known: readonly KnownDifference[] = [], exclusions: readonly TraceExclusion[] = []): {
  total: number;
  problems: TraceDifference[];
  receiveOrder: ReceiveOrderObservation[];
  freeFrameCounts: FreeFrameCount[];
  republications: RepublicationCount[];
  excludedBroadcasts: number;
  excludedTests: number;
  excludedPaths: number;
  unstableOriginal: { suite: string; test: string; reason: string }[];
} {
  assertNoUnstableOriginalGoldens(expected, exclusions);
  const problems: TraceDifference[] = [];
  const receiveOrder: ReceiveOrderObservation[] = [];
  const freeFrameCounts: FreeFrameCount[] = [];
  const republications: RepublicationCount[] = [];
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
    const names = new Set(keys(before, after));
    for (const test of names) {
      if (declarations.tests.has(test) || declarations.unstableOriginal.has(test)) continue;
      total += 1;
      let expectedTest = Object.hasOwn(before, test) ? before[test] : undefined;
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
      const received = Object.hasOwn(after, test) ? after[test] : undefined;
      const paths = declarations.paths.get(test);
      let projectedExpected = withoutPaths(withoutGroups(expectedTest, groups), paths);
      let projectedActual = withoutPaths(withoutGroups(received, groups), paths);
      const contract = isObject(projectedExpected) && Object.hasOwn(projectedExpected, 'chatOrder');
      const replies = isObject(projectedExpected) && Object.hasOwn(projectedExpected, 'replyPayloads');
      let testApprovals: readonly KnownDifference[] = approvals.filter(entry => entry.case === test);
      let noticeDifference: Difference | null = null;
      if (contract) {
        const beforePayloads = scopedPayloads(projectedExpected);
        const afterPayloads = scopedPayloads(projectedActual);
        if (beforePayloads.notices && afterPayloads.notices && isObject(projectedExpected) && isObject(projectedActual)) {
          const raw = firstDifference(projectedExpected.broadcasts, projectedActual.broadcasts, '$.broadcasts');
          if (raw?.path.includes('chat-messages')) noticeDifference = raw;
        }
        projectedExpected = beforePayloads.projected;
        projectedActual = afterPayloads.projected;
        [projectedExpected, projectedActual, testApprovals] = alignRepublications(projectedExpected, projectedActual, testApprovals,
          count => republications.push({ suite, test, ...count }));
        [projectedExpected, projectedActual] = alignFreePayloads(projectedExpected, projectedActual, testApprovals,
          count => freeFrameCounts.push({ suite, test, ...count }));
      }
      const contractApprovals = testApprovals.filter(entry => entry.parts[0] === 'chatOrder');
      const contractActual: Json = isObject(projectedActual) && Object.hasOwn(projectedActual, 'chatOrder') ? { chatOrder: projectedActual.chatOrder! } : {};
      let difference = contract && isObject(projectedExpected) && isObject(projectedActual)
        ? compareWithKnown({ chatOrder: projectedExpected.chatOrder! }, contractActual, contractApprovals)
        : null;
      const omitted = ['receiveOrder', 'chatOrder', ...(contract ? ['broadcastOrder'] : [])];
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
      const rawOrderDifference = firstDifference(original, candidate, '$.receiveOrder');
      if (!rawOrderDifference) {
        if (noticeDifference && !difference) receiveOrder.push({ suite, test, difference: noticeDifference, kind: 'accepted interleaving' });
        continue;
      }
      const orderDifference = compareWithKnown({ receiveOrder: original! }, candidate === undefined ? {} : { receiveOrder: candidate },
        testApprovals.filter(entry => isReceiveOrderPath(entry.path)));
      if (!orderDifference) continue;
      const kind = difference ? 'contract also differs'
        : !contract ? 'chatOrder not recorded'
        : firstDifference(receiveInventory(withoutLatestValues(original)), receiveInventory(withoutLatestValues(candidate)))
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
  return { total, problems, receiveOrder, freeFrameCounts, republications, excludedBroadcasts, excludedTests, excludedPaths,
    unstableOriginal };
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
