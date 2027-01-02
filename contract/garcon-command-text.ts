import { parseChatId, type ChatId } from './chat-id.js';

const MESSAGE_CLOSE_PREFIX = '</garcon-message';
const GARCON_MESSAGE_CLOSE = '</garcon-message>';
export const GARCON_MESSAGE_BODY_MAX_BYTES = 60 * 1024;
const RECEIVED_MESSAGE_OPEN = /^<garcon-message(?: from="([^"]*)")?(?: name="[^"<>\r\n]+")?>$/;
const utf8Encoder = new TextEncoder();

export interface GarconReceivedMessage {
  readonly fromChatId: ChatId | null;
  readonly body: string;
}

export function normalizeGarconCommandBody(value: string): string {
  let start = 0;
  let end = value.length;
  if (value.startsWith('\r\n')) start = 2;
  else if (value.startsWith('\n')) start = 1;
  if (value.slice(start, end).endsWith('\r\n')) end -= 2;
  else if (value.slice(start, end).endsWith('\n')) end -= 1;
  return value.slice(start, end);
}

export function isValidBody(value: string): boolean {
  return value.trim().length > 0
    && value.isWellFormed()
    && utf8Encoder.encode(value).byteLength <= GARCON_MESSAGE_BODY_MAX_BYTES;
}

export function parseGarconMessage(content: string): GarconReceivedMessage | null {
  const value = content.trim();
  if (!value.endsWith(GARCON_MESSAGE_CLOSE)) return null;

  const openerEnd = value.indexOf('>');
  if (openerEnd < 0) return null;
  const match = RECEIVED_MESSAGE_OPEN.exec(value.slice(0, openerEnd + 1));
  if (!match) return null;
  let fromChatId: ChatId | null;
  try {
    fromChatId = match[1] === undefined ? null : parseChatId(match[1]);
  } catch {
    return null;
  }

  const rawBody = value.slice(openerEnd + 1, -GARCON_MESSAGE_CLOSE.length);
  if (rawBody.includes(MESSAGE_CLOSE_PREFIX)) return null;
  const body = normalizeGarconCommandBody(rawBody).replaceAll('&lt;/garcon-message', MESSAGE_CLOSE_PREFIX);
  if (!isValidBody(body)) return null;
  return { fromChatId, body };
}
