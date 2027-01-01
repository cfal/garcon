import { expect } from 'playwright/test';
import type { ApiProviderManagement, ApiProviderInput } from '../../../contract/api-providers.js';
import { journey } from '../../acceptance/journey.js';

journey('new-chat-model', async ({ page, integration }, show) => {
  const { client, directAgents } = integration;
  const catalog = await client.get<ApiProviderManagement>('/api/v1/api-providers');
  const provider = catalog.providers.find(entry => entry.id === directAgents.openAi.provider.providerId)!;
  const endpoint = provider.endpoints[0];
  const model = { value: 'release-writer', label: 'Release Writer' };
  expect(endpoint.defaultModel).not.toBe(model.value);
  await client.put('/api/v1/api-providers?id=' + provider.id, {
    templateId: 'custom', label: provider.label, revision: provider.revision,
    endpoint: {
      id: endpoint.id, protocol: endpoint.protocol, baseUrl: endpoint.baseUrl, capabilities: endpoint.capabilities,
      defaultModel: endpoint.defaultModel, supportsImages: endpoint.supportsImages, models: [...endpoint.models, model],
    },
  } satisfies ApiProviderInput);
  await page.goto(integration.garcon.baseUrl);
  await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Project Path', { exact: true }).fill(integration.executionDirs.project);
  await dialog.getByLabel('Project Path', { exact: true }).press('Escape');
  const prompt = 'Suggest a title for the release notes.';
  const held = integration.fakeProviders.openAi.holdNext({ lastUserText: prompt });
  try {
    await show(async () => {
      await dialog.locator('[data-slot="model-selector-trigger"]').describe('Select model').click();
      await page.getByText('Chat Completions', { exact: true }).first().describe('Chat Completions').click();
      await page.getByRole('option', { name: model.label, exact: true }).describe(model.label).click();
      await dialog.getByPlaceholder('How can I help you today?').describe('Prompt').fill(prompt);
      await dialog.getByRole('button', { name: 'Start session', exact: true }).describe('Start session').click();
      const request = await held.received;
      held.releaseText('A faster start to every project');
      await expect(page.getByText('A faster start to every project', { exact: true }).last()).toBeVisible();
      expect(request.body.model).toBe(model.value);
    });
  } finally {
    held.releaseEcho();
  }
});
