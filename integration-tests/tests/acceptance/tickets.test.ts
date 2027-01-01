import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { clickWorkspaceWindowAddAction, collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';

journey('tickets', async ({ page, integration }, show) => {
  await page.goto(integration.garcon.baseUrl);
  await collapseCanonicalFilesWindow(page);
  await clickWorkspaceWindowAddAction(page, 'Open Tickets');
  const title = 'Check keyboard navigation';
  const description = 'Verify the tab order in the editor.';
  await show(async () => {
    await page.getByRole('button', { name: 'New ticket', exact: true }).describe('New ticket').click();
    const dialog = page.getByRole('dialog');
    await dialog.getByLabel('Title', { exact: true }).describe('Title').fill(title);
    await dialog.getByLabel('Project', { exact: true }).describe('Project').fill('Release');
    await dialog.getByLabel('Description', { exact: true }).describe('Description').fill(description);
    await dialog.getByRole('button', { name: 'Create ticket', exact: true }).describe('Create').click();
    await expect(dialog).toBeHidden();
    await page.reload();
    await page.getByText(title, { exact: true }).first().describe('Saved ticket').click();
    await expect(page.getByText(description, { exact: true }).first()).toBeVisible();
  });
});
