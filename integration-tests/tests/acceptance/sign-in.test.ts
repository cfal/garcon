import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { seed } from '../../acceptance/chat.js';

journey('sign-in', async (fixture, show) => {
  const { page, integration } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the saved itinerary.');
  await integration.client.waitForTurnTerminal(chatId, turnId);
  const credentials = integration.garcon.credentials!;
  await page.addInitScript(() => {
    localStorage.setItem('garcon.logout-epoch', '1');
    localStorage.removeItem('bearer-token');
  });
  await page.goto(integration.garcon.baseUrl + '/login?returnTo=/chat/' + chatId);
  await page.getByLabel('Username', { exact: true }).fill(credentials.username);
  await page.locator('input[type=password]').fill(credentials.password);
  await show(async () => {
    await reviewPause(1500);
    await page.getByRole('button', { name: 'Sign in', exact: true }).describe('Sign in').click();
    await page.waitForURL('**/chat/' + chatId);
    await expect(page.locator('[data-chat-row-id]').getByText('Review the saved itinerary.', { exact: true })).toBeInViewport();
  });
});
