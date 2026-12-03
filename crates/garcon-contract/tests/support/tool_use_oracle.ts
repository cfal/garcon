import { parseChatMessage as originalParse } from "../../../../contract/chat-types.ts";

export { codexSubagentSourceFingerprint, isToolUseMessage } from "../../../../contract/chat-types.ts";

export function parseChatMessage(value: unknown): string {
  return JSON.stringify(originalParse(value));
}
