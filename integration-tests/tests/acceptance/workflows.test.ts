import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { configureLaunch, dismissWorkflowSetup, openWorkflowLibrary, refreshLaunchPreview, runSurface } from '../../support/workflow-browser.js';
import { saveWorkflowSource, singleFileWorkflowBundle, waitForRunDetail } from '../../support/workflow-runs.js';
import type { WorkflowRunResponse } from '../../../contract/workflow-types.js';

journey('workflows', async ({ page, integration }, show) => {
  const source = 'async def run(wf, inputs):\n    return "Release checklist ready"\nworkflow(name="Prepare release", run=run)';
  await saveWorkflowSource(integration.client, singleFileWorkflowBundle(source), 'Prepare release');
  await page.goto(integration.garcon.baseUrl);
  await dismissWorkflowSetup(page);
  await show(async () => {
    const library = await openWorkflowLibrary(page);
    await library.locator('[data-workflow-library-definition]').describe('Prepare release').click();
    await page.locator('[data-workflow-start-saved]').describe('Run latest save').click();
    const launch = page.getByRole('dialog', { name: 'Run Prepare release' });
    await configureLaunch(launch, { projectPath: integration.executionDirs.project });
    await refreshLaunchPreview(launch);
    const started = page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/api/v1/workflows/runs'));
    await launch.locator('[data-workflow-start]').describe('Start workflow').click();
    const { run }: WorkflowRunResponse = await (await started).json();
    const detail = await waitForRunDetail(integration, run.runId, value => value.run.status !== 'running');
    expect(detail.run.status).toBe('completed');
    expect(detail.result).toBe('Release checklist ready');
    await expect(runSurface(page, 'workflow-run:' + run.runId)).toContainText('Release checklist ready');
  });
});
