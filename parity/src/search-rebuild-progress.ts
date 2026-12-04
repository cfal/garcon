import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { isTranscriptSearchStatusV1, type TranscriptSearchStatusV1 } from '../../contract/chat-search.js';
import { parseLane, type Lane } from './suite-lanes.js';
import { childPath, firstDifference, isObject, type Difference, type Json } from './wildcard.js';

export interface SearchRebuildProgress {
  suite: string;
  test: string;
  socket: string;
  separateSocket: string;
  catalogChats: number;
  reason: string;
}

interface SampledRebuild {
  socket: string;
  expected: SampleSpan;
  actual: SampleSpan;
}

interface SampleSpan {
  entry: number;
  ready: number;
  samples: Json[];
}

export interface AcceptedRebuildProgress extends SampledRebuild {
  suite: string;
  test: string;
}

export function formatSearchRebuildProgress({ suite, test, socket, expected, actual }: AcceptedRebuildProgress, context = ''): string {
  const span = ({ entry, ready, samples }: SampleSpan) => `[${entry}, ${ready}] ${samples.length} sample(s) ${JSON.stringify(samples)}`;
  return `TRACE SEARCH PROGRESS ${context}${suite} :: ${test} socket ${socket}: expected ${span(expected)}; actual ${span(actual)}`;
}

const TYPE = 'transcript-search-status';
export const SEARCH_STATUS_GROUP = JSON.stringify([null, TYPE]);

const isSocket = (value: Json | undefined): value is string => typeof value === 'string' && /^[1-9][0-9]*$/.test(value);

// A declaration identifies the separately observed socket and the one catalog span it does not overlap.
export async function readSearchRebuildProgress(repoRoot: string, lane: Lane): Promise<SearchRebuildProgress[]> {
  const entries = JSON.parse(await readFile(join(repoRoot, 'parity/search-rebuild-progress.json'), 'utf8')) as Json;
  if (!Array.isArray(entries)) throw new Error('Search rebuild progress declarations must be an array');
  const keys = new Set<string>();
  return entries.flatMap((entry, index) => {
    if (!isObject(entry) || Object.keys(entry).length !== 7 || typeof entry.lane !== 'string'
      || typeof entry.suite !== 'string' || !entry.suite || typeof entry.test !== 'string' || !entry.test
      || !isSocket(entry.socket) || !isSocket(entry.separateSocket) || entry.socket === entry.separateSocket
      || typeof entry.catalogChats !== 'number' || !Number.isSafeInteger(entry.catalogChats) || entry.catalogChats <= 0
      || typeof entry.reason !== 'string' || !entry.reason.trim()) {
      throw new Error(`Invalid search rebuild progress declaration at index ${index}`);
    }
    const entryLane = parseLane(entry.lane);
    const key = JSON.stringify([entryLane, entry.suite, entry.test]);
    if (keys.has(key)) throw new Error(`Duplicate search rebuild progress declaration at index ${index}`);
    keys.add(key);
    const { suite, test, socket, separateSocket, catalogChats, reason } = entry;
    return entryLane === lane ? [{ suite, test, socket, separateSocket, catalogChats, reason }] : [];
  });
}

type ObjectValue = Record<string, Json>;

const object = (value: Json | undefined): ObjectValue => isObject(value) ? value : {};
const statusOf = (frame: Json | undefined): ObjectValue => object(object(frame).status);
const phaseOf = (frame: Json | undefined): Json | undefined => statusOf(frame).phase;

interface Span {
  entry: number;
  ready: number;
  catalog: number;
}

function completeSpan(frames: Json[], catalog?: number): Span | undefined {
  let span: Span | undefined;
  for (let entry = 1; entry < frames.length; entry++) {
    if (phaseOf(frames[entry]) !== 'rebuilding') continue;
    const previous = readStatus(frames[entry - 1]!);
    if (!previous || previous.phase === 'rebuilding') continue;
    const count = object(statusOf(frames[entry]).resync).totalChats;
    if (typeof count !== 'number' || count <= 0 || catalog !== undefined && count !== catalog) continue;
    let ready = entry + 1;
    while (phaseOf(frames[ready]) === 'rebuilding') ready++;
    if (phaseOf(frames[ready]) !== 'ready') continue;
    if (span) return; // Do not align at an arbitrary matching rebuild.
    span = { entry, ready, catalog: count };
  }
  return span;
}

function readStatus(frame: Json): TranscriptSearchStatusV1 | undefined {
  const envelope = object(frame);
  const status = statusOf(frame);
  if (Object.keys(envelope).length !== 2 || envelope.type !== TYPE) return;
  // Validate the redacted publication time without changing the value used for anchor comparison.
  const candidate = status.updatedAt === '{{timestamp}}' ? { ...status, updatedAt: '1970-01-01T00:00:00.000Z' } : status;
  if (isTranscriptSearchStatusV1(candidate)) return candidate;
}

type Invalid = (path: string, expected: string, actual: Json | undefined) => Difference;

function validateSpan(frames: Json[], { entry, ready, catalog }: Span, path: string, invalid: Invalid): Difference | undefined {
  let completed = 0;
  let indexed = 0;
  let active: TranscriptSearchStatusV1['activeChat'] = null;
  for (let i = entry; i <= ready; i++) {
    const frame = frames[i]!;
    const item = childPath(path, i);
    const status = readStatus(frame);
    if (!status) return invalid(item, 'an exact V1 search status envelope', frame);
    const { chats, resync, activeChat, queuedJobs, backlogRows, lastErrorCode } = status;
    const fail = (key: string, rule: string, actual: Json) => invalid(`${item}.status.${key}`, rule, actual);
    if (chats.total !== catalog || chats.failed !== 0 || chats.indexed < indexed
      || chats.indexed + chats.pending + chats.failed + chats.unindexed !== catalog) {
      return fail('chats', 'a fixed healthy catalog with exact accounting and nondecreasing indexed chats', chats);
    }
    if (lastErrorCode !== null) return fail('lastErrorCode', 'no error in the healthy resync', lastErrorCode);
    if (i === ready) {
      if (chats.indexed !== catalog || resync !== null || queuedJobs !== 0 || backlogRows !== 0 || activeChat !== null) {
        return invalid(item, 'healthy settled ready with no work or resync remaining', frame);
      }
      continue;
    }
    if (!resync || resync.totalChats !== catalog || resync.completedChats < completed) {
      return fail('resync', 'a single fixed resync with bounded, nondecreasing completion', resync);
    }
    // This rule covers the isolated serial catalog rebuild, not unrelated work queued alongside it.
    if (queuedJobs > 1 || activeChat !== null && queuedJobs !== 1) {
      return fail('queuedJobs', 'at most one serial resync job, including any active chat', queuedJobs);
    }
    if (activeChat && active && resync.completedChats === completed
      && (activeChat.total !== active.total || activeChat.position < active.position)) {
      return fail('activeChat', 'nondecreasing position within the same serial job', activeChat);
    }
    completed = resync.completedChats;
    indexed = chats.indexed;
    active = activeChat;
  }
}

const statusPayloads = (trace: ObjectValue) => object(object(trace.broadcasts)[SEARCH_STATUS_GROUP]);

function observedSockets(trace: ObjectValue): Set<string> {
  return new Set([
    ...Object.keys(object(trace.receiveOrder)), ...Object.keys(object(trace.replyPayloads)),
    ...Object.keys(object(trace.broadcastOrder)),
    ...Object.values(object(trace.broadcasts)).flatMap(group => Object.keys(object(group))),
    ...Object.values(object(trace.chatOrder)).flatMap(track => Object.keys(object(track))),
  ]);
}

function readProjection(trace: ObjectValue, socket: string, frames: Json[], span: Span, invalid: Invalid): {
  withoutSamples: () => ObjectValue;
  window: Json[];
} | { difference: Difference } {
  const tracks = object(trace.chatOrder);
  const track = object(tracks[TYPE]);
  const scopes = object(track[socket]);
  const events = scopes.global;
  const receive = object(trace.receiveOrder);
  const received = receive[socket];
  const trackPath = childPath(childPath(childPath('$.chatOrder', TYPE), socket), 'global');
  const receivePath = childPath('$.receiveOrder', socket);
  const positions = Array.isArray(received)
    ? received.flatMap((event, i) => Array.isArray(event) && event[1] === TYPE ? [i] : []) : [];
  if (!Array.isArray(events) || Object.keys(scopes).length !== 1 || events.length !== frames.length) {
    return { difference: invalid(trackPath, 'one global track event per search status', track[socket]) };
  }
  if (!Array.isArray(received) || positions.length !== frames.length) {
    return { difference: invalid(receivePath, 'one receive tuple per search status', received) };
  }
  for (const [i, frame] of frames.entries()) {
    const phase = phaseOf(frame) ?? null;
    const event = events[i];
    if (!isObject(event) || Object.keys(event).length !== 3 || event.type !== TYPE || event.chat !== null || event.detail !== phase) {
      return { difference: invalid(childPath(trackPath, i), 'the matching global status event', event) };
    }
    const slot = positions[i]!;
    const tuple = received[slot];
    if (!Array.isArray(tuple) || tuple.length !== 3 || tuple[0] !== null || tuple[2] !== phase) {
      return { difference: invalid(childPath(receivePath, slot), 'the matching receive tuple', tuple) };
    }
  }
  const { entry, ready } = span;
  const kept = (values: Json[]) => [...values.slice(0, entry + 1), ...values.slice(ready)];
  const dropped = new Set(positions.slice(entry + 1, ready));
  const left = positions[entry]!;
  const right = positions[ready]!;
  return {
    window: received.slice(left + 1, right).filter((_, i) => !dropped.has(left + 1 + i)),
    withoutSamples: () => ({
      ...trace,
      broadcasts: { ...object(trace.broadcasts), [SEARCH_STATUS_GROUP]: { ...statusPayloads(trace), [socket]: kept(frames) } },
      chatOrder: { ...tracks, [TYPE]: { ...track, [socket]: { global: kept(events) } } },
      receiveOrder: { ...receive, [socket]: received.filter((_, i) => !dropped.has(i)) },
    }),
  };
}

export function alignSearchRebuildProgress(expected: Json | undefined, actual: Json | undefined, declaration?: SearchRebuildProgress): {
  values: [Json | undefined, Json | undefined];
  difference?: Difference;
  sampled?: SampledRebuild;
} {
  const unchanged: { values: [Json | undefined, Json | undefined] } = { values: [expected, actual] };
  if (!isObject(expected) || !isObject(actual)) return unchanged;
  const left = statusPayloads(expected);
  const right = statusPayloads(actual);
  const socket = declaration?.socket ?? '1';
  if (!isSocket(socket) || !Array.isArray(left[socket]) || !Array.isArray(right[socket])) return unchanged;
  const sockets = declaration ? [socket, declaration.separateSocket] : [socket];
  for (const trace of [expected, actual]) {
    const observed = observedSockets(trace);
    if (observed.size !== sockets.length || !sockets.every(id => observed.has(id))) return unchanged;
    if (declaration) {
      const peer = statusPayloads(trace)[declaration.separateSocket];
      if (Array.isArray(peer) && peer.some(frame => isObject(statusOf(frame).resync))) return unchanged;
    }
  }
  const before = completeSpan(left[socket], declaration?.catalogChats);
  const after = completeSpan(right[socket], declaration?.catalogChats);
  if (!before || !after) return unchanged;
  const path = childPath(childPath('$.broadcasts', SEARCH_STATUS_GROUP), socket);
  const invalid = (side: string): Invalid => (path, expected, actual) => ({
    path, kind: 'value', expected: `${side} socket ${socket}: ${expected}`, actual: JSON.stringify(actual) ?? '<missing>',
  });
  const a = readProjection(expected, socket, left[socket], before, invalid('expected'));
  if ('difference' in a) return { ...unchanged, difference: a.difference };
  const b = readProjection(actual, socket, right[socket], after, invalid('actual'));
  if ('difference' in b) return { ...unchanged, difference: b.difference };

  // One settings publication can straddle enable-time work. Other activity can be a catalog
  // mutation or a fixture checkpoint that the stored status track cannot disambiguate.
  const isolated = (window: Json[]) => window.length === 0 || window.length === 1
    && Array.isArray(window[0]) && window[0][0] === null && window[0][1] === 'settings-changed';
  if (!isolated(a.window) || !isolated(b.window)) return unchanged;
  const difference = validateSpan(left[socket], before, path, invalid('expected'))
    ?? validateSpan(right[socket], after, path, invalid('actual'));
  if (difference) return { ...unchanged, difference };
  if (before.entry !== after.entry || firstDifference(left[socket][before.entry], right[socket][after.entry])
    || firstDifference(left[socket][before.ready], right[socket][after.ready])) return unchanged;
  const leftSamples = left[socket].slice(before.entry + 1, before.ready);
  const rightSamples = right[socket].slice(after.entry + 1, after.ready);
  if (!firstDifference(leftSamples, rightSamples)) return unchanged;
  return { values: [a.withoutSamples(), b.withoutSamples()], sampled: {
    socket,
    expected: { entry: before.entry, ready: before.ready, samples: leftSamples },
    actual: { entry: after.entry, ready: after.ready, samples: rightSamples },
  } };
}
