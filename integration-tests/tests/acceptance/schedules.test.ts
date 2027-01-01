import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';

journey('schedules', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await openChat(fixture, chatId);
  const prompt = 'Prepare the weekly progress report.';
  const minute = 60_000;
  const due = Math.ceil((Date.now() + 12_000) / minute) * minute;
  await Bun.sleep(new Date(due - 12_000));
  await show(async () => {
    await page.getByRole('button', { name: 'More actions', exact: true }).describe('More actions').click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).describe('Scheduled prompts').click();
    await client.createScheduledPrompt({
      expectedRevision: (await client.getScheduledPrompts()).revision,
      scheduledPrompt: {
        name: 'Weekly report', prompt,
        schedule: { type: 'once', runAtUtc: new Date(due).toISOString() },
        target: { type: 'existing-chat', chatId, busyBehavior: 'queue' },
      },
    });
    await expect(page.getByRole('article').filter({ hasText: 'Weekly report' })).toBeVisible();
    await reviewPause(1800);
    await page.keyboard.press('Escape');
    await client.waitForCommittedUserInput(chatId, prompt, { timeoutMs: due - Date.now() + 10_000 });
    await expect(page.locator('[data-chat-row-id]').getByText('echo:' + prompt)).toBeInViewport();
  });
});
