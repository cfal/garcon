import {
  isBrowserStreamClientMessageType,
  isValidBrowserId,
  parseBrowserStreamClientMessage,
  parseBrowserStreamServerMessage,
  type BrowserStreamClientMessage,
  type BrowserStreamServerMessage,
} from './browser.js';
import {
  parseTerminalStreamClientMessage,
  parseTerminalStreamServerMessage,
  type TerminalStreamClientMessage,
  type TerminalStreamServerMessage,
} from './terminal.js';
import {
  parseClientWsMessage,
  type ClientWsMessage,
} from './ws-requests.js';
import {
  parseServerWsMessage,
  type ServerWsMessage,
} from './ws-events.js';

export { parseBulkClientMessage, parseBulkServerMessage, type BulkClientMessage, type BulkServerMessage } from './browser.js';

export type BulkControlClientMessage = { readonly type: 'bulk-ticket-request'; readonly requestId: string };
export type BulkControlServerMessage =
  | { readonly type: 'bulk-ticket'; readonly requestId: string; readonly ticket: string }
  | { readonly type: 'bulk-retired'; readonly requestId: string };

export type PrimaryWsClientMessage =
  | BulkControlClientMessage
  | ClientWsMessage
  | TerminalStreamClientMessage
  | BrowserStreamClientMessage;

export type PrimaryWsServerMessage =
  | BulkControlServerMessage
  | ServerWsMessage
  | TerminalStreamServerMessage
  | BrowserStreamServerMessage;

export type TerminalStreamClientMessageType =
  TerminalStreamClientMessage['type'];

const TERMINAL_CLIENT_TYPE_RECORD = {
  'terminal-attach': true,
  'terminal-input': true,
  'terminal-resize': true,
  'terminal-detach': true,
} satisfies Record<TerminalStreamClientMessageType, true>;

export const TERMINAL_STREAM_CLIENT_MESSAGE_TYPES = Object.freeze(
  Object.keys(TERMINAL_CLIENT_TYPE_RECORD) as TerminalStreamClientMessageType[],
);

const TERMINAL_CLIENT_TYPES = new Set<TerminalStreamClientMessageType>(
  TERMINAL_STREAM_CLIENT_MESSAGE_TYPES,
);

export function isTerminalStreamClientMessageType(
  value: unknown,
): value is TerminalStreamClientMessageType {
  return typeof value === 'string'
    && TERMINAL_CLIENT_TYPES.has(value as TerminalStreamClientMessageType);
}

export function parsePrimaryWsClientMessage(
  data: Record<string, unknown>,
): PrimaryWsClientMessage | null {
  if (data.type === 'bulk-ticket-request')
    return Object.keys(data).length === 2 && isValidBrowserId(data.requestId)
      ? { type: data.type, requestId: data.requestId } : null;
  if (isTerminalStreamClientMessageType(data.type)) return parseTerminalStreamClientMessage(data);
  if (isBrowserStreamClientMessageType(data.type)) return parseBrowserStreamClientMessage(data);
  return parseClientWsMessage(data);
}

export function parsePrimaryWsServerMessage(
  data: Record<string, unknown>,
): PrimaryWsServerMessage | null {
  if (data.type === 'bulk-retired')
    return Object.keys(data).length === 2 && isValidBrowserId(data.requestId)
      ? { type: data.type, requestId: data.requestId } : null;
  if (data.type === 'bulk-ticket')
    return Object.keys(data).length === 3 && isValidBrowserId(data.requestId) && isValidBrowserId(data.ticket)
      ? { type: data.type, requestId: data.requestId, ticket: data.ticket } : null;
  const terminal = parseTerminalStreamServerMessage(data);
  if (terminal) return terminal;
  if (typeof data.type === 'string' && data.type.startsWith('browser-'))
    return parseBrowserStreamServerMessage(data);
  return parseServerWsMessage(data);
}
