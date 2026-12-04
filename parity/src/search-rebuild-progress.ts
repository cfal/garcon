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

export interface SampledRebuild {
  socket: string;
  expected: SampleSpan;
  actual: SampleSpan;
}

export interface SampleSpan {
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
const SETTINGS = 'settings-changed';
const SETTINGS_GROUP = JSON.stringify([null, SETTINGS]);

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
const redactedTime = (frame: Json | undefined): boolean => statusOf(frame).updatedAt === '{{timestamp}}';

interface RebuildSpan {
  entry: number;
  ready: number;
  catalog: number;
}

type Invalid = (path: string, expected: string, actual: Json | undefined) => Difference;
type SpanSearch = { kind: 'absent' } | { kind: 'malformed'; difference: Difference } | { kind: 'found'; span: RebuildSpan };

function completeSpan(frames: Json[], path: string, invalid: Invalid, catalog?: number): SpanSearch {
  let span: RebuildSpan | undefined;
  let ambiguous = false;
  const malformed = (index: number): SpanSearch => ({
    kind: 'malformed', difference: invalid(childPath(path, index), 'an exact V1 search status envelope', frames[index]),
  });
  for (let entry = 1; entry < frames.length; entry++) {
    if (phaseOf(frames[entry]) !== 'rebuilding') continue;
    const previous = readStatus(frames[entry - 1]!);
    if (!previous || previous.phase === 'rebuilding') continue;
    const start = readStatus(frames[entry]!);
    if (!start) return malformed(entry);
    if (!start.resync) continue;
    const count = start.resync.totalChats;
    if (count === 0 && start.chats.total === 0) continue;
    if (!Number.isSafeInteger(count) || count <= 0) {
      return { kind: 'malformed', difference: invalid(`${childPath(path, entry)}.status.resync.totalChats`,
        'a positive safe integer catalog size', count) };
    }
    if (catalog !== undefined && count !== catalog) continue;
    if (!healthyCatalog(start, count) || start.queuedJobs > 1 || (start.activeChat !== null && start.queuedJobs !== 1)) continue;
    let ready = entry + 1;
    for (; ready < frames.length; ready++) {
      const phase = phaseOf(frames[ready]);
      if (phase === 'ready' || phase === 'disabled' || phase === 'opening' || phase === 'degraded' || phase === 'failed') break;
    }
    if (phaseOf(frames[ready]) !== 'ready') continue;
    const end = readStatus(frames[ready]!);
    if (!end) return malformed(ready);
    if (!healthyCatalog(end, count) || end.chats.indexed !== count || end.resync !== null || end.queuedJobs !== 0
      || end.backlogRows !== 0 || end.activeChat !== null || redactedTime(frames[entry]) !== redactedTime(frames[ready])) continue;
    if (span) ambiguous = true;
    span = { entry, ready, catalog: count };
  }
  return span && !ambiguous ? { kind: 'found', span } : { kind: 'absent' };
}

function readStatus(frame: Json): TranscriptSearchStatusV1 | undefined {
  const envelope = object(frame);
  const status = statusOf(frame);
  if (Object.keys(envelope).length !== 2 || envelope.type !== TYPE) return;
  // Validate the redacted publication time without changing the value used for anchor comparison.
  const candidate = status.updatedAt === '{{timestamp}}' ? { ...status, updatedAt: '1970-01-01T00:00:00.000Z' } : status;
  if (isTranscriptSearchStatusV1(candidate)) return candidate;
}

function healthyCatalog({ chats, lastErrorCode }: TranscriptSearchStatusV1, catalog: number): boolean {
  return chats.total === catalog && chats.failed === 0 && lastErrorCode === null
    && chats.indexed + chats.pending + chats.unindexed === catalog;
}

function validateSpan(frames: Json[], { entry, ready, catalog }: RebuildSpan, path: string, invalid: Invalid): Difference | undefined {
  // Span discovery already proved the exact, healthy boundary payloads.
  const start = readStatus(frames[entry]!)!;
  let completed = start.resync!.completedChats;
  let indexed = start.chats.indexed;
  let active = start.activeChat;
  const redacted = redactedTime(frames[entry]);
  for (let i = entry + 1; i < ready; i++) {
    const frame = frames[i]!;
    const item = childPath(path, i);
    const status = readStatus(frame);
    if (!status) return invalid(item, 'an exact V1 search status envelope', frame);
    const { chats, resync, activeChat, queuedJobs, lastErrorCode } = status;
    const fail = (key: string, rule: string, actual: Json) => invalid(`${item}.status.${key}`, rule, actual);
    if (redactedTime(frame) !== redacted) {
      return fail('updatedAt', 'the same timestamp representation as the rebuild entry', statusOf(frame).updatedAt!);
    }
    if (lastErrorCode !== null) return fail('lastErrorCode', 'no error in the healthy resync', lastErrorCode);
    if (!healthyCatalog(status, catalog) || chats.indexed < indexed) {
      return fail('chats', 'a fixed healthy catalog with exact accounting and nondecreasing indexed chats', chats);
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
    active = activeChat ?? (resync.completedChats === completed ? active : null);
    completed = resync.completedChats;
    indexed = chats.indexed;
  }
}

const statusPayloads = (trace: ObjectValue) => object(object(trace.broadcasts)[SEARCH_STATUS_GROUP]);

function settingsRevision(event: Json | undefined): number | undefined {
  if (!Array.isArray(event) || event.length !== 3 || event[0] !== null || event[1] !== SETTINGS) return;
  const revision = event[2];
  if (typeof revision === 'number' && Number.isSafeInteger(revision) && revision > 0) return revision;
}

function searchEnabledAt(frames: Json[], revision: number): Json | undefined {
  const settings = frames.flatMap(frame => {
    const message = object(frame);
    const value = object(message.settings);
    return message.type === SETTINGS && value.version === revision ? [value] : [];
  });
  if (settings.length === 1) return object(object(settings[0]!.features).transcriptSearch).enabled;
}

function isolatedWindow(trace: ObjectValue, socket: string, received: Json[], start: number, end: number, samples: Set<number>): boolean {
  const window = received.slice(start + 1, end).filter((_, i) => !samples.has(start + 1 + i));
  if (!window.length) return true;
  if (window.length > 1) return false;
  const revision = settingsRevision(window[0]);
  const previous = received.slice(0, start).findLast(event => Array.isArray(event) && event[1] === SETTINGS);
  const frames = object(object(trace.broadcasts)[SETTINGS_GROUP])[socket];
  // The enable broadcast may arrive during the rebuild it started. A different settings revision
  // or a missing payload is not evidence that the catalog was uninterrupted.
  return revision !== undefined && settingsRevision(previous) === revision - 1 && Array.isArray(frames)
    && searchEnabledAt(frames, revision - 1) === false && searchEnabledAt(frames, revision) === true;
}

function observedSockets(trace: ObjectValue): Set<string> {
  return new Set([
    ...Object.keys(object(trace.receiveOrder)), ...Object.keys(object(trace.replyPayloads)),
    ...Object.keys(object(trace.broadcastOrder)),
    ...Object.values(object(trace.broadcasts)).flatMap(group => Object.keys(object(group))),
    ...Object.values(object(trace.chatOrder)).flatMap(track => Object.keys(object(track))),
  ]);
}

function readProjection(trace: ObjectValue, socket: string, frames: Json[], span: RebuildSpan, invalid: Invalid): {
  withoutSamples: () => ObjectValue;
  isolated: () => boolean;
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
    isolated: () => isolatedWindow(trace, socket, received, left, right, dropped),
    withoutSamples: () => ({
      ...trace,
      broadcasts: { ...object(trace.broadcasts), [SEARCH_STATUS_GROUP]: { ...statusPayloads(trace), [socket]: kept(frames) } },
      chatOrder: { ...tracks, [TYPE]: { ...track, [socket]: { global: kept(events) } } },
      receiveOrder: { ...receive, [socket]: received.filter((_, i) => !dropped.has(i)) },
    }),
  };
}

export type RebuildAlignment =
  | { kind: 'unchanged' }
  | { kind: 'malformed'; difference: Difference }
  | { kind: 'sampled'; values: [ObjectValue, ObjectValue]; sampled: SampledRebuild };

export function alignSearchRebuildProgress(expected: Json | undefined, actual: Json | undefined, declaration?: SearchRebuildProgress): RebuildAlignment {
  const unchanged = { kind: 'unchanged' } as const;
  if (!isObject(expected) || !isObject(actual)) return unchanged;
  const left = statusPayloads(expected);
  const right = statusPayloads(actual);
  const socket = declaration?.socket ?? '1';
  if (!isSocket(socket) || !Array.isArray(left[socket]) || !Array.isArray(right[socket])) return unchanged;
  const sockets = declaration ? [socket, declaration.separateSocket] : [socket];
  const statusPath = (id: string) => childPath(childPath('$.broadcasts', SEARCH_STATUS_GROUP), id);
  const invalid = (side: string, id = socket): Invalid => (path, expected, actual) => ({
    path, kind: 'value', expected: `${expected} (${side} socket ${id})`, actual: JSON.stringify(actual) ?? '<missing>',
  });
  let separate = true;
  for (const [trace, side] of [[expected, 'expected'], [actual, 'actual']] as const) {
    const observed = observedSockets(trace);
    if (observed.size !== sockets.length || !sockets.every(id => observed.has(id))) return unchanged;
    if (declaration) {
      const id = declaration.separateSocket;
      const peer = statusPayloads(trace)[id];
      const path = statusPath(id);
      const badPeer = invalid(side, id);
      if (peer !== undefined && !Array.isArray(peer)) {
        return { kind: 'malformed', difference: badPeer(path, 'an array of search status frames', peer) };
      }
      for (const [i, frame] of (peer ?? []).entries()) {
        const status = readStatus(frame);
        if (!status) return { kind: 'malformed', difference: badPeer(childPath(path, i), 'an exact V1 search status envelope', frame) };
        if (status.phase === 'rebuilding' || status.resync !== null) separate = false;
      }
    }
  }
  const path = statusPath(socket);
  const first = completeSpan(left[socket], path, invalid('expected'), declaration?.catalogChats);
  if (first.kind === 'malformed') return first;
  const second = completeSpan(right[socket], path, invalid('actual'), declaration?.catalogChats);
  if (second.kind === 'malformed') return second;
  if (!separate || first.kind !== 'found' || second.kind !== 'found') return unchanged;
  const before = first.span;
  const after = second.span;
  if (before.entry !== after.entry || firstDifference(left[socket][before.entry], right[socket][after.entry])
    || firstDifference(left[socket][before.ready], right[socket][after.ready])) return unchanged;
  const difference = validateSpan(left[socket], before, path, invalid('expected'))
    ?? validateSpan(right[socket], after, path, invalid('actual'));
  if (difference) return { kind: 'malformed', difference };
  const a = readProjection(expected, socket, left[socket], before, invalid('expected'));
  if ('difference' in a) return { kind: 'malformed', difference: a.difference };
  const b = readProjection(actual, socket, right[socket], after, invalid('actual'));
  if ('difference' in b) return { kind: 'malformed', difference: b.difference };

  if (!a.isolated() || !b.isolated()) return unchanged;
  const leftSamples = left[socket].slice(before.entry + 1, before.ready);
  const rightSamples = right[socket].slice(after.entry + 1, after.ready);
  if (!firstDifference(leftSamples, rightSamples)) return unchanged;
  return { kind: 'sampled', values: [a.withoutSamples(), b.withoutSamples()], sampled: {
    socket,
    expected: { entry: before.entry, ready: before.ready, samples: leftSamples },
    actual: { entry: after.entry, ready: after.ready, samples: rightSamples },
  } };
}
