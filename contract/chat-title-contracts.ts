export const CHAT_TITLE_MAX_BYTES = 4 * 1024;
const titleEncoder = new TextEncoder();

export function isChatTitleWithinLimit(title: string): boolean {
  return title.length <= CHAT_TITLE_MAX_BYTES && titleEncoder.encode(title).byteLength <= CHAT_TITLE_MAX_BYTES;
}

export interface UpdateChatTitleRequest {
  chatId: string;
  title: string;
}

export interface UpdateChatTitleResponse {
  success: true;
  chatId: string;
  title: string;
  changed: boolean;
}

export interface GenerateChatTitleRequest {
  chatId: string;
  message: string;
  messageSeq?: number;
}

export interface GenerateChatTitleResponse {
  success: true;
  chatId: string;
  title: string;
}
