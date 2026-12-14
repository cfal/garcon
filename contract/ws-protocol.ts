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

export {
  parseBrowserPreviewClientMessage,
  parseBrowserPreviewServerMessage,
  type BrowserPreviewClientMessage,
  type BrowserPreviewServerMessage,
} from './browser.js';

export type BrowserPreviewRequest = { readonly type: 'browser-preview-ticket-request'; readonly requestId: string };
export type BrowserPreviewReply =
  | { readonly type: 'browser-preview-ticket-refused'; readonly requestId: string; readonly retryAfterMs: number }
  | { readonly type: 'browser-preview-ticket'; readonly requestId: string; readonly ticket: string }
  | { readonly type: 'browser-preview-retired'; readonly requestId: string };

export type PrimaryWsClientMessage =
  | BrowserPreviewRequest
  | ClientWsMessage
  | TerminalStreamClientMessage
  | BrowserStreamClientMessage;

export type PrimaryWsServerMessage =
  | BrowserPreviewReply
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
  if (data.type === 'browser-preview-ticket-request') {
    if (Object.keys(data).length !== 2 || !isValidBrowserId(data.requestId)) return null;
    return { type: data.type, requestId: data.requestId };
  }
  if (isTerminalStreamClientMessageType(data.type)) return parseTerminalStreamClientMessage(data);
  if (isBrowserStreamClientMessageType(data.type)) return parseBrowserStreamClientMessage(data);
  return parseClientWsMessage(data);
}

export function isBrowserPreviewControlType(type: unknown): boolean {
  return typeof type === 'string' && type.startsWith('browser-preview-');
}

export function parseBrowserPreviewReply(data: Record<string, unknown>): BrowserPreviewReply | null {
  const { type, requestId } = data;
  if (!isValidBrowserId(requestId)) return null;
  const keyCount = Object.keys(data).length;
  switch (type) {
    case 'browser-preview-retired':
      return keyCount === 2 ? { type, requestId } : null;
    case 'browser-preview-ticket':
      if (keyCount !== 3 || !isValidBrowserId(data.ticket)) return null;
      return { type, requestId, ticket: data.ticket };
    case 'browser-preview-ticket-refused': {
      const { retryAfterMs } = data;
      if (
        keyCount !== 3 ||
        typeof retryAfterMs !== 'number' ||
        !Number.isInteger(retryAfterMs) ||
        retryAfterMs < 1 ||
        retryAfterMs > 1000
      ) return null;
      return { type, requestId, retryAfterMs };
    }
    default:
      return null;
  }
}

export function parsePrimaryWsServerMessage(
  data: Record<string, unknown>,
): PrimaryWsServerMessage | null {
  if (isBrowserPreviewControlType(data.type)) return parseBrowserPreviewReply(data);
  const terminal = parseTerminalStreamServerMessage(data);
  if (terminal) return terminal;
  if (typeof data.type === 'string' && data.type.startsWith('browser-'))
    return parseBrowserStreamServerMessage(data);
  return parseServerWsMessage(data);
}
