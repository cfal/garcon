import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { isTranscriptSearchStatusV1, type TranscriptSearchStatusV1 } from '../../../common/chat-search.js';
import { parseLane, type Lane } from './suite-lanes.js';
import { isObject, type Json } from './wildcard.js';

// Both implementations publish search phase edges at once and coalesce same-phase progress for
// 250 ms (A3 in known-differences.md, ADR-033), so a rebuild that outlasts the window sends
// intermediate rebuilding snapshots. A declared title accepts them on one socket, only as progress
// of the rebuild its recording already shows; every other frame stays strict.
export interface SearchRebuildProgress {
  suite: string;
  test: string;
  socket: string;
  reason: string;
}

export interface AcceptedRebuildProgress {
  suite: string;
  test: string;
  socket: string;
  accepted: number;
}

const TYPE = 'transcript-search-status';
const GROUP = JSON.stringify([null, TYPE]);

// An entry fits a search title only when, on its lane, the received side may gain snapshots of its
// first rebuilding run alone, that run ends in ready with a non-null resync and counts within the
// total, and one socket carries them; the title keeps a strict golden. One entry per lane and title.
// The allowance filters only the received side and never consults the golden, so it cannot become a
// general A3 rule as written: a strict golden that itself records an edge, valid progress and ready would
// make an identical capture fail against itself. A future general rule should preserve every recorded
// progress frame and its order, and leave deliberately tested cadence and socket routing observable.
export async function readSearchRebuildProgress(repoRoot: string, lane: Lane): Promise<SearchRebuildProgress[]> {
  const entries = JSON.parse(await readFile(join(repoRoot, 'server/parity/search-rebuild-progress.json'), 'utf8')) as Json;
  if (!Array.isArray(entries)) throw new Error('Search rebuild progress allowances must be an array');
  const keys = new Set<string>();
  return entries.flatMap((entry, index) => {
    if (!isObject(entry) || Object.keys(entry).length !== 5 || typeof entry.lane !== 'string'
      || typeof entry.suite !== 'string' || !entry.suite || typeof entry.test !== 'string' || !entry.test
      || typeof entry.socket !== 'string' || !/^[1-9][0-9]*$/.test(entry.socket)
      || typeof entry.reason !== 'string' || !entry.reason.trim()) {
      throw new Error(`Invalid search rebuild progress allowance at index ${index}`);
    }
    const entryLane = parseLane(entry.lane);
    const key = JSON.stringify([entryLane, entry.suite, entry.test]);
    if (keys.has(key)) throw new Error(`Duplicate search rebuild progress allowance at index ${index}`);
    keys.add(key);
    return entryLane === lane ? [{ suite: entry.suite, test: entry.test, socket: entry.socket, reason: entry.reason }] : [];
  });
}

// Captures replace each publication time with this token; validation substitutes a canonical time.
const TIMESTAMP_TOKEN = '{{timestamp}}';
const VALIDATION_TIME = '1970-01-01T00:00:00.000Z';

// Reads a frame as a valid V1 status whose chat counts follow both publishers' accounting:
// server/legacy/server-agents/common/src/search/transcript-search-service.ts #publishIfChanged and
// server/crates/garcon-search/src/transcript_search_service/status.rs set unindexed this way.
function readStatus(frame: Json): TranscriptSearchStatusV1 | undefined {
  if (!isObject(frame) || Object.keys(frame).length !== 2 || frame.type !== TYPE || !isObject(frame.status)) return;
  const candidate = frame.status.updatedAt === TIMESTAMP_TOKEN ? { ...frame.status, updatedAt: VALIDATION_TIME } : frame.status;
  if (!isTranscriptSearchStatusV1(candidate)) return;
  const { total, indexed, pending, failed, unindexed } = candidate.chats;
  return unindexed === Math.max(0, total - indexed - pending - failed) ? candidate : undefined;
}

// Returns the indexes of the snapshots between the first rebuilding edge and the ready that ends
// it, when every one is progress of that rebuild; otherwise none, so the comparison sees them all.
// Backlog, queue and active-chat progress may vary; every other field is fixed or monotone.
export function intermediateRebuildSnapshots(frames: readonly Json[]): number[] {
  const statuses = frames.map(readStatus);
  const edge = statuses.findIndex(status => status?.phase === 'rebuilding');
  if (edge === -1) return [];
  // A frame that is not a valid status ends the scan, so it is never dropped.
  const end = statuses.findIndex((status, index) => index > edge && status?.phase !== 'rebuilding');
  const first = statuses[edge]!;
  if (statuses[end]?.phase !== 'ready') return [];
  let previous = first;
  for (let index = edge + 1; index <= end; index++) {
    const current = statuses[index]!;
    const { chats } = current;
    if (chats.total !== first.chats.total || chats.indexed < previous.chats.indexed
      || chats.failed < previous.chats.failed || chats.indexed + chats.pending + chats.failed > first.chats.total) return [];
    if (index === end) break;
    // The edge and every earlier snapshot name this resync once the first snapshot matched it.
    const { resync } = current;
    if (!resync || resync.totalChats !== first.resync?.totalChats
      || resync.completedChats < previous.resync!.completedChats || current.lastErrorCode !== first.lastErrorCode) return [];
    previous = current;
  }
  return Array.from({ length: end - edge - 1 }, (_, offset) => edge + 1 + offset);
}

const phaseOf = (frame: Json): Json => isObject(frame) && isObject(frame.status) ? frame.status.phase ?? null : null;

const isTrackEvent = (event: Json, phase: Json): boolean => isObject(event) && Object.keys(event).length === 3
  && event.type === TYPE && event.chat === null && event.detail === phase;

const isReceivedEvent = (entry: Json, phase: Json): boolean => Array.isArray(entry) && entry.length === 3
  && entry[0] === null && entry[1] === TYPE && entry[2] === phase;

// Removes accepted snapshots from the socket's broadcast group, search status track and receive
// order together. All three streams must hold the same frames, ordinal by ordinal, or nothing is removed.
export function withoutIntermediateRebuildProgress(trace: Json | undefined, socket: string): { trace: Json | undefined; accepted: number } {
  const unchanged = { trace, accepted: 0 };
  if (!isObject(trace) || !isObject(trace.broadcasts) || !isObject(trace.chatOrder) || !isObject(trace.receiveOrder)) return unchanged;
  const group = trace.broadcasts[GROUP];
  const frames = isObject(group) ? group[socket] : undefined;
  const track = trace.chatOrder[TYPE];
  const scopes = isObject(track) ? track[socket] : undefined;
  const events = isObject(scopes) ? scopes.global : undefined;
  const received = trace.receiveOrder[socket];
  if (!isObject(group) || !Array.isArray(frames) || !isObject(track) || !isObject(scopes) || Object.keys(scopes).length !== 1
    || !Array.isArray(events) || !Array.isArray(received)) return unchanged;
  const searchEntries = received.filter(entry => Array.isArray(entry) && entry[1] === TYPE);
  if (events.length !== frames.length || searchEntries.length !== frames.length
    || frames.some((frame, index) => !isTrackEvent(events[index]!, phaseOf(frame)) || !isReceivedEvent(searchEntries[index]!, phaseOf(frame)))) {
    return unchanged;
  }
  const dropped = new Set(intermediateRebuildSnapshots(frames));
  if (!dropped.size) return unchanged;
  const kept = <T>(values: readonly T[]) => values.filter((_, index) => !dropped.has(index));
  let ordinal = -1;
  const remaining = received.filter(entry => {
    if (!Array.isArray(entry) || entry[1] !== TYPE) return true;
    ordinal += 1;
    return !dropped.has(ordinal);
  });
  return {
    trace: {
      ...trace,
      broadcasts: { ...trace.broadcasts, [GROUP]: { ...group, [socket]: kept(frames) } },
      chatOrder: { ...trace.chatOrder, [TYPE]: { ...track, [socket]: { ...scopes, global: kept(events) } } },
      receiveOrder: { ...trace.receiveOrder, [socket]: remaining },
    },
    accepted: dropped.size,
  };
}
