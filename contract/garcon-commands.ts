import { parseChatId, type ChatId } from './chat-id.js';
import { AssistantMessage, type ChatMessage } from './chat-types.js';
import { normalizeGarconCommandBody } from './garcon-command-text.js';
import { GarconEnvelopeScanner } from './garcon-command-envelope.js';

export const GARCON_GET_CHAT_ID = '<garcon-get-chat-id />';
export const GARCON_MESSAGE_OPEN = '<garcon-message>';
export const GARCON_MESSAGE_CLOSE = '</garcon-message>';
export const INTER_AGENT_MESSAGE_NOTICE_TITLE = 'Inter-agent message';
export const GARCON_MESSAGE_BODY_MAX_BYTES = 60 * 1024;

const RECEIVED_MESSAGE_OPEN = /^<garcon-message from="([^"]*)">$/;
const utf8Encoder = new TextEncoder();

export interface GarconEdgeCommand {
  readonly type: 'get-chat-id';
}

export interface GarconCommandTransform {
  readonly message: AssistantMessage | null;
  readonly commands: readonly GarconEdgeCommand[];
}

export interface GarconReceivedMessage {
  readonly fromChatId: ChatId | null;
  readonly body: string;
}

function trailingMarkerStart(content: string, start: number, end: number): number | null {
  const marker = end - GARCON_GET_CHAT_ID.length;
  if (marker < start || (marker > start && content[marker - 1] !== '\n')) return null;
  return content.endsWith(GARCON_GET_CHAT_ID, end) ? marker : null;
}

export function extractGarconCommands(message: ChatMessage): GarconCommandTransform | null {
  if (message.type !== 'assistant-message' || message.questions) return null;

  const content = message.content;
  const commands: GarconEdgeCommand[] = [];
  let start = 0;
  let end = content.length;
  while (content.startsWith(GARCON_GET_CHAT_ID, start)) {
    commands.push({ type: 'get-chat-id' });
    start += GARCON_GET_CHAT_ID.length;
    while (start < end && /\s/.test(content[start])) start += 1;
  }

  const boundary = content.trimEnd().length;
  let marker = trailingMarkerStart(content, start, boundary);
  if (marker !== null && !new GarconEnvelopeScanner(content).shieldsTrailingMarker(start, boundary)) {
    while (marker !== null) {
      commands.push({ type: 'get-chat-id' });
      end = marker;
      while (end > start && /\s/.test(content[end - 1])) end -= 1;
      marker = trailingMarkerStart(content, start, end);
    }
  }

  if (!commands.length) return null;
  const remainder = content.slice(start, end);
  return {
    message: remainder.trim() ? new AssistantMessage(message.timestamp, remainder) : null,
    commands,
  };
}

export function garconMessageContent(fromChatId: ChatId | null, body: string): string {
  const open = fromChatId === null
    ? GARCON_MESSAGE_OPEN
    : `<garcon-message from="${fromChatId}">`;
  return `${open}\n${body}\n${GARCON_MESSAGE_CLOSE}`;
}

export function parseGarconMessage(content: string): GarconReceivedMessage | null {
  const value = content.trim();
  if (!value.endsWith(GARCON_MESSAGE_CLOSE)) return null;

  const openerEnd = value.indexOf('>');
  if (openerEnd < 0) return null;
  const opener = value.slice(0, openerEnd + 1);
  let fromChatId: ChatId | null;
  if (opener === GARCON_MESSAGE_OPEN) {
    fromChatId = null;
  } else {
    const match = RECEIVED_MESSAGE_OPEN.exec(opener);
    if (!match) return null;
    try {
      fromChatId = parseChatId(match[1]);
    } catch {
      return null;
    }
  }

  const rawBody = value.slice(openerEnd + 1, -GARCON_MESSAGE_CLOSE.length);
  const body = normalizeGarconCommandBody(rawBody);
  if (!isValidBody(body)) return null;
  return { fromChatId, body };
}

function isValidBody(value: string): boolean {
  return value.trim().length > 0
    && value.isWellFormed()
    && utf8Encoder.encode(value).byteLength <= GARCON_MESSAGE_BODY_MAX_BYTES;
}
