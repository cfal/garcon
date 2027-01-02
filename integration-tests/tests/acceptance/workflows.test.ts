import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { dismissWorkflowSetup, runSurface } from '../../support/workflow-browser.js';
import { saveWorkflowSource, singleFileWorkflowBundle, waitForRunDetail } from '../../support/workflow-runs.js';
import type { WorkflowRunResponse } from '../../../contract/workflow-types.js';

journey('workflows', async ({ page, integration }, show) => {
  const source = 'async def run(wf, inputs):\n    return "Release checklist ready"\nworkflow(name="Prepare release", run=run)';
  await saveWorkflowSource(integration.client, singleFileWorkflowBundle(source), 'Prepare release');
  await page.goto(integration.garcon.baseUrl);
  await dismissWorkflowSetup(page);
  await show(async () => {
    await page.getByRole('button', { name: 'More actions', exact: true }).describe('More actions').click();
    await page.getByRole('menuitem', { name: 'Workflows', exact: true }).describe('Workflows').click();
    const library = page.locator('[data-workflow-library]').filter({ visible: true });
    await library.locator('[data-workflow-library-definition]').describe('Prepare release').click();
    await page.locator('[data-workflow-start-saved]').describe('Run latest save').click();
    const launch = page.getByRole('dialog', { name: 'Run Prepare release' });
    const [started] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/api/v1/workflows/runs')),
      launch.locator('[data-workflow-start]').describe('Start workflow').click(),
    ]);
    expect(started.ok()).toBe(true);
    const { run }: WorkflowRunResponse = await started.json();
    const detail = await waitForRunDetail(integration, run.runId, value => value.run.status !== 'running');
    expect(detail.run.status).toBe('completed');
    expect(detail.result).toBe('Release checklist ready');
    await expect(runSurface(page, 'workflow-run:' + run.runId)).toContainText('Release checklist ready');
  });
});
