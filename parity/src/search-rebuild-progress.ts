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

type Side = 'expected' | 'actual';
type Invalid = (path: string, expected: string, actual: Json | undefined) => Difference;
type Malformed = { kind: 'malformed'; difference: Difference };

interface DiscoveredSpan {
  socket: string;
  frames: Json[];
  entry: number;
  end: number;
}

interface DiscoveredHistory {
  side: Side;
  trace: ObjectValue;
  spans: DiscoveredSpan[];
}

interface ValidatedSpan extends DiscoveredSpan {
  statuses: TranscriptSearchStatusV1[];
}

interface ValidatedHistory extends Omit<DiscoveredHistory, 'spans'> {
  kind: 'valid';
  spans: ValidatedSpan[];
  peerStatuses: TranscriptSearchStatusV1[];
}

const statusPayloads = (trace: ObjectValue) => object(object(trace.broadcasts)[SEARCH_STATUS_GROUP]);
const statusPath = (socket: string) => childPath(childPath('$.broadcasts', SEARCH_STATUS_GROUP), socket);
const invalidOn = (side: Side, socket: string): Invalid => (path, expected, actual) => ({
  path, kind: 'value', expected: `${expected} (${side} socket ${socket})`, actual: JSON.stringify(actual) ?? '<missing>',
});

function discoverHistory(value: Json | undefined, side: Side): DiscoveredHistory {
  const trace = object(value);
  const spans: DiscoveredSpan[] = [];
  for (const [socket, frames] of Object.entries(statusPayloads(trace))) {
    if (!Array.isArray(frames)) continue;
    for (let index = 0; index < frames.length;) {
      if (phaseOf(frames[index]) !== 'rebuilding') { index++; continue; }
      const entry = index++;
      let resync = statusOf(frames[entry]).resync !== null;
      // A damaged phase does not prove that the resync ended.
      for (; index < frames.length; index++) {
        const phase = phaseOf(frames[index]);
        if (phase === 'ready' || phase === 'disabled' || phase === 'opening' || phase === 'degraded' || phase === 'failed') break;
        if (phase === 'rebuilding' && statusOf(frames[index]).resync !== null) resync = true;
      }
      if (resync) spans.push({ socket, frames, entry, end: Math.min(index, frames.length - 1) });
    }
  }
  return { trace, side, spans };
}

function readStatus(frame: Json): TranscriptSearchStatusV1 | undefined {
  const envelope = object(frame);
  const status = statusOf(frame);
  if (Object.keys(envelope).length !== 2 || envelope.type !== TYPE) return;
  // Validate the redacted publication time without changing the value used for anchor comparison.
  const candidate = status.updatedAt === '{{timestamp}}' ? { ...status, updatedAt: '1970-01-01T00:00:00.000Z' } : status;
  if (isTranscriptSearchStatusV1(candidate)) return candidate;
}

function validateFrames(frames: Json[], side: Side, socket: string, entry: number, end: number): TranscriptSearchStatusV1[] | Malformed {
  const invalid = invalidOn(side, socket);
  const path = statusPath(socket);
  const statuses: TranscriptSearchStatusV1[] = [];
  for (let i = entry; i <= end; i++) {
    const frame = frames[i]!;
    const item = childPath(path, i);
    const status = readStatus(frame);
    if (!status) return { kind: 'malformed', difference: invalid(item, 'an exact V1 search status envelope', frame) };
    if (status.activeChat !== null && status.queuedJobs === 0) {
      return { kind: 'malformed', difference: invalid(`${item}.status.queuedJobs`, 'a queued job for the active chat', status.queuedJobs) };
    }
    statuses.push(status);
  }
  return statuses;
}

function validateHistory(raw: DiscoveredHistory, peerSocket?: string): ValidatedHistory | Malformed {
  const { side, trace } = raw;
  const spans: ValidatedSpan[] = [];
  for (const span of raw.spans) {
    const statuses = validateFrames(span.frames, side, span.socket, span.entry, span.end);
    if (!Array.isArray(statuses)) return statuses;
    spans.push({ ...span, statuses });
  }
  let peerStatuses: TranscriptSearchStatusV1[] = [];
  if (peerSocket) {
    const peer = statusPayloads(trace)[peerSocket];
    if (peer !== undefined) {
      if (!Array.isArray(peer)) return { kind: 'malformed', difference: invalidOn(side, peerSocket)(
        statusPath(peerSocket), 'an array of search status frames', peer) };
      const statuses = validateFrames(peer, side, peerSocket, 0, peer.length - 1);
      if (!Array.isArray(statuses)) return statuses;
      peerStatuses = statuses;
    }
  }
  return { kind: 'valid', side, trace, spans, peerStatuses };
}

function healthyCatalog({ chats, lastErrorCode }: TranscriptSearchStatusV1, catalog: number): boolean {
  return chats.total === catalog && chats.failed === 0 && lastErrorCode === null
    && chats.indexed + chats.pending + chats.unindexed === catalog;
}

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

interface SpanProjection {
  withoutSamples: () => ObjectValue;
  isolated: () => boolean;
}

function readProjection(trace: ObjectValue, { socket, frames, entry, end }: ValidatedSpan, invalid: Invalid): SpanProjection | Malformed {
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
    return { kind: 'malformed', difference: invalid(trackPath, 'one global track event per search status', track[socket]) };
  }
  if (!Array.isArray(received) || positions.length !== frames.length) {
    return { kind: 'malformed', difference: invalid(receivePath, 'one receive tuple per search status', received) };
  }
  for (const [i, frame] of frames.entries()) {
    const phase = phaseOf(frame) ?? null;
    const event = events[i];
    if (!isObject(event) || Object.keys(event).length !== 3 || event.type !== TYPE || event.chat !== null || event.detail !== phase) {
      return { kind: 'malformed', difference: invalid(childPath(trackPath, i), 'the matching global status event', event) };
    }
    const slot = positions[i]!;
    const tuple = received[slot];
    if (!Array.isArray(tuple) || tuple.length !== 3 || tuple[0] !== null || tuple[2] !== phase) {
      return { kind: 'malformed', difference: invalid(childPath(receivePath, slot), 'the matching receive tuple', tuple) };
    }
  }
  const kept = (values: Json[]) => [...values.slice(0, entry + 1), ...values.slice(end)];
  const dropped = new Set(positions.slice(entry + 1, end));
  const left = positions[entry]!;
  const right = positions[end]!;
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

interface HealthySpan extends ValidatedSpan {
  catalog: number;
  start: TranscriptSearchStatusV1 & { resync: NonNullable<TranscriptSearchStatusV1['resync']> };
}

function selectHealthySpan(history: ValidatedHistory, socket: string, declaredCatalog?: number): HealthySpan | undefined {
  let match: HealthySpan | undefined;
  for (const span of history.spans) {
    if (span.socket !== socket || span.entry === 0) continue;
    const previous = readStatus(span.frames[span.entry - 1]!);
    if (!previous || previous.phase === 'rebuilding') continue;
    const start = span.statuses[0]!;
    const end = span.statuses.at(-1)!;
    const catalog = start.chats.total;
    if (!start.resync || catalog === 0 || declaredCatalog !== undefined && declaredCatalog !== catalog
      || !healthyCatalog(start, catalog) || start.queuedJobs > 1) continue;
    if (end.phase !== 'ready' || !healthyCatalog(end, catalog) || end.chats.indexed !== catalog
      || end.resync !== null || end.queuedJobs !== 0 || end.backlogRows !== 0 || end.activeChat !== null
      || redactedTime(span.frames[span.entry]) !== redactedTime(span.frames[span.end])) continue;
    if (match) return; // Competing healthy spans cannot establish a unique comparison window.
    match = { ...span, start: { ...start, resync: start.resync }, catalog };
  }
  return match;
}

interface ScopedPair {
  kind: 'scoped';
  socket: string;
  expected: { span: HealthySpan; projection: SpanProjection };
  actual: { span: HealthySpan; projection: SpanProjection };
}

const notTaken = { kind: 'unchanged' } as const;

function takeJurisdiction(left: ValidatedHistory, right: ValidatedHistory, declaration?: SearchRebuildProgress):
  ScopedPair | Malformed | typeof notTaken {
  const socket = declaration?.socket ?? '1';
  if (!isSocket(socket)) return notTaken;
  const before = selectHealthySpan(left, socket, declaration?.catalogChats);
  const after = selectHealthySpan(right, socket, declaration?.catalogChats);
  if (!before || !after || before.entry !== after.entry || firstDifference(before.frames[before.entry], after.frames[after.entry])
    || firstDifference(before.frames[before.end], after.frames[after.end])) return notTaken;

  const sockets = declaration ? [socket, declaration.separateSocket] : [socket];
  for (const history of [left, right]) {
    const observed = observedSockets(history.trace);
    if (observed.size !== sockets.length || !sockets.every(id => observed.has(id))
      || history.peerStatuses.some(status => status.phase === 'rebuilding' || status.resync !== null)) return notTaken;
  }
  const a = readProjection(left.trace, before, invalidOn(left.side, socket));
  if ('kind' in a) return a;
  const b = readProjection(right.trace, after, invalidOn(right.side, socket));
  if ('kind' in b) return b;
  if (!a.isolated() || !b.isolated()) return notTaken;
  return { kind: 'scoped', socket, expected: { span: before, projection: a }, actual: { span: after, projection: b } };
}

function validateSerialResync(pair: ScopedPair, side: Side): Difference | undefined {
  const { entry, catalog, start, frames, statuses } = pair[side].span;
  const path = statusPath(pair.socket);
  const invalid = invalidOn(side, pair.socket);
  if (start.resync.totalChats !== catalog) {
    return invalid(`${childPath(path, entry)}.status.resync.totalChats`, 'the fixed catalog size', start.resync.totalChats);
  }
  let completed = start.resync.completedChats;
  let indexed = start.chats.indexed;
  let active = start.activeChat;
  const redacted = redactedTime(frames[entry]);
  for (let offset = 1; offset < statuses.length - 1; offset++) {
    const index = entry + offset;
    const frame = frames[index]!;
    const item = childPath(path, index);
    const status = statuses[offset]!;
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
    if (queuedJobs > 1) return fail('queuedJobs', 'at most one serial resync job', queuedJobs);
    if (activeChat && active && resync.completedChats === completed
      && (activeChat.total !== active.total || activeChat.position < active.position)) {
      return fail('activeChat', 'nondecreasing position within the same serial job', activeChat);
    }
    active = activeChat ?? (resync.completedChats === completed ? active : null);
    completed = resync.completedChats;
    indexed = chats.indexed;
  }
}

export type RebuildAlignment =
  | typeof notTaken
  | Malformed
  | { kind: 'sampled'; values: [ObjectValue, ObjectValue]; sampled: SampledRebuild };

function foldSampledResync(pair: ScopedPair): RebuildAlignment {
  const difference = validateSerialResync(pair, 'expected') ?? validateSerialResync(pair, 'actual');
  if (difference) return { kind: 'malformed', difference };
  const sample = ({ entry, end, frames }: HealthySpan): SampleSpan =>
    ({ entry, ready: end, samples: frames.slice(entry + 1, end) });
  const expected = sample(pair.expected.span);
  const actual = sample(pair.actual.span);
  if (!firstDifference(expected.samples, actual.samples)) return notTaken;
  return {
    kind: 'sampled',
    values: [pair.expected.projection.withoutSamples(), pair.actual.projection.withoutSamples()],
    sampled: { socket: pair.socket, expected, actual },
  };
}

/**
 * Discover each history independently, validate universal status invariants, take jurisdiction
 * over matching isolated spans, then enforce serial accounting and fold their samples.
 * Universal validation precedes any decision not to take a span; serial rules require a ScopedPair.
 */
export function alignSearchRebuildProgress(expected: Json | undefined, actual: Json | undefined, declaration?: SearchRebuildProgress): RebuildAlignment {
  const discovered = {
    expected: discoverHistory(expected, 'expected'),
    actual: discoverHistory(actual, 'actual'),
  };
  const left = validateHistory(discovered.expected, declaration?.separateSocket);
  if (left.kind === 'malformed') return left;
  const right = validateHistory(discovered.actual, declaration?.separateSocket);
  if (right.kind === 'malformed') return right;

  const scope = takeJurisdiction(left, right, declaration);
  return scope.kind === 'scoped' ? foldSampledResync(scope) : scope;
}
