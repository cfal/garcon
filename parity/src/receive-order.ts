import { isObject, type Json } from './wildcard.js';

export type ReceiveEvent = [chat: string | null, type: string, ...discriminators: Json[]];

export const replyTypes = new Set([
  'chat-subscribed', 'chat-reload-progress', 'chat-reloaded', 'client-request-error', 'reconnect-state', 'ws-pong',
]);

const fields: Readonly<Record<string, readonly string[]>> = {
  'agent-run-finished': ['outcome'],
  'chat-activity-updated': ['activityStatus'],
  'chat-boards-invalidated': ['revision', 'reason'],
  'chat-list-refresh-requested': ['reason'],
  'chat-messages': ['firstOrdinal', 'lastOrdinal'],
  'chat-preambles-invalidated': ['revision'],
  'chat-processing-updated': ['phase'],
  'chat-reload-progress': ['phase'],
  'chat-session-stopped': ['outcome', 'intent'],
  'chat-transient-feed-mutation': ['transientRevision'],
  'client-request-error': ['requestType', 'code'],
  'preambles-invalidated': ['reason'],
  'pull-request-reviews-invalidated': ['revision'],
  'scheduled-prompts-invalidated': ['reason'],
  'snippets-invalidated': ['reason'],
  'terminal-error': ['terminalId', 'code'],
  'terminal-output': ['terminalId', 'sequence'],
  'terminal-output-fragment': ['terminalId', 'sequence', 'fragmentIndex'],
  'terminal-replay-batch': ['terminalId'],
  'terminal-replay-truncated': ['terminalId', 'firstSequence'],
  'terminal-taken-over': ['terminalId'],
  'terminal-terminated': ['terminalId'],
  'tickets-invalidated': ['revision'],
};

export function receiveEvent(chat: string | null, type: string, value: Json): ReceiveEvent {
  if (!isObject(value)) return [chat, type];
  const control = value.control;
  if (type === 'chat-execution-control-updated' && isObject(control)) return [chat, type, control.version ?? null];
  if (type === 'settings-changed' && isObject(value.settings)) return [chat, type, value.settings.version ?? null];
  const status = value.status;
  if (type === 'transcript-search-status' && isObject(status)) return [chat, type, status.phase ?? null];
  const terminal = value.terminal;
  if ((type === 'terminal-attached' || type === 'terminal-status') && isObject(terminal)) {
    return [chat, type, terminal.terminalId ?? null, terminal.processStatus ?? null, terminal.attachmentStatus ?? null];
  }
  const keys = Object.hasOwn(fields, type) ? fields[type]! : [];
  return [chat, type, ...keys.map(key => value[key] ?? null)];
}
