import { isNoticeBatch, NoticeRows } from './notice-order.js';
import { isObject, type Json } from './wildcard.js';

const runEnd = new Set(['agent-run-finished', 'agent-run-failed']);
const turnEnd = new Set([...runEnd, 'chat-session-stopped']);
export const legacyChatOrderTypes = new Set([...turnEnd, 'chat-messages', 'chat-processing-updated']);
const sameType = new Set([
  'chat-title-updated', 'chat-project-path-updated', 'chat-activity-updated', 'executors-changed', 'transcript-search-status',
]);
const terminals = new Set([
  'terminal-attached', 'terminal-error', 'terminal-output', 'terminal-output-fragment', 'terminal-replay-batch',
  'terminal-replay-truncated', 'terminal-status', 'terminal-taken-over', 'terminal-terminated',
]);
const detachingErrors = new Set(['terminal-unavailable', 'terminal-backpressure', 'terminal-auth-expired']);

// Names the projection a strict golden was recorded with; every golden recorded before the stamp is older.
// Bump it whenever the projection changes what such a golden holds, because the comparer refuses an older
// stamp instead of comparing a native capture against tracks the golden never had.
export const PROJECTION_VERSION = 8;

export function orderFreeFrame(type: string): boolean {
  return type.endsWith('-invalidated') || [
    'chat-execution-control-updated', 'chat-list-refresh-requested', 'chat-read-updated-v1', 'chat-subscribed', 'settings-changed',
  ].includes(type);
}

type Event = { type: string; chat: string | null; detail?: Json };
export type ChatOrder = Record<string, Record<string, Record<string, Event[]>>>;
type Frame = { socket: string; chat: string | null; type: string; payload: Json; request?: string };

const coordinates = (rows: Json | undefined, key: string) =>
  Array.isArray(rows) ? rows.map(row => isObject(row) ? row[key] ?? null : null) : [];

export function executorAvailability(executors: Json | undefined): Json {
  return Array.isArray(executors) ? executors.map(executor => isObject(executor)
    ? [executor.id ?? null, executor.availability ?? null, isObject(executor.bulk) ? executor.bulk.availability ?? null : null]
    : null) : null;
}

export class ChatOrderProjection {
  readonly tracks: ChatOrder = {};
  private readonly deleted = new Set<string>();
  private readonly relocated = new Set<string>();
  private readonly endedRows = new Map<string, Set<Json>>();
  private readonly noticeRows = new Map<string, NoticeRows>();
  private readonly frontiers = new Map<string, number>();
  private readonly authExpired = new Set<string>();
  private readonly terminalClosed = new Set<string>();
  private readonly terminalTakenOver = new Set<string>();

  // See ADR-033, "Original WebSocket order guarantees", in docs/rust/DECISIONS.md.
  add({ socket, chat, type, payload, request }: Frame): void {
    if (!isObject(payload)) return;
    const append = (track: string, scope: string, detail?: Json) => {
      const event: Event = detail === undefined ? { type, chat } : { type, chat, detail };
      (((this.tracks[track] ??= {})[socket] ??= {})[scope] ??= []).push(event);
    };
    if (chat !== null) {
      const scope = JSON.stringify([socket, chat]);
      if (type === 'chat-session-deleted' || this.deleted.has(scope)) {
        append('deletion', chat);
        this.deleted.add(scope);
      }
      if (type === 'chat-project-path-updated') this.relocated.add(scope);
      if (type === 'chat-messages') {
        const window = JSON.stringify([socket, chat, payload.transcriptViewId ?? null]);
        const first = payload.firstOrdinal;
        const last = payload.lastOrdinal;
        const previous = this.frontiers.get(window);
        if (typeof first === 'number' && typeof last === 'number') {
          // Rows and independent notices share one ordinal space, so a frame never repeats or precedes a delivered
          // ordinal. A replay restarts the view at its first row and is judged from there.
          const replay = first === 1 && !isNoticeBatch(payload);
          if (previous !== undefined && first <= previous && !replay) append('transcriptGaps', chat, [first, previous]);
          else if (previous !== undefined && first > previous + 1) append('transcriptGaps', chat, [previous + 1, first - 1]);
          this.frontiers.set(window, replay ? last : Math.max(previous ?? last, last));
        }
        const projector = this.noticeRows.get(scope) ?? new NoticeRows();
        this.noticeRows.set(scope, projector);
        const canonical = projector.project(payload);
        if (canonical.anchors) append('viewNotices', chat, [payload.transcriptViewId ?? null, canonical.anchors]);
        if (canonical.rows) {
          const row = canonical.rows;
          const ordinals = [row.transcriptViewId ?? null, row.firstOrdinal ?? null, row.lastOrdinal ?? null,
            coordinates(row.messages, 'ordinal')];
          append('transcript', chat, ordinals);
          const notices = Array.isArray(payload.messages) && payload.messages.length > 0 && payload.messages.every(entry =>
            isObject(entry) && isObject(entry.message) && entry.message.type === 'transcript-notice');
          if (!notices || typeof payload.turnId === 'string') append('turnRows', chat, ordinals);
          append('viewMessages', chat, payload.transcriptViewId ?? null);
        }
        if (typeof payload.turnId === 'string') {
          const ended = this.endedRows.get(scope) ?? new Set<Json>();
          this.endedRows.set(scope, ended.add(payload.turnId));
        }
      }
      if (type === 'chat-processing-updated') append('processing', chat, payload.phase ?? null);
      if (runEnd.has(type)) {
        append('processing', chat, payload.turnId ?? null);
        append('turnRows', chat, payload.turnId ?? null);
        append('lifetime', chat, payload.turnId ?? null);
      }
      if (type === 'chat-session-created') append('lifetime', chat);
      if (type === 'chat-transcript-replaced') {
        const view = [payload.previousTranscriptViewId ?? null, payload.transcriptViewId ?? null];
        append('viewMessages', chat, view);
        append('viewTransient', chat, view);
        append('viewNotices', chat, view);
      }
      if (type === 'chat-transient-feed-mutation') {
        append('viewTransient', chat, payload.transcriptViewId ?? null);
        append('transient', chat, [payload.serverInstanceId ?? null, payload.transcriptViewId ?? null, payload.transientRevision ?? null,
          isObject(payload.mutation) ? payload.mutation.kind ?? null : null,
          payload.permissionOccurrenceId ?? null, payload.permissionRunId ?? null]);
      }
    }
    if (sameType.has(type)) {
      const details = type === 'chat-title-updated' ? payload.title : type === 'chat-project-path-updated' ? payload.projectPath
        : type === 'chat-activity-updated' ? payload.activityStatus : type === 'executors-changed' ? executorAvailability(payload.executors)
        : type === 'transcript-search-status' && isObject(payload.status)
          ? payload.status.phase : undefined;
      append(type, chat ?? 'global', details);
    }
    if (request !== undefined && (type === 'chat-reload-progress' || type === 'chat-reloaded' || type === 'client-request-error')) {
      append('reload', request, type === 'chat-reload-progress' ? [payload.phase ?? null, payload.rows ?? null] : undefined);
    }
    if (terminals.has(type)) {
      if (type === 'terminal-error' && payload.code === 'terminal-auth-expired') this.authExpired.add(socket);
      if (this.authExpired.has(socket)) append('terminalAuth', 'global');
      const terminal = isObject(payload.terminal) ? payload.terminal.terminalId : payload.terminalId;
      if (typeof terminal !== 'string') return;
      const scope = JSON.stringify([terminal, payload.attachmentId ?? null]);
      const attachment = JSON.stringify([socket, scope]);
      if (type === 'terminal-terminated' || (type === 'terminal-error' && typeof payload.code === 'string' && detachingErrors.has(payload.code))) {
        this.terminalClosed.add(attachment);
      }
      if (this.terminalClosed.has(attachment)) append('terminalClosure', scope);
      if (type === 'terminal-taken-over') {
        this.terminalTakenOver.add(attachment);
        append('terminalTakeover', scope);
      } else if (this.terminalTakenOver.has(attachment) && (type === 'terminal-attached' || type === 'terminal-replay-batch'
        || type === 'terminal-replay-truncated' || type.startsWith('terminal-output'))) {
        append('terminalTakeover', scope);
      }
      if (type === 'terminal-attached') append('terminal', scope, coordinates(payload.replay, 'sequence'));
      else if (type === 'terminal-replay-batch') append('terminal', scope, coordinates(payload.chunks, 'sequence'));
      else if (type === 'terminal-replay-truncated') append('terminal', scope, payload.firstSequence ?? null);
      else if (type === 'terminal-output') append('terminal', scope, payload.sequence ?? null);
      else if (type === 'terminal-output-fragment') {
        append('terminal', scope, [payload.sequence ?? null, payload.fragmentIndex ?? null, payload.fragmentCount ?? null]);
      } else if (type === 'terminal-status' && isObject(payload.terminal)) {
        append('terminalStatus', scope, [payload.terminal.processStatus ?? null, payload.terminal.attachmentStatus ?? null]);
      }
    }
  }

  finish(): void {
    for (const track of ['processing', 'turnRows', 'lifetime']) {
      const sockets = this.tracks[track];
      if (!sockets) continue;
      for (const [socket, chats] of Object.entries(sockets)) {
        for (const [chat, events] of Object.entries(chats)) {
          const scope = JSON.stringify([socket, chat]);
          const ended = this.endedRows.get(scope);
          let retained = events.filter(event => event.type !== 'agent-run-failed' || ended?.has(event.detail ?? null));
          if (track === 'lifetime') {
            const creations = retained.filter(event => event.type === 'chat-session-created');
            const providerEnds = retained.filter(event => runEnd.has(event.type) && ended?.has(event.detail ?? null));
            // One session precedes every turn's provider end. A later session row or a relocation is not gated.
            retained = creations.length === 1 && providerEnds.length > 0 && !this.relocated.has(scope)
              ? retained.filter(event => event === creations[0] || providerEnds.includes(event)) : [];
          }
          if (retained.length) chats[chat] = retained;
          else delete chats[chat];
        }
        if (!Object.keys(chats).length) delete sockets[socket];
      }
      if (!Object.keys(sockets).length) delete this.tracks[track];
    }
  }
}
