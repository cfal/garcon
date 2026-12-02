import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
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

export async function readSearchRebuildProgress(repoRoot: string, lane: Lane): Promise<SearchRebuildProgress[]> {
  const entries = JSON.parse(await readFile(join(repoRoot, 'parity/search-rebuild-progress.json'), 'utf8')) as Json;
  if (!Array.isArray(entries)) throw new Error('Search rebuild progress allowances must be an array');
  return entries.flatMap((entry, index) => {
    if (!isObject(entry) || Object.keys(entry).length !== 5 || typeof entry.lane !== 'string'
      || typeof entry.suite !== 'string' || !entry.suite || typeof entry.test !== 'string' || !entry.test
      || typeof entry.socket !== 'string' || !/^[1-9][0-9]*$/.test(entry.socket)
      || typeof entry.reason !== 'string' || !entry.reason.trim()) {
      throw new Error(`Invalid search rebuild progress allowance at index ${index}`);
    }
    return parseLane(entry.lane) === lane
      ? [{ suite: entry.suite, test: entry.test, socket: entry.socket, reason: entry.reason }] : [];
  });
}

interface Progress {
  phase: string;
  total: number;
  indexed: number;
  failed: number;
  resync: { completed: number; total: number } | undefined;
  lastErrorCode: Json | undefined;
}

const count = (value: Json | undefined): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;

function progress(frame: Json): Progress | undefined {
  if (!isObject(frame) || frame.type !== TYPE || !isObject(frame.status)) return;
  const { phase, chats, resync, lastErrorCode } = frame.status;
  if (typeof phase !== 'string' || !isObject(chats) || !count(chats.total) || !count(chats.indexed) || !count(chats.failed)) return;
  const valid = isObject(resync) && count(resync.completedChats) && count(resync.totalChats);
  if (resync !== null && !valid) return;
  return {
    phase, total: chats.total, indexed: chats.indexed, failed: chats.failed, lastErrorCode,
    resync: valid ? { completed: resync.completedChats as number, total: resync.totalChats as number } : undefined,
  };
}

// Returns the indexes of the snapshots between the first rebuilding edge and the ready that ends
// it, when every one is progress of that rebuild; otherwise none, so the comparison sees them all.
export function intermediateRebuildSnapshots(frames: readonly Json[]): number[] {
  const statuses = frames.map(progress);
  const edge = statuses.findIndex(status => status?.phase === 'rebuilding');
  if (edge === -1) return [];
  const end = statuses.findIndex((status, index) => index > edge && status?.phase !== 'rebuilding');
  const first = statuses[edge]!;
  if (statuses[end]?.phase !== 'ready') return [];
  let previous = first;
  for (let index = edge + 1; index <= end; index++) {
    // A frame without a readable status ends the scan above, so every frame up to `end` has one.
    const current = statuses[index]!;
    if (current.total !== first.total || current.indexed < previous.indexed
      || current.failed < previous.failed || current.indexed + current.failed > first.total) return [];
    if (index === end) break;
    // The edge and every earlier snapshot name this resync once the first snapshot matched it.
    const { resync } = current;
    if (!resync || resync.total !== first.resync?.total || resync.completed < previous.resync!.completed
      || resync.completed > resync.total || current.lastErrorCode !== first.lastErrorCode) return [];
    previous = current;
  }
  return Array.from({ length: end - edge - 1 }, (_, offset) => edge + 1 + offset);
}

// Removes accepted snapshots from the socket's broadcast group, search status track and receive
// order together; when those streams do not hold the same frames, nothing is removed.
export function withoutIntermediateRebuildProgress(trace: Json | undefined, socket: string): { trace: Json | undefined; accepted: number } {
  const unchanged = { trace, accepted: 0 };
  if (!isObject(trace) || !isObject(trace.broadcasts)) return unchanged;
  const group = trace.broadcasts[GROUP];
  const frames = isObject(group) ? group[socket] : undefined;
  if (!isObject(group) || !Array.isArray(frames)) return unchanged;
  const dropped = new Set(intermediateRebuildSnapshots(frames));
  if (!dropped.size) return unchanged;
  const kept = <T>(values: readonly T[]) => values.filter((_, index) => !dropped.has(index));
  const result: Record<string, Json> = { ...trace, broadcasts: { ...trace.broadcasts, [GROUP]: { ...group, [socket]: kept(frames) } } };

  const track = isObject(trace.chatOrder) && isObject(trace.chatOrder[TYPE]) ? trace.chatOrder[TYPE] : undefined;
  const scopes = track && isObject(track[socket]) ? track[socket] : undefined;
  if (track && scopes) {
    const events = scopes.global;
    if (!Array.isArray(events) || events.length !== frames.length) return unchanged;
    result.chatOrder = { ...trace.chatOrder as Record<string, Json>, [TYPE]: { ...track, [socket]: { ...scopes, global: kept(events) } } };
  }

  const received = isObject(trace.receiveOrder) ? trace.receiveOrder[socket] : undefined;
  if (Array.isArray(received)) {
    let ordinal = -1;
    const remaining = received.filter(entry => {
      if (!Array.isArray(entry) || entry[0] !== null || entry[1] !== TYPE) return true;
      ordinal += 1;
      return !dropped.has(ordinal);
    });
    if (ordinal + 1 !== frames.length) return unchanged;
    result.receiveOrder = { ...trace.receiveOrder as Record<string, Json>, [socket]: remaining };
  }
  return { trace: result, accepted: dropped.size };
}
