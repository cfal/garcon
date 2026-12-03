import { parseChatId } from '../../../../../common/chat-id.ts';

export function hasChatId(value: { chatId: unknown }): boolean {
  try {
    return parseChatId(value.chatId) === value.chatId;
  } catch {
    return false;
  }
}
