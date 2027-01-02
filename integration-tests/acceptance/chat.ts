import { expect } from 'bun:test';
import { expect as visible, type Locator, type Page } from 'playwright/test';
import type { ChromiumFixture } from '../support/chromium-fixture.js';
import { assistantContents, userContents } from '../support/chat-assertions.js';

export async function start({ integration }: ChromiumFixture, content: string) {
  const chatId = integration.newChatId();
  const turn = await integration.client.startDirectChat({
    chatId, content, projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi,
  });
  return { chatId, turnId: turn.turnId };
}

export async function seed(fixture: ChromiumFixture, content: string): Promise<string> {
  const { chatId, turnId } = await start(fixture, content);
  await fixture.integration.client.waitForTurnTerminal(chatId, turnId);
  return chatId;
}

export function holdReply({ integration }: Pick<ChromiumFixture, 'integration'>, prompt: string | ((text: string) => boolean)) {
  const held = integration.fakeProviders.openAi.holdNext(
    typeof prompt === 'string' ? { lastUserText: prompt } : { matchesLastUserText: prompt },
  );
  return Object.assign(held, { [Symbol.dispose]: () => held.releaseEcho() });
}

export async function openChat({ page, integration }: ChromiumFixture, chatId: string) {
  await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
  const composer = page.getByPlaceholder('Reply...', { exact: true }).describe('Reply');
  await visible(composer).toBeVisible();
  return composer;
}

export async function transcript(
  { integration, page }: ChromiumFixture, chatId: string, prompts: string[], replies: string[],
  scope: Locator | Page = page,
) {
  const { messages } = await integration.client.getMessages(chatId);
  expect(userContents(messages)).toEqual(prompts);
  expect(assistantContents(messages)).toEqual(replies);
  const rows = scope.locator('[data-chat-row-id]');
  for (const text of [...prompts, ...replies]) {
    const item = rows.getByText(text, { exact: true }).describe('Reply');
    await visible(item).toHaveCount(1);
    await visible(item).toBeVisible();
    await visible(item.locator('xpath=ancestor::*[@data-chat-row-id][1]')).not.toHaveAttribute('data-chat-row-id', /^optimistic:/);
    await visible(item).toBeInViewport();
  }
}
