import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { realpath } from 'node:fs/promises';
import { sep } from 'node:path';
import { expect, type Locator, type Page, type Request, type Route } from 'playwright/test';
import type {
  WorkflowDefinition, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowPublishRequest,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { dismissWorkflowSetup, expectServedWebBuild, runSurface } from '../../support/workflow-browser.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const BASE = '/api/v1/workflows';
const NAME = 'Synthetic start recovery';
const RESULT = 'synthetic completion';
const SOURCE = `unused = shell(name= "declared_command", script = "printf synthetic")
async def run(wf, inputs):
    return "${RESULT}"
workflow(name="${NAME}", run=run)`;

function isPost(request: Request, path: string): boolean {
  return request.method() === 'POST' && new URL(request.url()).pathname === `${BASE}${path}`;
}

const runs = (fixture: IntegrationFixture) => fixture.client.get<WorkflowRunsResponse>(`${BASE}/runs`);

async function setup(page: Page, fixture: IntegrationFixture): Promise<WorkflowDefinition> {
  const definition = await fixture.client.post<WorkflowDefinition>(`${BASE}/definitions/publish`, {
    requestId: crypto.randomUUID(),
    definitionId: crypto.randomUUID(),
    name: NAME,
    bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': SOURCE } },
  } satisfies WorkflowPublishRequest);
  expect(definition.revision).toBe(1);
  await expectServedWebBuild(fixture.garcon.baseUrl);
  await page.setViewportSize({ width: 1800, height: 1000 });
  await page.goto(fixture.garcon.baseUrl);
  await dismissWorkflowSetup(page);
  return definition;
}

async function openLaunch(page: Page, definitionId: string): Promise<Locator> {
  await page.locator('[data-workflow-sidebar]').getByRole('button', { name: 'Published workflows', exact: true }).click();
  const picker = page.getByRole('dialog', { name: 'Published workflows', exact: true });
  await picker.locator(`[data-workflow-definition="${definitionId}"]`).click();
  await picker.locator('[data-workflow-revision="1"]').check();
  await picker.locator('[data-workflow-start-published]').click();
  return page.getByRole('dialog', { name: `Start ${NAME} revision 1`, exact: true });
}

async function preview(page: Page, launch: Locator, folder: string, effectiveFolder: string): Promise<WorkflowPreviewResponse> {
  await launch.getByLabel('Folder', { exact: true }).fill(folder);
  await launch.getByRole('combobox', { name: /^Agent\b/ }).selectOption('shell');
  const [response] = await Promise.all([
    page.waitForResponse(response => isPost(response.request(), '/preview')),
    launch.locator('[data-workflow-preview]').click(),
  ]);
  const request: WorkflowPreviewRequest = response.request().postDataJSON();
  expect(request.target.projectPath).toBe(folder);
  expect(response.ok()).toBe(true);
  const body: WorkflowPreviewResponse = await response.json();
  expect(body.actions).toEqual([expect.objectContaining({ actionId: 'declared_command', projectPath: effectiveFolder })]);
  await expect(launch.locator('[data-workflow-preview-summary]')).toBeVisible();
  if (body.requiresBypassConfirmation) {
    await launch.getByRole('checkbox', { name: /allow every bypass-permission action/i }).check();
  }
  return body;
}

interface ForwardedStart {
  request: WorkflowStartRequest;
  status: number;
  response: WorkflowRunResponse;
}

test('published Start replays the original request after its committed reply is lost and the folder spelling changes', async () => {
  const attempts: WorkflowStartRequest[] = [];
  let first: ForwardedStart | undefined;
  let retry: { request: WorkflowStartRequest; status: number } | undefined;
  await withChromiumFixture('workflow-start-retry', async ({ page, integration, withExpectedConsoleErrors }, phase) => {
    const definition = await setup(page, integration);
    const canonical = await realpath(integration.executionDirs.project);
    const equivalent = canonical + sep;
    expect(await realpath(equivalent)).toBe(canonical);
    const launch = await openLaunch(page, definition.definitionId);
    const originalPreview = await preview(page, launch, canonical, canonical);
    expect((await runs(integration)).runs).toHaveLength(0);

    phase('forwarding Start to the real controller and dropping only its reply');
    page.on('request', request => {
      if (isPost(request, '/runs')) attempts.push(request.postDataJSON());
    });
    const forwarded = Promise.withResolvers<ForwardedStart>();
    const endpoint = `**${BASE}/runs`;
    const dropAck = async (route: Route) => {
      const request = route.request();
      if (!isPost(request, '/runs')) return route.continue();
      try {
        const response = await route.fetch({ maxRetries: 0 });
        forwarded.resolve({ request: request.postDataJSON(), status: response.status(), response: await response.json() });
      } catch (error) {
        forwarded.reject(error);
      } finally {
        await route.abort('failed');
      }
    };
    await page.route(endpoint, dropAck);
    await withExpectedConsoleErrors(['Failed to load resource: net::ERR_FAILED'], async () => {
      [first] = await Promise.all([
        withTimeout(forwarded.promise, 20_000, () => 'Start did not reach the real controller'),
        launch.locator('[data-workflow-start]').click(),
      ]);
      expect(first.status).toBe(200);
      await expect(launch.locator('[data-workflow-start-uncertain]')).toBeVisible();
      await expect(launch.locator('[data-workflow-start]')).toBeEnabled();
    });
    await page.unroute(endpoint, dropAck);
    if (!first) throw new Error('No committed Start was observed');
    const runId = first.response.run.runId;
    expect(first.request).toMatchObject({
      requestId: expect.any(String), previewDigest: originalPreview.previewDigest,
      source: { published: { definitionId: definition.definitionId, revision: 1 } },
      target: { projectPath: canonical },
    });
    const before = await waitForRunDetail(integration, runId, detail => detail.run.status !== 'running');
    expect(before).toMatchObject({ run: { runId, status: 'completed', isDraftTest: false }, result: RESULT });
    expect((await runs(integration)).runs.map(run => run.runId)).toEqual([runId]);

    phase('reopening after reload and repeating preview with the equivalent folder');
    await page.reload();
    const reopened = await openLaunch(page, definition.definitionId);
    await expect(reopened.locator('[data-workflow-start-uncertain]')).toBeVisible();
    const alternatePreview = await preview(page, reopened, equivalent, canonical);
    expect(alternatePreview.previewDigest).toBe(originalPreview.previewDigest);
    await expect(reopened.getByLabel('Folder', { exact: true })).toHaveValue(equivalent);
    const start = reopened.locator('[data-workflow-start]');
    await expect(start).toBeEnabled();
    const startLabel = await start.innerText();
    const recovery = await reopened.locator('[data-workflow-start-uncertain]').getAttribute('data-workflow-start-recovery');
    expect(attempts).toEqual([first.request]);

    phase('retrying Start with the original id and exact body');
    const [ack] = await Promise.all([
      page.waitForResponse(response => isPost(response.request(), '/runs')),
      start.click(),
    ]);
    retry = { request: ack.request().postDataJSON(), status: ack.status() };
    expect(retry.request.requestId).toBe(first.request.requestId);
    expect(retry.request, 'recovery must resend the original body despite the new folder spelling').toEqual(first.request);
    expect(startLabel).toBe('Retry start');
    expect(recovery).toBe('retry');
    expect(ack.ok()).toBe(true);
    const replayed: WorkflowRunResponse = await ack.json();
    expect(replayed.run.runId).toBe(runId);
    await expect(reopened).toHaveCount(0);
    await expect(runSurface(page, `workflow-run:${runId}`).locator('[data-workflow-run-status]'))
      .toHaveAttribute('data-workflow-run-status', 'completed');
    expect(attempts).toEqual([first.request, first.request]);
    expect((await runs(integration)).runs.map(run => run.runId)).toEqual([runId]);
  }, async () => ({ first, retry, attempts }), { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('published Start sends no request when the browser cannot write its recovery receipt', async () => {
  const attempts: WorkflowStartRequest[] = [];
  const replies: number[] = [];
  await withChromiumFixture('workflow-start-receipt-refused', async ({ page, integration }, phase) => {
    const definition = await setup(page, integration);
    const launch = await openLaunch(page, definition.definitionId);
    const folder = await realpath(integration.executionDirs.project);
    await preview(page, launch, folder, folder);
    expect((await runs(integration)).runs).toHaveLength(0);

    phase('denying only workflow receipt writes and observing Start traffic');
    const denials = await page.evaluateHandle(() => {
      const counter = { writes: 0 };
      const original = Storage.prototype.setItem;
      Storage.prototype.setItem = function (key, value) {
        if (this === window.localStorage &&
            (key.startsWith('workflow_intent_receipt_v1_') || key.startsWith('workflow_start_receipt_v1_'))) {
          counter.writes += 1;
          throw new DOMException('Synthetic workflow receipt storage denial', 'QuotaExceededError');
        }
        return original.call(this, key, value);
      };
      return counter;
    });
    page.on('request', request => {
      if (isPost(request, '/runs')) attempts.push(request.postDataJSON());
    });
    page.on('response', response => {
      if (isPost(response.request(), '/runs')) replies.push(response.status());
    });
    await launch.locator('[data-workflow-start]').click();
    const refused = launch.locator('[data-workflow-start-refused]');
    await expect.poll(async () => replies.length > 0 || await refused.isVisible()).toBe(true);
    expect(await denials.evaluate(counter => counter.writes)).toBeGreaterThan(0);
    await denials.dispose();
    const journal = (await runs(integration)).runs;
    expect({ posts: attempts.length, runs: journal.length }, 'without a durable receipt Start must not leave the browser')
      .toEqual({ posts: 0, runs: 0 });
    await expect(refused).toBeVisible();
  }, async () => ({ attempts, replies }), { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);
