import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { mkdir, realpath, rename, symlink } from 'node:fs/promises';
import { join, sep } from 'node:path';
import { expect, type Locator, type Page, type Request, type Route } from 'playwright/test';
import type {
  WorkflowDefinition, WorkflowDefinitionResponse, WorkflowLaunchSource,
  WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowPublishRequest, WorkflowRunResponse, WorkflowRunsResponse,
  WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';
import {
  configureLaunch, refreshLaunchPreview, dismissWorkflowSetup, expectServedWebBuild, openWorkflowLibrary, runSurface,
} from '../../support/workflow-browser.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const BASE = '/api/v1/workflows';
const NAME = 'Synthetic start recovery';
const RESULT = 'synthetic completion';
const SOURCE = `async def run(wf, inputs):
    if inputs["run_tests"]:
        await wf.run_shell("printf synthetic", name="declared_command")
    return "${RESULT}"
workflow(name="${NAME}", inputs={"run_tests": "boolean"}, run=run)`;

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
  await dismissNewChatLanding(page);
  return definition;
}

async function openSavedLaunch(page: Page, definitionId: string, earlier = false): Promise<Locator> {
  const library = await openWorkflowLibrary(page);
  await expect(library.getByRole('button', { name: 'New', exact: true })).toBeVisible();
  await expect(library.getByRole('button', { name: 'Import', exact: true })).toBeVisible();
  await expect(library.getByRole('button', { name: /publish/i })).toHaveCount(0);
  await expect(page.locator('[data-workflow-definitions]')).toHaveCount(0);
  await library.locator(`[data-workflow-library-definition="${definitionId}"]`).click();
  const details = page.locator('[data-workflow-definition-details]');
  await expect(details).toBeVisible();
  await expect(details.locator('[data-workflow-latest-save]')).toBeChecked();
  await expect(details.getByRole('button', { name: 'Run latest save', exact: true })).toBeEnabled();
  if (earlier) {
    await details.getByRole('button', { name: 'History', exact: true }).click();
    await details.locator('[data-workflow-history]').locator('[data-workflow-revision="1"]').check();
    await expect(details.locator('[data-workflow-selected-earlier]')).toBeVisible();
    await expect(details.getByRole('button', { name: 'Run this earlier save', exact: true })).toBeEnabled();
  }
  await expect(details).not.toContainText(/\bRevision\s+\d+/);
  await expect(details).not.toContainText(/\bPublish(?:ed)?\b/);
  await details.locator('[data-workflow-start-saved]').click();
  await expect(details).toHaveCount(0);
  const title = earlier ? `Run an earlier save of ${NAME}` : `Run ${NAME}`;
  const launch = page.getByRole('dialog', { name: title, exact: true });
  await expect(launch).toBeVisible();
  await expect(launch.locator('[data-workflow-launch-context]'))
    .toHaveAttribute('data-workflow-launch-context', earlier ? 'earlier' : 'saved');
  return launch;
}

async function preview(
  launch: Locator,
  folder: string,
  effectiveFolder: string,
  source: WorkflowLaunchSource,
): Promise<WorkflowPreviewResponse> {
  await configureLaunch(launch, { projectPath: folder });
  const start = launch.locator('[data-workflow-start]');
  const { request, preview: body } = await refreshLaunchPreview(launch);
  expect(request.target.projectPath).toBe(folder);
  expect(request.inputs).toEqual({ run_tests: false });
  expect(request.source).toEqual(source);
  expect(body.actions).toEqual([expect.objectContaining({ actionId: 'declared_command', kind: 'shell', projectPath: effectiveFolder })]);
  await expect(launch.locator('[data-workflow-preview-summary]')).toBeVisible();
  expect(request.budget).toEqual({});
  await expect(start).toBeEnabled();
  return body;
}

interface ForwardedStart {
  request: WorkflowStartRequest;
  status: number;
  response: WorkflowRunResponse;
}

test('a saved workflow can run directly without an Automation switch', async () => {
  await withChromiumFixture('workflow-manual-run', async ({ page, integration }) => {
    const definition = await setup(page, integration);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Automation', exact: true }).click();
    const automation = settings.getByRole('tabpanel', { name: 'Automation', exact: true });
    await expect(automation).toBeVisible();
    await expect(automation.getByRole('switch', { name: 'Manual runs', exact: true })).toHaveCount(0);
    await settings.getByRole('button', { name: 'Close', exact: true }).click();
    await expect(settings).toBeHidden();

    const launch = await openSavedLaunch(page, definition.definitionId);
    const folder = await realpath(integration.executionDirs.project);
    const published = { definitionId: definition.definitionId, revision: definition.revision };
    const reviewed = await preview(launch, folder, folder, { published });
    expect(reviewed.previewDigest).not.toBe('');
    await expect(launch.getByRole('button', { name: 'Open Automation settings', exact: true })).toHaveCount(0);
    expect((await runs(integration)).runs).toEqual([]);
    const [response] = await Promise.all([
      page.waitForResponse(reply => isPost(reply.request(), '/runs')),
      launch.getByRole('button', { name: 'Run', exact: true }).click(),
    ]);
    expect(response.ok()).toBe(true);
    expect(response.request().postDataJSON()).toMatchObject({ previewDigest: reviewed.previewDigest, source: { published } });
    const { run }: WorkflowRunResponse = await response.json();
    expect(run.origin).toEqual({ kind: 'manual' });
    await expect(runSurface(page, `workflow-run:${run.runId}`).locator('[data-workflow-run-status]'))
      .toHaveAttribute('data-workflow-run-status', 'completed');
  });
}, 120_000);

test('a Run refused because its approved folder moved fetches one fresh preview and waits for a new click', async () => {
  const starts: WorkflowStartRequest[] = [];
  const previews: WorkflowPreviewRequest[] = [];
  await withChromiumFixture('workflow-start-preview-changed', async ({ page, integration, withExpectedConsoleErrors }, phase) => {
    const definition = await setup(page, integration);
    const project = integration.executionDirs.project;
    const [approved, replacement] = await Promise.all(['approved', 'replacement'].map(async (name) => {
      await mkdir(join(project, name));
      return realpath(join(project, name));
    }));
    const link = join(project, 'approved-link');
    const repointed = join(project, 'repointed-link');
    await symlink(approved, link, 'junction');
    page.on('request', (request) => {
      if (isPost(request, '/runs')) starts.push(request.postDataJSON());
      if (isPost(request, '/preview')) previews.push(request.postDataJSON());
    });
    const launch = await openSavedLaunch(page, definition.definitionId);
    const published = { definitionId: definition.definitionId, revision: definition.revision };
    const reviewed = await preview(launch, link, approved, { published });
    const previewsBefore = previews.length;
    expect((await runs(integration)).runs).toEqual([]);

    phase('repointing the approved folder without changing the launch request');
    await symlink(replacement, repointed, 'junction');
    await rename(repointed, link);
    expect(await realpath(link)).toBe(replacement);
    const refreshed = page.waitForResponse((reply) => isPost(reply.request(), '/preview'));
    const start = launch.locator('[data-workflow-start]');
    await withExpectedConsoleErrors([/Failed to load resource: the server responded with a status of 409 .*/], async () => {
      const [refused] = await Promise.all([
        page.waitForResponse((reply) => isPost(reply.request(), '/runs')),
        start.click(),
      ]);
      expect(refused.status()).toBe(409);
      expect(await refused.json()).toMatchObject({ errorCode: 'WORKFLOW_PREVIEW_CHANGED' });
      await expect(start).toBeEnabled();
    });
    const reply = await withTimeout(refreshed, 20_000, () => 'The refused Run did not fetch a fresh preview');
    expect(reply.ok(), await reply.text()).toBe(true);
    const fresh: WorkflowPreviewResponse = await reply.json();
    expect(fresh.previewDigest).not.toBe(reviewed.previewDigest);
    expect(fresh.actions).toMatchObject([{ actionId: 'declared_command', kind: 'shell', projectPath: replacement }]);
    await expect(launch.locator('[data-workflow-preview-summary]')).toBeVisible();
    await expect(start).toBeEnabled();
    await expect(launch.getByText('Review the new preview', { exact: false })).toBeVisible();
    expect(starts).toEqual([expect.objectContaining({
      previewDigest: reviewed.previewDigest, target: expect.objectContaining({ projectPath: link }),
    })]);
    expect(previews.slice(previewsBefore)).toEqual([previews[previewsBefore - 1]]);
    expect((await runs(integration)).runs).toEqual([]);

    phase('clicking Run again on the fresh preview');
    const [accepted] = await Promise.all([
      page.waitForResponse((reply) => isPost(reply.request(), '/runs')),
      start.click(),
    ]);
    expect(accepted.ok(), await accepted.text()).toBe(true);
    expect(accepted.request().postDataJSON()).toMatchObject({ previewDigest: fresh.previewDigest, confirmBypass: false });
    const { run }: WorkflowRunResponse = await accepted.json();
    expect(starts).toHaveLength(2);
    expect(previews).toHaveLength(previewsBefore + 1);
    await expect(launch).toHaveCount(0);
    expect((await runs(integration)).runs.map((entry) => entry.runId)).toEqual([run.runId]);
    const detail = await waitForRunDetail(integration, run.runId, (value) => value.run.status !== 'running');
    expect(detail).toMatchObject({
      run: { status: 'completed', published }, launchTarget: { projectPath: link }, result: RESULT,
    });
    await expect(runSurface(page, `workflow-run:${run.runId}`).locator('[data-workflow-run-status]'))
      .toHaveAttribute('data-workflow-run-status', 'completed');
  });
}, 180_000);

test('saved Start replays the original request after its committed reply is lost, the folder spelling changes and the head advances', async () => {
  const attempts: WorkflowStartRequest[] = [];
  let first: ForwardedStart | undefined;
  let retry: { request: WorkflowStartRequest; status: number } | undefined;
  await withChromiumFixture('workflow-start-retry', async ({ page, integration, withExpectedConsoleErrors }, phase) => {
    const definition = await setup(page, integration);
    const pinnedSource: WorkflowLaunchSource = { published: { definitionId: definition.definitionId, revision: 1 } };
    const canonical = await realpath(integration.executionDirs.project);
    const equivalent = canonical + sep;
    expect(await realpath(equivalent)).toBe(canonical);
    const launch = await openSavedLaunch(page, definition.definitionId);
    const originalPreview = await preview(launch, canonical, canonical, pinnedSource);
    expect(originalPreview.bundleDigest).toBe(definition.bundleDigest);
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
      await expect(launch.locator('[data-workflow-start]')).toHaveText('Retry start');
    });
    await page.unroute(endpoint, dropAck);
    if (!first) throw new Error('No committed Start was observed');
    const runId = first.response.run.runId;
    expect(first.request).toMatchObject({
      requestId: expect.any(String), previewDigest: originalPreview.previewDigest,
      source: pinnedSource,
      target: { projectPath: canonical },
    });
    const before = await waitForRunDetail(integration, runId, detail => detail.run.status !== 'running');
    expect(before).toMatchObject({ run: { runId, status: 'completed', published: pinnedSource.published }, result: RESULT });
    expect((await runs(integration)).runs.map(run => run.runId)).toEqual([runId]);

    phase('advancing the saved workflow head while the start receipt remains pending');
    const newerSource = SOURCE.replace(RESULT, 'newer save completion');
    const newer = await integration.client.post<WorkflowDefinition>(`${BASE}/definitions/publish`, {
      requestId: crypto.randomUUID(), definitionId: definition.definitionId,
      expectedRevision: definition.revision, name: NAME,
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': newerSource } },
    } satisfies WorkflowPublishRequest);
    expect(newer.revision).toBe(2);
    expect(newer.bundleDigest).not.toBe(definition.bundleDigest);

    phase('reopening the exact pinned earlier save after reload and repeating preview with the equivalent folder');
    await page.reload();
    await dismissWorkflowSetup(page);
    const reopened = await openSavedLaunch(page, definition.definitionId, true);
    await expect(reopened.locator('[data-workflow-start-uncertain]')).toBeVisible();
    const alternatePreview = await preview(reopened, equivalent, canonical, pinnedSource);
    expect(alternatePreview.previewDigest).toBe(originalPreview.previewDigest);
    expect(alternatePreview.bundleDigest).toBe(definition.bundleDigest);
    await expect(reopened.getByRole('textbox', { name: 'Project Path', exact: true })).toHaveValue(equivalent);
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
    expect(retry.request, 'recovery must resend the original body despite the new folder spelling and newer save').toEqual(first.request);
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
    const head = await integration.client.get<WorkflowDefinitionResponse>(
      `${BASE}/definitions/detail?id=${definition.definitionId}`);
    expect(head.definition).toEqual(newer);
  }, async () => ({ first, retry, attempts }));
}, 180_000);

test('saved Start sends no request when the browser cannot write its recovery receipt', async () => {
  const attempts: WorkflowStartRequest[] = [];
  const replies: number[] = [];
  await withChromiumFixture('workflow-start-receipt-refused', async ({ page, integration }, phase) => {
    const definition = await setup(page, integration);
    const launch = await openSavedLaunch(page, definition.definitionId);
    const folder = await realpath(integration.executionDirs.project);
    await preview(launch, folder, folder,
      { published: { definitionId: definition.definitionId, revision: 1 } });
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
  }, async () => ({ attempts, replies }));
}, 180_000);
