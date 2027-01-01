import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { createSearchNavigationTarget } from '../../support/search-navigation-fixture.js';
import { openChat, seed } from '../../acceptance/chat.js';

journey('search', async (fixture, show) => {
  const { target, marker } = await createSearchNavigationTarget(fixture.integration, 'observatory');
  const row = fixture.page.locator(`[data-chat-row-id="${target.transcriptViewId}:${target.ordinal}"]`);
  await openChat(fixture, target.chatId);
  await expect(fixture.page.getByText('Synthetic later row 109.', { exact: true })).toBeInViewport();
  await expect(row).not.toBeInViewport();
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await openChat(fixture, chatId);
  await show(async () => {
    await page.getByRole('button', { name: 'Search chats...', exact: true }).describe('Search chats').click();
    await page.getByPlaceholder('Search chats...', { exact: true }).describe('Search').fill(marker);
    const match = page.locator('[data-slot="transcript-search-snippet"]').filter({ hasText: marker }).first();
    await expect(match).toBeVisible();
    await reviewPause(1200);
    await match.describe('Matching message').click();
    await page.waitForURL('**/chat/' + target.chatId);
    await expect(row).toContainText(marker);
    await expect(row).toBeInViewport({ ratio: 1 });
  });
});
