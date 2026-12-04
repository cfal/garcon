import { generateChatTitleFromMessage, maybeGenerateChatTitle } from '../../../../legacy/server/controller/chats/title-generator.ts';
import type { TitleModelAgents } from '../../../../legacy/server/controller/settings/title-model.ts';

export async function titleGeneratorTrace(input: {
  readonly automatic: boolean;
  readonly persisted: unknown;
  readonly source: string;
  readonly reply: string;
  readonly savedTitle?: string;
}) {
  let stored = input.savedTitle ?? null;
  let prompt: string | null = null;
  const agents: TitleModelAgents = {
    getAgentAuthStatusMap: async () => ({}),
    getAgentReadinessMap: async () => ({}),
    getAgentCatalogEntries: async () => [],
    localGenerationInventory: () => new Map(),
    getAgentCatalogEntry: async () => null,
    runSingleQuery: async (value) => {
      prompt = value;
      return input.reply;
    },
  };
  const context = {
    chatId: 'synthetic-chat',
    agents,
    settings: {
      getUiSettings: () => ({ chatTitle: input.persisted }),
      getChatName: () => stored,
      setSessionName: async (_chatId: string, title: string) => { stored = title; },
      setSessionNameIfAbsent: async (_chatId: string, title: string) => {
        if (stored) return false;
        stored = title;
        return true;
      },
    },
    recentTitleIcons: { getRecentIcons: () => ['\u{1f9ea}'] },
  };
  if (input.automatic) {
    await maybeGenerateChatTitle({ ...context, firstPrompt: input.source });
    return { result: null, stored, prompt };
  }
  const result = await generateChatTitleFromMessage({ ...context, message: input.source });
  return { result, stored, prompt };
}
