import type { ForkRunCommandRequest } from './chat-command-contracts.js';
import { parseForkRunCommandRequest } from './chat-command-contracts.js';

export type SelfHandoffRunCommandRequest = Pick<
  ForkRunCommandRequest,
  'clientRequestId' | 'clientMessageId' | 'sourceChatId' | 'chatId' | 'command' | 'images'
>;

export function parseSelfHandoffRunCommandRequest(value: unknown): SelfHandoffRunCommandRequest {
  const parsed = parseForkRunCommandRequest(value);
  return {
    clientRequestId: parsed.clientRequestId,
    clientMessageId: parsed.clientMessageId,
    sourceChatId: parsed.sourceChatId,
    chatId: parsed.chatId,
    command: parsed.command,
    ...(parsed.images === undefined ? {} : { images: parsed.images }),
  };
}
