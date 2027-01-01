import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { seed } from '../../acceptance/chat.js';
import { openPreambles } from '../../support/preamble-dialog.js';

journey('prompts-scripts', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);

  const { dialog } = await openPreambles(page, fixture.integration.garcon.baseUrl + '/chat/' + chatId);
  const prompt = 'Summarize the changes in plain English.';
  await show(async () => {
    const workflow = 'garcon-workflow';
    await dialog.getByRole('switch', { name: 'Include ' + workflow + ' by default' }).describe('Enable workflow').click();
    await expect(dialog.getByRole('switch', { name: 'Exclude ' + workflow + ' from defaults' })).toBeChecked();
    await dialog.getByRole('button', { name: 'New', exact: true }).describe('New').click();
    await page.getByRole('menuitem', { name: 'Prompt', exact: true }).describe('Prompt').click();
    await page.getByRole('textbox', { name: 'Title', exact: true }).describe('Title').fill('Summary');
    await page.getByRole('textbox', { name: 'Prompt text', exact: true }).describe('Prompt').fill(prompt);
    await page.getByRole('tab', { name: 'Settings' }).describe('Settings').click();
    await page.getByRole('textbox', { name: 'Alias', exact: true }).describe('Alias').fill('summary');
    await page.getByRole('button', { name: 'Save', exact: true }).describe('Save').click();
    await expect(page.getByText('Saved', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Back to prompts and scripts' }).describe('Library').click();
    await dialog.describe('Prompts and scripts').press('Escape');
    const composer = page.getByPlaceholder('Reply...', { exact: true }).describe('Reply');
    await composer.fill('/s summary');
    await composer.press('Enter');
    await expect(composer).toHaveValue(prompt);
    await composer.press('Enter');
    await client.waitForCommittedUserInput(chatId, prompt);
    await expect(page.locator('[data-chat-row-id]').getByText('echo:' + prompt)).toBeInViewport();
  });
});
