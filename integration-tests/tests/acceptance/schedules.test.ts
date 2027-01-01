import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';

const minute = 60_000;

journey('schedules', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await page.addInitScript(seedLocalSettings, { composerStatusBarAlwaysShowScheduledTasks: true });
  await openChat(fixture, chatId);
  const prompt = 'Prepare the weekly progress report.';
  await show(async () => {
    await page.getByRole('button', { name: 'Scheduled tasks' }).describe('Scheduled tasks').click();
    await page.getByRole('button', { name: 'Create new task' }).describe('New task').click();
    const editor = page.getByRole('dialog', { name: 'Add Scheduled Prompt' });
    await editor.locator('#scheduled-prompt-name').describe('Name').fill('Weekly report');
    await editor.getByRole('textbox', { name: 'Prompt', exact: true }).describe('Prompt').fill(prompt);
    await editor.getByRole('tab', { name: 'Schedule' }).describe('Schedule').click();
    const due = Math.ceil((Date.now() + 10_000) / minute) * minute;
    const local = new Date(due - new Date(due).getTimezoneOffset() * minute).toISOString();
    await editor.locator('#scheduled-prompt-date').describe('Date').fill(local.slice(0, 10));
    await editor.locator('#scheduled-prompt-time').describe('Time').fill(local.slice(11, 16));
    await editor.getByRole('button', { name: 'Save' }).describe('Save').click();
    const saved = page.getByRole('dialog', { name: 'Edit Scheduled Prompt' });
    await expect(saved).toBeVisible();
    const snapshot = await client.getScheduledPrompts();
    expect(snapshot.prompts[0].schedule.type).toBe('once');
    expect(Date.parse(snapshot.prompts[0].schedule.nextRunAt)).toBe(due);
    expect(snapshot.runLog).toHaveLength(0);
    await reviewPause(1500);
    await saved.getByRole('button', { name: 'Close', exact: true }).describe('Close').click();
    await client.waitForCommittedUserInput(chatId, prompt, { timeoutMs: due - Date.now() + 10_000 });
    expect(Date.now()).toBeGreaterThanOrEqual(due);
    await expect(page.locator('[data-chat-row-id]').getByText('echo:' + prompt)).toBeInViewport();
    const requests = fixture.integration.fakeProviders.openAi.requests().filter(request => request.lastUserText === prompt);
    expect(requests).toHaveLength(1);
    expect(requests[0].receivedAt).toBeGreaterThanOrEqual(due);
  });
}, async start => {
  const windowStart = Math.ceil((Date.now() + 31_000) / minute) * minute - 31_000;
  await reviewPause(Math.max(0, windowStart - Date.now()));
  await start({});
});
