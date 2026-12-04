import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseLane, type Lane } from './suite-lanes.js';
import { isObject, parseJsonPath, type Json } from './wildcard.js';

export type TraceExclusion = { suite: string; reason: string } & (
  { test: string; path?: string } | { chat: string | null; type: string }
);

export const traceGroup = (chat: string | null, type: string): string => JSON.stringify([chat, type]);

// Repair completes with one refetch request, not a durable state transition.
// See legacy/server/controller/server-event-wiring.ts:778 and
// crates/garcon-http/src/server_event_wiring.rs:287.
export const RESTART_METADATA_REFRESH = {
  group: traceGroup(null, 'chat-list-refresh-requested'),
  reason: 'startup one-shot refresh a later socket may not observe',
} as const;

export function isUnstableOriginal(entry: TraceExclusion): entry is TraceExclusion & { test: string; path: '$.broadcasts' } {
  return 'test' in entry && entry.path === '$.broadcasts';
}

export function isSuiteTracePath(path: string): boolean {
  return /^\$\.(?:broadcasts|broadcastOrder|chatOrder|receiveOrder|replyPayloads)(?:[.\[]|$)/.test(path);
}

export const isReceiveOrderPath = (path: string): boolean => /^\$\.receiveOrder(?:[.\[]|$)/.test(path);

export function broadcastExclusions(entries: readonly TraceExclusion[]): TraceExclusion[] {
  return entries.filter(entry => !('test' in entry) || entry.path === undefined || isSuiteTracePath(entry.path));
}

export async function readTraceExclusions(repoRoot: string, lane: Lane): Promise<TraceExclusion[]> {
  return parseTraceExclusions(JSON.parse(await readFile(join(repoRoot, 'parity/trace-unstable.json'), 'utf8')), lane);
}

export function parseTraceExclusions(entries: Json, lane: Lane): TraceExclusion[] {
  if (!Array.isArray(entries)) throw new Error('Trace exclusions must be an array');
  return entries.map((entry, index) => {
    if (isObject(entry) && typeof entry.suite === 'string' && entry.suite && typeof entry.reason === 'string' && entry.reason.trim()) {
      const { suite, reason } = entry;
      // A pathless exclusion without a lane declares the whole test unstable on every lane.
      const scope = entry.lane === undefined ? (typeof entry.test === 'string' && !Object.hasOwn(entry, 'path') ? 'all' : 'local')
        : typeof entry.lane === 'string' ? parseLane(entry.lane) : undefined;
      if (scope === undefined) throw new Error(`Invalid trace exclusion lane at index ${index}`);
      if (typeof entry.test === 'string' && entry.test && !Object.hasOwn(entry, 'type') && !Object.hasOwn(entry, 'chat')) {
        if (!Object.hasOwn(entry, 'path')) return { suite, reason, test: entry.test, scope };
        if (typeof entry.path === 'string' && parseJsonPath(entry.path).length > 0) {
          if (entry.path === '$.broadcasts' && entry.lane === undefined) {
            throw new Error(`Unstable original trace requires an explicit lane at index ${index}`);
          }
          return { suite, reason, test: entry.test, path: entry.path, scope };
        }
      }
      if (!Object.hasOwn(entry, 'test') && !Object.hasOwn(entry, 'path') && typeof entry.type === 'string' && entry.type && (entry.chat === null || typeof entry.chat === 'string')) {
        return { suite, reason, chat: entry.chat, type: entry.type, scope };
      }
    }
    throw new Error(`Invalid trace exclusion at index ${index}`);
  }).filter(entry => entry.scope === lane || entry.scope === 'all').map(({ scope: _scope, ...exclusion }) => exclusion);
}
