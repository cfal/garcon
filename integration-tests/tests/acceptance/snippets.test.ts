import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { seed, openChat } from '../../acceptance/chat.js';
import { openPreambles } from '../../support/preamble-dialog.js';

journey('snippets', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  const { dialog } = await openPreambles(page, fixture.integration.garcon.baseUrl);
  const text = 'Summarize the changes in plain English.';
  await show(async () => {
    const workflow = 'garcon-workflow';
    await dialog.getByRole('switch', { name: 'Include ' + workflow + ' by default' }).describe('Enable workflow').click();
    await expect(dialog.getByRole('switch', { name: 'Exclude ' + workflow + ' from defaults' })).toBeChecked();
    await dialog.getByRole('button', { name: 'New', exact: true }).describe('New').click();
    await page.getByRole('menuitem', { name: 'Text snippet', exact: true }).describe('Text snippet').click();
    await page.getByRole('textbox', { name: 'Title', exact: true }).describe('Title').fill('Summary');
    await page.getByRole('textbox', { name: 'Snippet text', exact: true }).describe('Snippet text').fill(text);
    await page.getByRole('tab', { name: 'Settings' }).describe('Settings').click();
    await page.getByRole('textbox', { name: 'Alias', exact: true }).describe('Alias').fill('summary');
    await page.getByRole('button', { name: 'Save', exact: true }).describe('Save').click();
    await expect(page.getByText('Saved', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Back to snippets' }).describe('Back to snippets').click();
    const table = dialog.locator('[data-slot="preambles-scroll-body"]');
    await expect(table.getByRole('switch', { name: 'Exclude ' + workflow + ' from defaults' })).toBeChecked();
    const summary = table.locator('[data-slot="preamble-row"]').filter({ hasText: 'Summary' });
    await expect(summary.getByText('summary', { exact: true })).toBeVisible();
    await dialog.describe('Snippets').press('Escape');
    const library = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const guide = library.preambles.find(entry => entry.title === workflow && entry.builtIn);
    expect(guide?.enabled).toBe(true);
    const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
    await client.waitForTurnTerminal(chatId, turnId);
    const selection = await client.get<ChatPreambleSelectionTargetResponse>('/api/v1/chats/preambles?chatId=' + chatId);
    expect(selection.selection.orderedPreambleIds).toContain(guide!.id);
    const first = fixture.integration.fakeProviders.openAi.requests().find(request =>
      request.lastUserText.includes('Review the project notes.'));
    expect(JSON.stringify(first?.body.messages)).toContain('# Garcon Workflow');
    const composer = await openChat(fixture, chatId);
    await composer.fill('/s summary');
    await composer.press('Enter');
    await expect(composer).toHaveValue(text);
    await composer.press('Enter');
    await client.waitForCommittedUserInput(chatId, text);
    await expect(page.locator('[data-chat-row-id]').getByText('echo:' + text)).toBeInViewport();
  });
});
