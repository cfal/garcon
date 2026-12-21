import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type {
  WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunResponse, WorkflowRunsResponse,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { dismissWorkflowSetup, expectServedWebBuild, openWorkflowLibrary, runSurface } from '../../support/workflow-browser.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const api = '/api/v1/workflows';

test('an operator can stop an older run with full browser storage and an outstanding decision reply', async () => {
  await withChromiumFixture('workflow-older-run-stop', async ({ page, integration }, phase) => {
    const { client, executionDirs } = integration;
    async function launchRequest(source: string) {
      const request: WorkflowPreviewRequest = {
        source: { draft: { bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } } } },
        target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'shell' },
        inputs: {}, budget: { maxLaunches: 1 },
      };
      const preview = await client.post<WorkflowPreviewResponse>(api + '/preview', request);
      expect(preview.diagnostics.filter(issue => issue.severity === 'error')).toEqual([]);
      return { ...request, previewDigest: preview.previewDigest, confirmBypass: false };
    }
    const waiting = await launchRequest(`review = user_decision(name= "review", prompt = "Continue?", choices = [ { "id": "yes" } ])
async def run(wf, inputs):
    await wf.ask(review, {})
    return (await wf.ask(review, {}))["choice"]
workflow(name="Earlier review", run=run)`);
    const { run } = await client.post<WorkflowRunResponse>(api + '/runs', { ...waiting, requestId: crypto.randomUUID() });
    await waitForRunDetail(integration, run.runId, detail => detail.pending.some(item => item.actionId === 'review'));

    phase('placing the pending run behind one full page of newer runs');
    const finished = await launchRequest('async def run(wf, inputs):\n    return "done"\nworkflow(name="Later work", run=run)');
    for (let index = 0; index < 100; index++) {
      await client.post<WorkflowRunResponse>(api + '/runs', { ...finished, requestId: crypto.randomUUID() });
    }
    const first = await client.get<WorkflowRunsResponse>(api + '/runs');
    expect(first.runs).toHaveLength(100);
    expect(first.runs.some(item => item.runId === run.runId)).toBe(false);
    expect(first.nextCursor).toBeTruthy();

    await expectServedWebBuild(integration.garcon.baseUrl);
    await page.setViewportSize({ width: 1700, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    await dismissWorkflowSetup(page);
    await expect(page.locator('[data-workflow-sidebar], [data-workflow-new], [data-workflow-from-files-open], [data-workflow-import], [data-workflow-run-link], [data-workflow-library-open]')).toHaveCount(0);
    const library = await openWorkflowLibrary(page);
    const links = library.locator('[data-workflow-library-run]');
    await expect(links).toHaveCount(100);
    await library.getByRole('button', { name: 'Older runs', exact: true }).click();
    await library.locator(`[data-workflow-library-run="${run.runId}"]`).click();
    const surface = runSurface(page, `workflow-run:${run.runId}`);
    await expect(surface.locator('[data-workflow-stop]')).toBeEnabled();

    phase('committing a decision but holding its acknowledgement');
    const committed = new Deferred<number>();
    const deliver = new Deferred<void>();
    await page.route('**/api/v1/workflows/runs/decide', async route => {
      const response = await route.fetch();
      committed.resolve(response.status());
      await deliver.promise;
      await route.fulfill({ response });
    });
    try {
      await surface.locator('[data-workflow-node]').first().click();
      const inspector = surface.locator('[data-workflow-live-actions]');
      await inspector.getByRole('radio', { name: 'yes', exact: true }).check();
      await inspector.getByRole('button', { name: 'Record decision', exact: true }).click();
      expect(await withTimeout(committed.promise, 10_000, () => 'The real decision did not commit')).toBe(200);
      await waitForRunDetail(integration, run.runId, detail => detail.pending.some(item => item.occurrence === 2));

      phase('confirming Stop before delivering the decision reply, with browser storage full');
      await page.evaluate(() => {
        Storage.prototype.setItem = () => { throw new DOMException('Storage full', 'QuotaExceededError'); };
      });
      await expect(surface.locator('[data-workflow-stop]')).toBeEnabled();
      await surface.locator('[data-workflow-stop]').click();
      const [ack] = await Promise.all([
        page.waitForResponse(reply => new URL(reply.url()).pathname === '/api/v1/workflows/runs/stop'
          && reply.request().method() === 'POST'),
        page.getByRole('dialog', { name: 'Stop this run?' }).getByRole('button', { name: 'Stop', exact: true }).click(),
      ]);
      expect(ack.ok()).toBe(true);
      expect(ack.request().postDataJSON().runId).toBe(run.runId);
    } finally {
      deliver.resolve();
      await page.unrouteAll({ behavior: 'wait' });
    }
    await expect(surface.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'stopped');
    const stopped = await waitForRunDetail(integration, run.runId, detail => detail.run.status === 'stopped');
    expect(stopped.budget.launchesUsed).toBe(0);
    const libraryAgain = await openWorkflowLibrary(page);
    await libraryAgain.getByRole('button', { name: 'Newer runs', exact: true }).click();
    await expect(libraryAgain.locator('[data-workflow-library-run]')).toHaveCount(100);
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 120_000);
