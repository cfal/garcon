import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';

journey('mobile-sidebar', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'recent' });
  const chats = [];
  for (const place of [
    'Harbor', 'Orchard', 'Meadow', 'Waterfall', 'Marina', 'Dunes', 'Forest', 'Castle',
    'Estuary', 'Lake', 'Market', 'Gardens', 'Gallery', 'Vineyard', 'Station', 'Aquarium',
    'Beach', 'Park', 'Lighthouse', 'Museum', 'Pier', 'Old town', 'Cliffs', 'River',
  ]) {
    const content = place + ' walking tour';
    const { chatId, turnId } = await seed(fixture, content);
    await client.waitForTurnTerminal(chatId, turnId);
    chats.push({ chatId, content });
  }
  const target = chats[0];
  await openChat(fixture, chats.at(-1)!.chatId);
  const drawer = page.getByRole('dialog', { name: 'Chats', exact: true });
  const viewport = drawer.locator('[data-scroll-area-viewport]:has([data-sidebar-virtual-list])');
  await show(async () => {
    await page.getByRole('button', { name: 'Menu', exact: true }).describe('Menu').click();
    await expect(drawer).toBeVisible();
    await viewport.describe('Chat list').hover();
    await page.mouse.wheel(0, 1200);
    await expect.poll(() => viewport.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
    const row = drawer.locator(`[data-sidebar-virtual-row="${target.chatId}"] button`).first();
    await expect(row).toBeInViewport({ ratio: 1 });
    await reviewPause(1500);
    await row.describe('Harbor').click();
    await expect(drawer).toBeHidden();
    await page.waitForURL(`**/chat/${target.chatId}`);
    await expect(page.locator('[data-chat-row-id]').getByText(target.content, { exact: true })).toBeInViewport();
  });
});
