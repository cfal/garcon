import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { expect } from 'playwright/test';
import { reviewPause } from '../../acceptance/clip.js';
import { journey } from '../../acceptance/journey.js';

journey('settings', async ({ page, integration }, show) => {
  await page.goto(integration.garcon.baseUrl);
  const preferences = async () => {
    await page.getByRole('button', { name: 'More actions', exact: true }).describe('More actions').click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).describe('Settings').click();
    await page.getByRole('tab', { name: 'General', exact: true }).describe('General').click();
  };
  const search = page.locator('#transcript-search-enabled').describe('Transcript search');
  const enabled = async () => (await integration.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).features?.transcriptSearch.enabled;
  const shortcuts = page.getByRole('tab', { name: 'Shortcuts' }).describe('Shortcuts');
  const shortcut = page.getByRole('switch', { name: 'Send by Shift+Enter', exact: true }).describe('Send by Shift+Enter');
  await show(async () => {
    await preferences();
    await expect(search).not.toBeChecked();
    await search.click();
    await expect.poll(enabled).toBe(true);
    await shortcuts.click();
    await expect(shortcut).not.toBeChecked();
    await shortcut.click();
    await expect(shortcut).toBeChecked();
    await reviewPause(1600);
    await page.reload();
    await preferences();
    await expect(search).toBeChecked();
    expect(await enabled()).toBe(true);
    await shortcuts.click();
    await expect(shortcut).toBeChecked();
  });
});
