import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseLane, type Lane } from './suite-lanes.js';
import { isObject, parseJsonPath, type Json } from './wildcard.js';

export type TraceExclusion = { suite: string; reason: string } & (
  { test: string; path?: string } | { chat: string | null; type: string }
);

export const traceGroup = (chat: string | null, type: string): string => JSON.stringify([chat, type]);

// The server publishes its first search status on a startup timer, so a socket receives that
// frame only by attaching before the timer fires. No implementation can promise it to a test
// socket: the projection leaves the frame out on every side, and these tests pin the publication.
// The original-side check covers the wiring's broadcast of a status, not the startup timer.
export const STARTUP_SEARCH_STATUS = {
  group: traceGroup(null, 'transcript-search-status'),
  reason: 'startup timer versus socket attach',
  pinnedBy: [
    'rust/garcon-controller/src/server/tests/search_status.rs: broadcasts_initial_disabled_transcript_search_status_to_browser_sockets',
    'server/controller/__tests__/server-event-wiring.test.js: [TLV5-SEARCH.09-WS-03] broadcasts workspace transcript search status',
  ],
} as const;

export const RESTART_METADATA_REFRESH = {
  group: traceGroup(null, 'chat-list-refresh-requested'),
  reason: 'startup metadata repair versus replacement socket attach',
  pinnedBy: [
    'rust/garcon-controller/src/server/tests/agent_command_faults/http_runs.rs: handoff_details_expose_ledger_metadata_only_after_startup_repair',
    'rust/garcon-controller/src/server/tests/agent_command_faults/transcript_publication.rs: invalidates_the_browser_list_once_after_paced_startup_metadata_repair_completes',
  ],
} as const;

export function isUnstableOriginal(entry: TraceExclusion): entry is TraceExclusion & { test: string; path: '$.broadcasts' } {
  return 'test' in entry && entry.path === '$.broadcasts';
}

export function isSuiteTracePath(path: string): boolean {
  return /^\$\.(?:broadcasts|broadcastOrder|chatOrder|receiveOrder|replyPayloads)(?:[.\[]|$)/.test(path);
}

export const isReceiveOrderPath = (path: string): boolean => /^\$\.receiveOrder(?:[.\[]|$)/.test(path);

export function broadcastExclusions(entries: readonly TraceExclusion[]): TraceExclusion[] {
  return entries.filter(entry => !('test' in entry) || entry.path !== undefined && isSuiteTracePath(entry.path));
}

export async function readTraceExclusions(repoRoot: string, lane: Lane): Promise<TraceExclusion[]> {
  const entries = JSON.parse(await readFile(join(repoRoot, 'rust/parity/trace-unstable.json'), 'utf8')) as Json;
  if (!Array.isArray(entries)) throw new Error('Trace exclusions must be an array');
  return entries.map((entry, index) => {
    if (isObject(entry) && typeof entry.suite === 'string' && entry.suite && typeof entry.reason === 'string' && entry.reason.trim()) {
      const { suite, reason } = entry;
      const scope = entry.lane === undefined ? 'local' : typeof entry.lane === 'string' ? parseLane(entry.lane) : undefined;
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
  }).filter(entry => entry.scope === lane).map(({ scope: _scope, ...exclusion }) => exclusion);
}
