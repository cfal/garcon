import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';

journey('new-chat-model', async ({ page, integration }, show) => {
  await page.goto(integration.garcon.baseUrl);
  await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Project Path', { exact: true }).fill(integration.executionDirs.project);
  await dialog.getByLabel('Project Path', { exact: true }).press('Escape');
  const prompt = 'Suggest a title for the release notes.';
  const held = integration.fakeProviders.openAi.holdNext({ lastUserText: prompt });
  await show(async () => {
    await dialog.locator('[data-slot="model-selector-trigger"]').describe('Select model').click();
    await page.getByText('Chat Completions', { exact: true }).first().describe('Chat Completions').click();
    await page.getByRole('option', { name: 'Integration Echo', exact: true }).describe('Integration Echo').click();
    await dialog.getByPlaceholder('How can I help you today?').describe('Prompt').fill(prompt);
    await dialog.getByRole('button', { name: 'Start session', exact: true }).describe('Start session').click();
    const request = await held.received;
    held.releaseText('A faster start to every project');
    await expect(page.getByText('A faster start to every project', { exact: true }).last()).toBeVisible();
    expect(request.body.model).toBe(integration.directAgents.openAi.provider.model);
  });
});
