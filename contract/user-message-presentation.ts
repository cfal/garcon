import { parseGarconMessage } from './garcon-command-text.js';
import { parseChatId, type ChatId } from './chat-id.js';
import { parseChatRowTitle } from './chat-row-contracts.js';
import {
  isCliBodyDisclosure,
  isCliPresentation,
  type CliPresentation,
} from './cli-presentation.js';

export type UserMessagePresentation =
  | ({
    readonly origin: 'cli';
    readonly title?: string;
    readonly disclosure?: 'collapsed';
    readonly replyFrom?: ChatId;
  } & CliPresentation)
  | {
    readonly origin: 'cli';
    readonly disclosure?: 'collapsed';
    readonly style?: undefined;
    readonly customStyle?: undefined;
    readonly title?: undefined;
    readonly replyFrom?: ChatId;
  };

export function parseUserMessagePresentation(value: unknown): UserMessagePresentation | undefined {
  return parse(value, false);
}

export function parseStoredUserMessagePresentation(value: unknown): UserMessagePresentation | undefined {
  return parse(value, true);
}

function parse(value: unknown, allowReplyFrom: boolean): UserMessagePresentation | undefined {
  if (value === undefined) return undefined;
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError('user message presentation must be an object');
  }
  const body = value as Record<string, unknown>;
  for (const key of Object.keys(body)) {
    if (!['origin', 'style', 'customStyle', 'title', 'disclosure'].includes(key)
      && !(allowReplyFrom && key === 'replyFrom')) {
      throw new TypeError(`user message presentation contains unsupported field: ${key}`);
    }
  }
  if (body.origin !== 'cli') throw new TypeError('user message presentation origin must be cli');
  const disclosure = body.disclosure;
  if (disclosure !== undefined && !isCliBodyDisclosure(disclosure)) {
    throw new TypeError('user message presentation disclosure is invalid');
  }
  const presentation = {
    style: body.style,
    ...(body.customStyle === undefined ? {} : { customStyle: body.customStyle }),
  };
  const title = parseChatRowTitle(body.title);
  const replyFrom = allowReplyFrom && body.replyFrom !== undefined ? parseChatId(body.replyFrom) : undefined;
  if (body.style === undefined) {
    if (body.customStyle !== undefined || title !== undefined) {
      throw new TypeError('styleless user message presentation cannot carry a title or custom style');
    }
    if (replyFrom) return { origin: 'cli', ...(disclosure === 'collapsed' ? { disclosure } : {}), replyFrom };
    if (disclosure !== 'collapsed') {
      throw new TypeError('styleless user message presentation must be collapsed');
    }
    return { origin: 'cli', disclosure };
  }
  if (!isCliPresentation(presentation)) throw new TypeError('user message presentation is invalid');
  return {
    origin: 'cli',
    ...presentation,
    ...(title === undefined ? {} : { title }),
    ...(disclosure === 'collapsed' ? { disclosure } : {}),
    ...(replyFrom ? { replyFrom } : {}),
  };
}

export function userMessageBody({ content, presentation }: {
  content: string; presentation?: UserMessagePresentation;
}): string {
  const replyFrom = presentation?.replyFrom;
  if (!replyFrom) return content;
  const prefix = `Reply from child chat ${replyFrom}:\n`;
  if (content.startsWith(prefix)) return content.slice(prefix.length);
  const message = parseGarconMessage(content);
  return message && (message.fromChatId === null || message.fromChatId === replyFrom)
    ? message.body
    : content;
}
