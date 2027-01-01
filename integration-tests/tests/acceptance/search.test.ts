import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';

journey('search', async (fixture, show) => {
  const held = fixture.integration.fakeProviders.openAi.holdNext({ lastUserText: 'Plan a night walk.' });
  const target = await seed(fixture, 'Plan a night walk.');
  await held.received;
  held.releaseText('Find a quiet observatory.');
  await fixture.integration.client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
  await fixture.integration.client.waitForTurnTerminal(target.chatId, target.turnId);
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await openChat(fixture, chatId);
  await client.waitForChatSearch({ query: 'observatory' }, result => result.results[0]?.snippets.length === 1);
  await show(async () => {
    await page.getByRole('button', { name: 'Search chats...', exact: true }).describe('Search chats').click();
    await page.getByPlaceholder('Search chats...', { exact: true }).describe('Search').fill('observatory');
    const match = page.locator('[data-slot="transcript-search-snippet"]').filter({ hasText: 'observatory' }).first();
    await expect(match).toBeVisible();
    await reviewPause(1200);
    await match.describe('Matching message').click();
    await page.waitForURL('**/chat/' + target.chatId);
    await expect(page.locator('[data-chat-row-id]').getByText('Find a quiet observatory.', { exact: true })).toBeInViewport();
  });
});
