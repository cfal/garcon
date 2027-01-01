import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';

journey('settings', async ({ page, integration }, show) => {
  await page.goto(integration.garcon.baseUrl);
  const preferences = async () => {
    await page.getByRole('button', { name: 'More actions', exact: true }).describe('More actions').click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).describe('Settings').click();
    await page.getByRole('tab', { name: 'Shortcuts', exact: true }).describe('Shortcuts').click();
  };
  const shortcut = page.getByRole('switch', { name: 'Send by Shift+Enter', exact: true }).describe('Send by Shift+Enter');
  await show(async () => {
    await preferences();
    await expect(shortcut).not.toBeChecked();
    await shortcut.click();
    await expect(shortcut).toBeChecked();
    await reviewPause(1600);
    await page.reload();
    await preferences();
    await expect(shortcut).toBeChecked();
  });
});
