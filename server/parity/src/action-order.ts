import { isRecord } from '../../../common/json.js';
import type { TraceRecord } from './trace-sink.js';
import { isObject } from './wildcard.js';

export type TurnAction = 'start' | 'run' | 'fork-run' | 'handoff-run' | 'plan-resume';
type Terminal = 'agent-run-finished' | 'agent-run-failed' | 'chat-processing-updated(null)';

export interface ActionIdentity {
  chat: string;
  turn?: string;
  request?: string;
}

export interface ActionObservation {
  action: TurnAction;
  socket?: number;
  chat: string;
  sent: number;
  reply: number;
  terminals: { type: Terminal; order: number }[];
}

export function turnAction(method: string, path: string, body: unknown): TurnAction | undefined {
  if (method !== 'POST') return;
  switch (path) {
    case '/api/v1/chats/start': return 'start';
    case '/api/v1/chats/fork-run': return 'fork-run';
    case '/api/v1/chats/handoff-run': return 'handoff-run';
    case '/api/v1/chats/run':
      return isRecord(body) && typeof body.command === 'string'
        && body.command.startsWith('User has approved your plan. You can now start coding. Start with updating your todo list if applicable\n\n## Approved Plan:\n')
        ? 'plan-resume' : 'run';
  }
}

export function newTurnAccepted(ok: boolean, parsed: unknown): parsed is { chatId: string; turnId: string; clientRequestId?: string } {
  return ok && isRecord(parsed) && parsed.success === true && parsed.status === 'accepted'
    && typeof parsed.chatId === 'string' && typeof parsed.turnId === 'string'
    && (parsed.clientRequestId === undefined || typeof parsed.clientRequestId === 'string');
}

function sameTurn(identity: ActionIdentity, action: ActionIdentity): boolean {
  if (identity.turn !== undefined) return identity.turn === action.turn;
  return identity.request !== undefined && identity.request === action.request;
}

interface ProcessingSpan {
  began: number;
  idle: number;
  anchors: ActionIdentity[];
}

function processingSpans(frames: readonly TraceRecord[]): ProcessingSpan[] {
  const spans: ProcessingSpan[] = [];
  let active: Omit<ProcessingSpan, 'idle'> | undefined;
  for (const { value, order, actionIds } of frames) {
    if (!isObject(value) || !actionIds) continue;
    if (value.type === 'chat-processing-updated') {
      if (value.phase === null) {
        if (active) spans.push({ ...active, idle: order });
        active = undefined;
      } else if (typeof value.phase === 'string') active ??= { began: order, anchors: [] };
    } else if (active && (value.type === 'agent-run-finished' || value.type === 'agent-run-failed'
      || (value.type === 'chat-messages' && (actionIds.turn !== undefined || actionIds.request !== undefined)))) {
      active.anchors.push(actionIds);
    }
  }
  return spans;
}

// Measures when the Bun fixture parses the HTTP body and receives a parsed WS
// frame, not wire-send order or how a production browser schedules its handlers.
// This is diagnostic: response compression can delay the reply on either stack.
// An untagged idle is evidence only in a processing span opened after dispatch,
// with at least one turn anchor and no evidence of a competing turn.
export function observedActionOrder(records: readonly TraceRecord[]): Map<string, ActionObservation[]> {
  const scopes = new Map<string, { frames: TraceRecord[]; replies: TraceRecord[] }>();
  const results = new Map<string, ActionObservation[]>();
  for (const record of records) {
    if (!record.actionIds) continue;
    const key = JSON.stringify([record.test, record.socket, record.actionIds.chat]);
    const scope = scopes.get(key) ?? { frames: [], replies: [] };
    scopes.set(key, scope);
    if (record.stream === 'action-reply') scope.replies.push(record);
    else if (record.stream === 'broadcasts') scope.frames.push(record);
  }
  for (const { frames, replies } of scopes.values()) {
    if (!replies.length) continue;
    frames.sort((a, b) => a.order - b.order);
    const spans = processingSpans(frames);
    for (const record of replies) {
      if (!record.action || !record.actionIds) continue;
      const { kind: action, sent } = record.action;
      const { socket, order: reply, actionIds: identity } = record;
      const terminals: ActionObservation['terminals'] = [];
      if (socket !== undefined) {
        for (const frame of frames) {
          if (frame.order <= sent || !frame.actionIds || !isObject(frame.value)) continue;
          const type = frame.value.type;
          if ((type === 'agent-run-finished' || type === 'agent-run-failed') && sameTurn(frame.actionIds, identity)) {
            terminals.push({ type, order: frame.order });
          }
        }
        for (const span of spans) {
          if (span.began > sent && span.anchors.length && span.anchors.every(anchor => sameTurn(anchor, identity))) {
            terminals.push({ type: 'chat-processing-updated(null)', order: span.idle });
          }
        }
      }
      terminals.sort((a, b) => a.order - b.order);
      const observations = results.get(record.test) ?? [];
      results.set(record.test, observations);
      observations.push({ action, socket, chat: identity.chat, sent, reply, terminals });
    }
  }
  for (const observations of results.values()) observations.sort((a, b) => a.sent - b.sent);
  return results;
}
