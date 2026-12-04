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
type Side = 'expected' | 'actual';
type Problem = { kind: 'problem'; difference: Difference };

const object = (value: Json | undefined): ObjectValue => isObject(value) ? value : {};
const statusOf = (frame: Json | undefined): ObjectValue => object(object(frame).status);
const phaseOf = (frame: Json | undefined): Json | undefined => statusOf(frame).phase;
const redactedTime = (frame: Json | undefined): boolean => statusOf(frame).updatedAt === '{{timestamp}}';
const statusPayloads = (trace: ObjectValue) => object(object(trace.broadcasts)[SEARCH_STATUS_GROUP]);
const statusPath = (socket: string) => childPath(childPath('$.broadcasts', SEARCH_STATUS_GROUP), socket);

function problem(side: Side, socket: string, path: string, expected: string, actual: Json | undefined): Problem {
  return { kind: 'problem', difference: {
    path, kind: 'value', expected: `${expected} (${side} socket ${socket})`, actual: JSON.stringify(actual) ?? '<missing>',
  } };
}

interface AnchoredSpan {
  socket: string;
  frames: Json[];
  entry: number;
  end: number;
  start: TranscriptSearchStatusV1 & { resync: NonNullable<TranscriptSearchStatusV1['resync']> };
  catalog: number;
}

interface HealthySpan extends AnchoredSpan {
  statuses: TranscriptSearchStatusV1[];
}

function readStatus(frame: Json): TranscriptSearchStatusV1 | undefined {
  const envelope = object(frame);
  const status = statusOf(frame);
  if (Object.keys(envelope).length !== 2 || envelope.type !== TYPE) return;
  // Validate the redacted publication time without changing the value used for anchor comparison.
  const candidate = redactedTime(frame) ? { ...status, updatedAt: '1970-01-01T00:00:00.000Z' } : status;
  if (isTranscriptSearchStatusV1(candidate)) return candidate;
}

function healthyCatalog({ chats, lastErrorCode }: TranscriptSearchStatusV1, catalog: number): boolean {
  return chats.total === catalog && chats.failed === 0 && lastErrorCode === null
    && chats.indexed + chats.pending + chats.unindexed === catalog;
}

function findHealthySpan(frames: Json[], socket: string, declaredCatalog?: number): HealthySpan | undefined {
  let match: AnchoredSpan | undefined;
  for (let entry = 1; entry < frames.length; entry++) {
    if (phaseOf(frames[entry]) !== 'rebuilding') continue;
    const previous = readStatus(frames[entry - 1]!);
    if (!previous || previous.phase === 'rebuilding') continue;
    const start = readStatus(frames[entry]!);
    if (!start?.resync) continue;
    const catalog = start.chats.total;
    if (catalog === 0 || (declaredCatalog !== undefined && declaredCatalog !== catalog)
      || !healthyCatalog(start, catalog) || start.queuedJobs > 1) continue;
    let end = entry + 1;
    for (; end < frames.length; end++) {
      const phase = phaseOf(frames[end]);
      if (phase === 'ready' || phase === 'disabled' || phase === 'opening' || phase === 'degraded' || phase === 'failed') break;
    }
    if (end === frames.length) continue;
    const ready = readStatus(frames[end]!);
    if (!ready || ready.phase !== 'ready' || !healthyCatalog(ready, catalog) || ready.chats.indexed !== catalog
      || ready.resync !== null || ready.queuedJobs !== 0 || ready.backlogRows !== 0 || ready.activeChat !== null) continue;
    if (match) return; // Competing healthy anchors are not a unique observation.
    match = { socket, frames, entry, end, catalog, start: { ...start, resync: start.resync } };
  }
  if (!match) return;
  const redacted = redactedTime(frames[match.entry]);
  const statuses: TranscriptSearchStatusV1[] = [];
  for (let i = match.entry; i <= match.end; i++) {
    const frame = frames[i]!;
    const status = readStatus(frame);
    if (!status || redactedTime(frame) !== redacted) return;
    statuses.push(status);
  }
  return { ...match, statuses };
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

const plain = { kind: 'unchanged' } as const;

interface SpanProjection {
  anchorTuples: readonly [Json, Json];
  withoutSamples: () => ObjectValue;
}

function readIsolatedProjection(trace: ObjectValue, { socket, frames, entry, end }: HealthySpan, side: Side):
  SpanProjection | Problem | typeof plain {
  const receive = object(trace.receiveOrder);
  const received = receive[socket];
  if (!Array.isArray(received)) return plain;
  const positions = received.flatMap((event, i) => Array.isArray(event) && event[1] === TYPE ? [i] : []);
  const receivePath = childPath('$.receiveOrder', socket);
  if (positions.length !== frames.length) {
    return problem(side, socket, receivePath, 'one receive tuple per search status', received);
  }
  const start = positions[entry]!;
  const ready = positions[end]!;
  const dropped = new Set(positions.slice(entry + 1, end));
  const tupleProblem = (index: number, phase: Json) => {
    const slot = positions[index]!;
    const tuple = received[slot];
    if (!Array.isArray(tuple) || tuple.length !== 3 || tuple[0] !== null || tuple[2] !== phase) {
      return problem(side, socket, childPath(receivePath, slot), 'the matching receive tuple', tuple);
    }
  };
  // Each anchor is bound to its own socket's status ordinal, not the other history's raw offset.
  const contradictoryAnchor = tupleProblem(entry, 'rebuilding') ?? tupleProblem(end, 'ready');
  if (contradictoryAnchor) return contradictoryAnchor;
  if (!isolatedWindow(trace, socket, received, start, ready, dropped)) return plain;

  const tracks = object(trace.chatOrder);
  const track = object(tracks[TYPE]);
  const scopes = object(track[socket]);
  const events = scopes.global;
  const trackPath = childPath(childPath(childPath('$.chatOrder', TYPE), socket), 'global');
  if (!Array.isArray(events) || Object.keys(scopes).length !== 1 || events.length !== frames.length) {
    return problem(side, socket, trackPath, 'one global track event per search status', track[socket]);
  }
  for (const [i, frame] of frames.entries()) {
    const phase = phaseOf(frame) ?? null;
    const contradiction = tupleProblem(i, phase);
    if (contradiction) return contradiction;
    const event = events[i];
    if (!isObject(event) || Object.keys(event).length !== 3 || event.type !== TYPE || event.chat !== null || event.detail !== phase) {
      return problem(side, socket, childPath(trackPath, i), 'the matching global status event', event);
    }
  }
  const kept = (values: Json[]) => [...values.slice(0, entry + 1), ...values.slice(end)];
  return {
    anchorTuples: [received[start]!, received[ready]!],
    withoutSamples: () => ({
      ...trace,
      broadcasts: { ...object(trace.broadcasts), [SEARCH_STATUS_GROUP]: { ...statusPayloads(trace), [socket]: kept(frames) } },
      chatOrder: { ...tracks, [TYPE]: { ...track, [socket]: { global: kept(events) } } },
      receiveOrder: { ...receive, [socket]: received.filter((_, i) => !dropped.has(i)) },
    }),
  };
}

interface EligibleResync {
  kind: 'eligible';
  span: HealthySpan;
  projection: SpanProjection;
}

function qualifyHistory(value: Json | undefined, side: Side, declaration?: SearchRebuildProgress): EligibleResync | Problem | typeof plain {
  const trace = object(value);
  const socket = declaration?.socket ?? '1';
  const frames = statusPayloads(trace)[socket];
  if (!isSocket(socket) || !Array.isArray(frames)) return plain;
  const observed = observedSockets(trace);
  if (declaration) {
    if (observed.size !== 2 || !observed.has(socket) || !observed.has(declaration.separateSocket)) return plain;
    const peer = statusPayloads(trace)[declaration.separateSocket];
    if (peer !== undefined && (!Array.isArray(peer) || !peer.every(frame => {
      const status = readStatus(frame);
      return status && status.phase !== 'rebuilding' && status.resync === null;
    }))) return plain;
  } else if (observed.size !== 1 || !observed.has(socket)) return plain;

  const span = findHealthySpan(frames, socket, declaration?.catalogChats);
  if (!span) return plain;
  const projection = readIsolatedProjection(trace, span, side);
  if ('kind' in projection) return projection;
  return { kind: 'eligible', span, projection };
}

function validateSerialResync({ span }: EligibleResync, side: Side): Problem | undefined {
  const { socket, entry, catalog, start, statuses } = span;
  const path = statusPath(socket);
  const fail = (index: number, field: string, rule: string, actual: Json) =>
    problem(side, socket, `${childPath(path, index)}.status.${field}`, rule, actual);
  if (start.resync.totalChats !== catalog) {
    return fail(entry, 'resync.totalChats', 'the fixed catalog size', start.resync.totalChats);
  }
  if (start.activeChat !== null && start.queuedJobs === 0) {
    return fail(entry, 'queuedJobs', 'a queued job for the active chat', start.queuedJobs);
  }
  let completed = start.resync.completedChats;
  let indexed = start.chats.indexed;
  let active = start.activeChat;
  for (let offset = 1; offset < statuses.length - 1; offset++) {
    const index = entry + offset;
    const status = statuses[offset]!;
    const { chats, resync, activeChat, queuedJobs, lastErrorCode } = status;
    if (lastErrorCode !== null) return fail(index, 'lastErrorCode', 'no error in the healthy resync', lastErrorCode);
    if (!healthyCatalog(status, catalog) || chats.indexed < indexed) {
      return fail(index, 'chats', 'a fixed healthy catalog with exact accounting and nondecreasing indexed chats', chats);
    }
    if (!resync || resync.totalChats !== catalog || resync.completedChats < completed) {
      return fail(index, 'resync', 'a single fixed resync with bounded, nondecreasing completion', resync);
    }
    if (activeChat !== null && queuedJobs === 0) return fail(index, 'queuedJobs', 'a queued job for the active chat', queuedJobs);
    if (queuedJobs > 1) return fail(index, 'queuedJobs', 'at most one serial resync job', queuedJobs);
    if (activeChat && active && resync.completedChats === completed
      && (activeChat.total !== active.total || activeChat.position < active.position)) {
      return fail(index, 'activeChat', 'nondecreasing position within the same serial job', activeChat);
    }
    active = activeChat ?? (resync.completedChats === completed ? active : null);
    completed = resync.completedChats;
    indexed = chats.indexed;
  }
}

type ValidResync = Omit<EligibleResync, 'kind'> & { kind: 'valid' };

function compareSide(trace: Json | undefined, side: Side, declaration?: SearchRebuildProgress): ValidResync | Problem | typeof plain {
  const eligible = qualifyHistory(trace, side, declaration);
  if (eligible.kind !== 'eligible') return eligible;
  return validateSerialResync(eligible, side) ?? { ...eligible, kind: 'valid' };
}

export function recordedSearchRebuildProblem(trace: Json, declaration?: SearchRebuildProgress): Difference | undefined {
  const result = compareSide(trace, 'expected', declaration);
  if (result.kind === 'problem') return result.difference;
}

export type RebuildAlignment =
  | typeof plain
  | Problem
  | { kind: 'sampled'; values: [ObjectValue, ObjectValue]; sampled: SampledRebuild };

function foldPairedResyncs(left: ValidResync, right: ValidResync): RebuildAlignment {
  const { span: before } = left;
  const { span: after } = right;
  if (before.socket !== after.socket || firstDifference(before.frames[before.entry], after.frames[after.entry])
    || firstDifference(before.frames[before.end], after.frames[after.end])
    || firstDifference([...left.projection.anchorTuples], [...right.projection.anchorTuples])) return plain;
  const sample = ({ entry, end, frames }: HealthySpan): SampleSpan =>
    ({ entry, ready: end, samples: frames.slice(entry + 1, end) });
  const expected = sample(before);
  const actual = sample(after);
  if (!firstDifference(expected.samples, actual.samples)) return plain;
  return {
    kind: 'sampled',
    values: [left.projection.withoutSamples(), right.projection.withoutSamples()],
    sampled: { socket: before.socket, expected, actual },
  };
}

/**
 * Removes frames only when both spans are eligible, valid and anchored alike, and rejects serial accounting violations in an eligible span.
 * This is not a general validator of search-status traces.
 */
export function alignSearchRebuildProgress(expected: Json | undefined, actual: Json | undefined, declaration?: SearchRebuildProgress): RebuildAlignment {
  const left = compareSide(expected, 'expected', declaration);
  if (left.kind === 'problem') return left;
  const right = compareSide(actual, 'actual', declaration);
  if (right.kind === 'problem') return right;
  return left.kind === 'valid' && right.kind === 'valid' ? foldPairedResyncs(left, right) : plain;
}
