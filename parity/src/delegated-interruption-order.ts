import { receiveEvent } from './receive-order.js';
import { traceGroup } from './trace-unstable.js';
import { childPath, hasWildcard, isObject, type Difference, type Json } from './wildcard.js';

export const DELEGATED_INTERRUPTION_SUITE = 'integration-tests/tests/server/delegated-start-progress.test.ts';
export const DELEGATED_INTERRUPTION_TITLE = 'delegated startup progress > records child interruption while the parent acknowledgment turn is open';

const joinedTypes = new Set(['chat-messages', 'agent-run-finished', 'agent-run-failed']);
const chatBoundaries = new Set(['chat-session-deleted', 'chat-transcript-replaced', 'chat-subscribed', 'chat-reloaded']);

function joinedGroup(group: string): boolean {
  try {
    const key: unknown = JSON.parse(group);
    return Array.isArray(key) && key.length === 2 && joinedTypes.has(key[1]);
  } catch { return false; }
}

export function delegatedObservers(samples: readonly (Json | undefined)[]): string[] {
  // The named fixture has one observer. Any additional captured observers must also be complete on every side.
  const sockets = new Set(['1']);
  for (const sample of samples) {
    if (!isObject(sample)) continue;
    if (isObject(sample.receiveOrder)) for (const socket of Object.keys(sample.receiveOrder)) sockets.add(socket);
    if (isObject(sample.broadcasts)) {
      for (const [group, frames] of Object.entries(sample.broadcasts)) {
        if (joinedGroup(group) && isObject(frames)) for (const socket of Object.keys(frames)) sockets.add(socket);
      }
    }
  }
  return [...sockets].sort();
}

const ordinal = (value: Json | undefined): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
const identity = (value: Json | undefined): value is string => typeof value === 'string' && value.length > 0 && !hasWildcard(value);
const chatIdentity = (value: Json | undefined): value is string => identity(value) && value !== '{{uuid}}';
const concreteView = (value: string): string[] => value === '{{uuid}}' ? [] : [value];

function socketProblem(sample: Json | undefined, socket: string): Pick<Difference, 'kind' | 'actual'> | undefined {
  const missing = (actual: string) => ({ kind: 'missing' as const, actual });
  const invalid = (actual: string) => ({ kind: 'value' as const, actual });
  const order = isObject(sample) && isObject(sample.receiveOrder) ? sample.receiveOrder[socket] : undefined;
  const broadcasts = isObject(sample) && isObject(sample.broadcasts) ? sample.broadcasts : undefined;
  if (!Array.isArray(order) || !broadcasts) return missing('receive history or original broadcast payloads absent');

  const cursors = new Map<string, number>();
  const notices: Array<{ parent: string; child: string; ref: string; request: number; views: string[]; status: string; index: number }> = [];
  const terminals: Array<{ chat: string; type: string; outcome: Json | undefined; index: number }> = [];
  const boundaries: Array<{ chat: string | null; type: string; index: number }> = [];
  for (const [index, tuple] of order.entries()) {
    if (!Array.isArray(tuple) || !(tuple[0] === null || typeof tuple[0] === 'string') || typeof tuple[1] !== 'string') {
      return invalid(`invalid receive tuple at index ${index}`);
    }
    const [chat, type] = tuple;
    if (type === 'reconnect-state' || chatBoundaries.has(type)) boundaries.push({ chat, type, index });
    if (!joinedTypes.has(type)) continue;
    const group = traceGroup(chat, type);
    const bySocket = broadcasts[group];
    const frames = isObject(bySocket) ? bySocket[socket] : undefined;
    const cursor = cursors.get(group) ?? 0;
    const frame = Array.isArray(frames) ? frames[cursor] : undefined;
    if (!isObject(frame)) return missing(`no ${type} payload for receive index ${index} (${chat})`);
    if (!chatIdentity(chat) || frame.chatId !== chat || frame.type !== type
      || JSON.stringify(tuple) !== JSON.stringify(receiveEvent(chat, type, frame))) {
      return invalid(`receive tuple disagrees with ${type} payload at index ${index} (${chat})`);
    }
    cursors.set(group, cursor + 1);
    if (type !== 'chat-messages') {
      terminals.push({ chat, type, outcome: frame.outcome, index });
      continue;
    }
    if (!Array.isArray(frame.messages)) return invalid(`missing message rows at index ${index} (${chat})`);
    for (const row of frame.messages) {
      if (!isObject(row) || !isObject(row.message) || row.message.type !== 'transcript-notice') continue;
      const detail = row.message.detail;
      if (!isObject(detail) || detail.type !== 'agent-start-outcome' || detail.ref !== 'startup'
        || (detail.status !== 'accepted' && detail.status !== 'interrupted')) continue;
      if (!chatIdentity(detail.chatId) || detail.chatId === chat || !ordinal(detail.requestOrdinal)
        || !ordinal(row.ordinal) || detail.requestOrdinal >= row.ordinal
        || !ordinal(frame.firstOrdinal) || !ordinal(frame.lastOrdinal) || row.ordinal < frame.firstOrdinal || row.ordinal > frame.lastOrdinal
        || !identity(detail.requestViewId) || !identity(frame.transcriptViewId)) {
        return invalid(`invalid ${detail.status} notice linkage or row at receive index ${index} (${chat})`);
      }
      notices.push({ parent: chat, child: detail.chatId, ref: detail.ref, request: detail.requestOrdinal,
        views: [...concreteView(detail.requestViewId), ...concreteView(frame.transcriptViewId)], status: detail.status, index });
    }
  }
  for (const [group, bySocket] of Object.entries(broadcasts)) {
    if (!joinedGroup(group) || !isObject(bySocket) || !Object.hasOwn(bySocket, socket)) continue;
    const frames = bySocket[socket];
    if (!Array.isArray(frames) || frames.length !== (cursors.get(group) ?? 0)) return invalid(`unjoined broadcast payloads for ${group}`);
  }

  const accepted = notices.filter(notice => notice.status === 'accepted');
  const results = notices.filter(notice => notice.status === 'interrupted');
  if (!accepted.length || !results.length) return missing(`linked notice absent (accepted=${accepted.length}, interrupted=${results.length})`);
  if (accepted.length !== 1 || results.length !== 1) return invalid(`ambiguous notices (accepted=${accepted.length}, interrupted=${results.length})`);
  const admission = accepted[0]!;
  const result = results[0]!;
  if (admission.parent !== result.parent || admission.child !== result.child || admission.ref !== result.ref
    || admission.request !== result.request || new Set([...admission.views, ...result.views]).size > 1) {
    return invalid('interrupted parent result does not match its accepted child, request or view');
  }
  const childTerminals = terminals.filter(terminal => terminal.chat === admission.child);
  if (!childTerminals.length) return missing(`terminal absent for child ${admission.child}`);
  if (childTerminals.length !== 1) return invalid(`ambiguous terminals for child ${admission.child}`);
  const terminal = childTerminals[0]!;
  if (terminal.type !== 'agent-run-finished' || terminal.outcome !== 'interrupted') {
    return invalid(`terminal for child ${admission.child} is not Interrupted`);
  }
  const first = Math.min(admission.index, terminal.index, result.index);
  const last = Math.max(admission.index, terminal.index, result.index);
  const boundary = boundaries.find(({ index, chat, type }) => index >= first && index <= last
    && (type === 'reconnect-state' || chat === admission.parent || chat === admission.child));
  if (boundary) return invalid(`observation interrupted by ${boundary.type} at receive index ${boundary.index}`);
  if (terminal.index >= result.index) {
    return { kind: 'order', actual: `interrupted parent result at receive index ${result.index}, child terminal at ${terminal.index}`
      + ` (${admission.parent} request ${admission.request}, child ${admission.child})` };
  }
}

export function delegatedInterruptionProblems(sample: Json | undefined, observers: readonly string[], side: string): Difference[] {
  return observers.flatMap(socket => {
    const problem = socketProblem(sample, socket);
    return problem ? [{ ...problem, path: childPath('$.causalOrder.delegatedInterruption', socket),
      expected: 'one linked Interrupted child terminal before the parent result in a continuous observation',
      actual: `${side} socket ${socket}: ${problem.actual}` }] : [];
  });
}
