import {
  AssistantMessage,
  ErrorMessage,
  ThinkingMessage,
  ToolResultMessage,
  UserMessage,
  type ChatMessage,
} from '@garcon/contract/chat-types';
import { convertAmpToolUse, isAmpHousekeepingToolUse } from './tool-use-converter.js';
import { normalizeToolResultContent } from '@garcon/server-agent-common/shared/normalize-util';
import { stripResolvedFileMentionContext } from '@garcon/server-agent-common/shared/file-mention-context';
import { attachNativeMessageSource } from '@garcon/server-agent-common/shared/native-message-source';
import { EventLoopSteps } from '@garcon/server-agent-common/shared/event-loop';

export interface AmpContentPart {
  type: string;
  text?: string;
  thinking?: string;
  id?: string;
  name?: string;
  input?: Record<string, unknown>;
  toolUseID?: string;
  run?: Record<string, unknown>;
}

export interface AmpThreadMessage {
  role?: string;
  messageId?: number;
  content?: AmpContentPart[];
  meta?: { sentAt?: number | string };
  usage?: { timestamp?: number | string };
  createdAt?: number | string;
}

export interface AmpThreadExport {
  created?: number | string;
  messages?: AmpThreadMessage[];
}

function toIsoString(value: number | string | undefined): string | null {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return new Date(value).toISOString();
  }
  if (typeof value === 'string' && value.trim()) {
    const parsed = new Date(value);
    if (!Number.isNaN(parsed.getTime())) {
      return parsed.toISOString();
    }
  }
  return null;
}

function getMessageTimestamp(message: AmpThreadMessage, fallbackTimestamp: string): string {
  const directTimestamp =
    toIsoString(message.meta?.sentAt) ||
    toIsoString(message.usage?.timestamp) ||
    toIsoString(message.createdAt);
  return directTimestamp || fallbackTimestamp;
}

function getTextParts(content: AmpContentPart[]): string[] {
  return content
    .filter((part): part is AmpContentPart & { text: string } =>
      part.type === 'text' && typeof part.text === 'string')
    .map((part) => part.text.trim())
    .filter(Boolean);
}

function getUserText(content: AmpContentPart[]): string {
  return getTextParts(content).join('\n');
}

interface ToolResultPayload {
  content: Record<string, unknown>;
  isError: boolean;
}

function getToolResultPayload(part: AmpContentPart): ToolResultPayload {
  const status = typeof part.run?.status === 'string' ? part.run.status : null;

  if (status && status !== 'done') {
    return {
      content: normalizeToolResultContent(part.run),
      isError: true,
    };
  }

  if (part.run?.result !== undefined) {
    return {
      content: normalizeToolResultContent(part.run.result),
      isError: false,
    };
  }

  return {
    content: normalizeToolResultContent(part.run ?? {}),
    isError: false,
  };
}

function getSortedMessages(threadExport: AmpThreadExport): AmpThreadMessage[] {
  const messages = Array.isArray(threadExport.messages) ? [...threadExport.messages] : [];
  return messages.sort((a, b) => (a.messageId ?? 0) - (b.messageId ?? 0));
}

// Every reload and fork converts a whole thread export, so its passes share time-bounded steps.
export async function loadAmpChatMessages(threadExport: AmpThreadExport): Promise<ChatMessage[]> {
  assertImportableAmpThreadExport(threadExport);
  const steps = new EventLoopSteps('amp-thread-conversion');
  await steps.forEach(threadExport.messages ?? [], assertImportableAmpMessage);

  const createdAt = toIsoString(threadExport.created) || new Date().toISOString();
  const messages: ChatMessage[] = [];
  const sortedMessages = getSortedMessages(threadExport);
  const hiddenToolUseIds = new Set<string>();
  await steps.forEach(sortedMessages, (message) => {
    for (const part of message.content ?? []) {
      if (part.type !== 'tool_use' || !isAmpHousekeepingToolUse(part)) continue;
      if (typeof part.id === 'string' && part.id.length > 0) hiddenToolUseIds.add(part.id);
    }
  });

  await steps.forEach(sortedMessages, (message) => {
    const converted: ChatMessage[] = [];
    const timestamp = getMessageTimestamp(message, createdAt);
    const content: AmpContentPart[] = Array.isArray(message.content) ? message.content : [];

    if (message.role === 'user') {
      for (const part of content) {
        if (part.type !== 'tool_result') continue;
        if (part.toolUseID && hiddenToolUseIds.has(part.toolUseID)) continue;
        const { content: resultContent, isError } = getToolResultPayload(part);
        converted.push(new ToolResultMessage(timestamp, part.toolUseID || '', resultContent, isError));
      }

      const text = getUserText(content);
      if (text) {
        converted.push(new UserMessage(timestamp, stripResolvedFileMentionContext(text)));
      }
      appendAmpSource(messages, converted, message.messageId);
      return;
    }

    if (message.role === 'assistant') {
      for (const part of content) {
        if (part.type === 'thinking' && part.thinking) {
          converted.push(new ThinkingMessage(timestamp, part.thinking));
        } else if (part.type === 'text' && part.text?.trim()) {
          converted.push(new AssistantMessage(timestamp, part.text));
        } else if (part.type === 'tool_use') {
          if (isAmpHousekeepingToolUse(part)) continue;
          converted.push(convertAmpToolUse(timestamp, part));
        }
      }
      appendAmpSource(messages, converted, message.messageId);
      return;
    }

    if (message.role === 'info') {
      const infoText = getUserText(content);
      if (infoText) {
        converted.push(new ErrorMessage(timestamp, infoText));
      }
    }
    appendAmpSource(messages, converted, message.messageId);
  });

  return messages;
}

function assertImportableAmpThreadExport(value: unknown): asserts value is AmpThreadExport {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('Amp thread export must be an object');
  }
  const thread = value as Record<string, unknown>;
  if (!Array.isArray(thread.messages)) {
    throw new Error('Amp thread export has invalid messages');
  }
  if (thread.created !== undefined && toIsoString(thread.created as number | string) === null) {
    throw new Error('Amp thread export has an invalid creation time');
  }
}

function assertImportableAmpMessage(message: unknown): void {
  if (!message || typeof message !== 'object' || Array.isArray(message)) {
    throw new Error('Amp thread export contains an invalid message');
  }
  const record = message as Record<string, unknown>;
  if (typeof record.role !== 'string' || !Array.isArray(record.content)) {
    throw new Error('Amp thread export contains an invalid message');
  }
  if (record.messageId !== undefined && !Number.isSafeInteger(record.messageId)) {
    throw new Error('Amp thread export contains an invalid message ID');
  }
  for (const part of record.content) {
    const rawPart = part as Record<string, unknown>;
    if (
      !part
      || typeof part !== 'object'
      || Array.isArray(part)
      || typeof rawPart.type !== 'string'
      || !rawPart.type
      || (rawPart.type === 'text' && typeof rawPart.text !== 'string')
    ) {
      throw new Error('Amp thread export contains an invalid content part');
    }
  }
}

function appendAmpSource(
  messages: ChatMessage[],
  converted: ChatMessage[],
  messageId: number | undefined,
): void {
  converted.forEach((message, withinSourceOrdinal) => {
    messages.push(attachNativeMessageSource(message, {
      ...(Number.isSafeInteger(messageId) ? { entryId: `amp-message:${messageId}` } : {}),
      withinSourceOrdinal,
    }));
  });
}
