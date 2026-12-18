import { WORKFLOW_SEMANTICS } from '../../contract/workflow-types.js';
import { realpath, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { Page } from 'playwright';
import { expect } from 'playwright/test';
import { WORKFLOW_CAPTURE_PATH, type WorkflowCaptureResponse } from '../../contract/workflow-capture.js';
import type { WorkflowPreviewResponse, WorkflowRunDetail, WorkflowRunResponse, WorkflowRunsResponse } from '../../contract/workflow-types.js';
import type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import {
  LIVE_RUN_SOURCE_MARKER,
  dismissWorkflowSetup,
  editorSurface,
  expectSourceNotPainted,
  mockWorkflowAuthoring,
  mockWorkflowRun,
  openLiveRun,
  openNewWorkflow,
  openWorkflowLibrary,
  openWorkspace,
  runSurface,
  selectTab,
  sourceContent,
  sourcePoint,
  tabFor,
  typeIntoSource,
  windowIdOf,
} from './workflow-browser.js';

export const remoteWorkflowBrowserOptions = {
  executionBackend: 'remote-controller-dials',
  serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' },
  projectRoots: 'separate',
} satisfies IntegrationFixtureOptions;

export async function captureAndLaunchRemoteWorkflow(page: Page, integration: IntegrationFixture): Promise<void> {
  const { client, dirs, executionDirs, directAgents, fakeProviders } = integration;
  const { agentId, provider: { model, providerId: apiProviderId, endpointId: modelEndpointId } } = directAgents.openAi;
  const executorId = client.executorId;
  const projectPath = await realpath(executionDirs.project);
  const entry = 'browser-launch.py';
  const name = 'Synthetic remote workflow';
  const prompt = 'Write the synthetic remote workflow note.';
  const source = `write = agent(name= "write",
  prompt = ${JSON.stringify(prompt)},
  model = ${JSON.stringify(model)},
  api_provider_id = ${JSON.stringify(apiProviderId)},
  model_endpoint_id = ${JSON.stringify(modelEndpointId)},
  permission_mode = "default")
async def run(wf, inputs):
    return (await wf.run(write, {}))["text"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
  expect(executorId).not.toBe('local');
  expect(projectPath).not.toBe(await realpath(dirs.project));
  await writeFile(join(projectPath, entry), source);
  await writeFile(join(dirs.project, entry), 'async def run(wf, inputs):\n    return "synthetic"\nworkflow(name="Synthetic Local decoy", run=run)\n');

  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(integration.garcon.baseUrl);
  await dismissWorkflowSetup(page);
  const workflowRuns = '/api/v1/workflows/runs';
  const runs = () => client.get<WorkflowRunsResponse>(workflowRuns);
  const posted = (path: string) => page.waitForResponse(response =>
    response.request().method() === 'POST' && new URL(response.url()).pathname === path);

  const library = await openWorkflowLibrary(page);
  await library.locator('[data-workflow-from-files-open]').click();
  const files = page.locator('[data-workflow-from-files]');
  await files.getByRole('combobox', { name: 'Executor', exact: true }).selectOption(executorId);
  await files.getByLabel('Folder', { exact: true }).fill(projectPath);
  await files.getByLabel('Entry file', { exact: true }).fill(entry);
  const [captureReply] = await Promise.all([
    posted(WORKFLOW_CAPTURE_PATH),
    files.getByRole('button', { name: 'Create', exact: true }).click(),
  ]);
  expect(captureReply.ok(), await captureReply.text()).toBe(true);
  const captured: WorkflowCaptureResponse = await captureReply.json();
  expect(captured).toMatchObject({
    executorId,
    rootPath: projectPath,
    bundle: { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: source } },
    files: [{ path: entry, origin: 'file' }],
  });
  expect(captured.bundleDigest).toMatch(/^sha256:[0-9a-f]{64}$/);

  const draft = page.locator('[data-workflow-editor-surface]');
  await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
  await draft.locator('[data-workflow-test-draft]').click();
  const launch = page.getByRole('dialog', { name: 'Test draft as a live run' });
  await launch.getByLabel('Executor', { exact: true }).selectOption(executorId);
  await launch.getByLabel('Folder', { exact: true }).fill(projectPath);
  await launch.getByLabel('Agent', { exact: true }).selectOption(agentId);
  await launch.getByLabel('Launch budget', { exact: true }).fill('1');
  const [previewReply] = await Promise.all([
    posted('/api/v1/workflows/preview'),
    launch.locator('[data-workflow-preview]').click(),
  ]);
  expect(previewReply.ok(), await previewReply.text()).toBe(true);
  const preview: WorkflowPreviewResponse = await previewReply.json();
  expect(preview.diagnostics.filter(diagnostic => diagnostic.severity === 'error')).toEqual([]);
  expect(preview.bundleDigest).toBe(captured.bundleDigest);
  const resolved = { executorId, projectPath, agentId, model, apiProviderId, modelEndpointId, permissionMode: 'default' };
  expect(preview.actions).toMatchObject([{ actionId: 'write', kind: 'agent', ...resolved }]);
  await expect(launch.locator('[data-workflow-preview-summary]')).toContainText(captured.bundleDigest);
  expect((await runs()).runs).toEqual([]);
  expect((await client.listChats()).sessions).toEqual([]);
  expect(fakeProviders.openAi.requests()).toHaveLength(0);

  const [startReply] = await Promise.all([
    posted(workflowRuns),
    launch.locator('[data-workflow-start]').click(),
  ]);
  expect(startReply.ok(), await startReply.text()).toBe(true);
  const { run }: WorkflowRunResponse = await startReply.json();
  await expect(runSurface(page, `workflow-run:${run.runId}`).locator('[data-workflow-run-status]'))
    .toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
  const detail = await client.get<WorkflowRunDetail>(`${workflowRuns}/detail?runId=${encodeURIComponent(run.runId)}`);
  expect(detail.run).toMatchObject({ name, status: 'completed', isDraftTest: true, bundleDigest: captured.bundleDigest });
  expect(detail.trace).toMatchObject([{ actionId: 'write', kind: 'agent', attempts: [{ status: 'completed' }] }]);
  const chatId = detail.trace[0]?.attempts[0]?.chatId;
  if (!chatId) throw new Error('The completed workflow attempt did not record a chat.');
  expect((await client.getChatSnapshot(chatId, 0)).chat).toMatchObject(resolved);
  const requests = fakeProviders.openAi.requests();
  expect(requests).toMatchObject([{ body: { model }, lastUserText: expect.stringContaining(prompt) }]);
  expect(detail.result).toBe(`echo:${requests[0]?.lastUserText}`);
  expect((await runs()).runs.map(({ runId }) => runId)).toEqual([run.runId]);
}

async function waitForStoredText(page: Page, text: string): Promise<void> {
  await expect.poll(() => page.evaluate((needle) => Object.keys(localStorage)
    .some((key) => (localStorage.getItem(key) ?? '').includes(needle)), text),
  { message: `"${text}" is stored in the browser` }).toBe(true);
}

async function moveActiveTab(page: Page, windowId: string, action: string): Promise<void> {
  await page.locator(`[data-workspace-window-menu-trigger="${windowId}"]`).click();
  await page.locator(`[data-workspace-window-menu="${windowId}"] [data-workspace-window-tab-action="${action}"]`).click();
}

async function toggleFullscreen(page: Page, windowId: string, label: 'Fullscreen' | 'Exit fullscreen'): Promise<void> {
  const control = page.locator(`[data-workspace-window-fullscreen="${windowId}"]`);
  await control.click();
  await expect(control).toHaveAttribute('aria-label', label === 'Fullscreen' ? 'Exit fullscreen' : 'Fullscreen');
}

export async function reloadRestoresVisibleSources(page: Page, integration: IntegrationFixture): Promise<void> {
  await mockWorkflowAuthoring(page);
  await mockWorkflowRun(page);
  const chatSurface = await openWorkspace(page, integration, 1600);
  const draftId = await openNewWorkflow(page);
  const draft = editorSurface(page, draftId);
  const chatWindow = await windowIdOf(page, draftId);
  await moveActiveTab(page, chatWindow, 'move-new-right');
  await expect.poll(() => windowIdOf(page, draftId)).not.toBe(chatWindow);
  const workflowWindow = await windowIdOf(page, draftId);
  await selectTab(page, chatSurface);
  await expect(sourceContent(draft)).toBeVisible();
  await typeIntoSource(page, draft, '\n# synthetic reload marker');
  await waitForStoredText(page, 'synthetic reload marker');
  await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

  const runId = await openLiveRun(page);
  expect(await windowIdOf(page, runId)).toBe(workflowWindow);
  const run = runSurface(page, runId);
  await run.getByRole('tablist', { name: 'Workflow views' }).getByRole('tab', { name: 'Pinned source', exact: true }).click();
  await expect(sourceContent(run)).toContainText(LIVE_RUN_SOURCE_MARKER);

  await page.reload();
  await expect(tabFor(page, chatSurface)).toHaveAttribute('aria-selected', 'true');
  expect(await windowIdOf(page, runId)).toBe(workflowWindow);
  await expect(tabFor(page, runId)).toHaveAttribute('aria-selected', 'true');
  await expect(sourceContent(run)).toBeVisible();
  await expect(sourceContent(run)).toContainText(LIVE_RUN_SOURCE_MARKER);
  await expect(run.getByRole('tab', { name: 'Pinned source', exact: true })).toHaveAttribute('aria-selected', 'true');

  await selectTab(page, draftId);
  await expect(sourceContent(draft)).toBeVisible();
  await expect(sourceContent(draft)).toContainText('synthetic reload marker');
  await typeIntoSource(page, draft, '\n# typed after the first reload');
  await waitForStoredText(page, 'typed after the first reload');
  await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

  await page.reload();
  expect(await windowIdOf(page, draftId)).toBe(workflowWindow);
  await expect(tabFor(page, draftId)).toHaveAttribute('aria-selected', 'true');
  await expect(sourceContent(draft)).toBeVisible();
  await expect(sourceContent(draft)).toContainText('typed after the first reload');
  await typeIntoSource(page, draft, '\n# typed after the second reload');
  await selectTab(page, runId);
  await expect(sourceContent(run)).toContainText(LIVE_RUN_SOURCE_MARKER);
}

export async function fullscreenDetachesAndRestoresSource(page: Page, integration: IntegrationFixture): Promise<void> {
  await mockWorkflowAuthoring(page);
  const chatSurface = await openWorkspace(page, integration, 1600);
  const draftId = await openNewWorkflow(page);
  const draft = editorSurface(page, draftId);
  const chatWindow = await windowIdOf(page, draftId);
  await moveActiveTab(page, chatWindow, 'move-new-right');
  await expect.poll(() => windowIdOf(page, draftId)).not.toBe(chatWindow);
  const draftWindow = await windowIdOf(page, draftId);
  await selectTab(page, chatSurface);
  await expect(tabFor(page, chatSurface)).toHaveAttribute('aria-selected', 'true');
  await expect(sourceContent(draft)).toBeVisible();
  await typeIntoSource(page, draft, '\n# before another pane is fullscreen');
  const point = await sourcePoint(draft);

  await toggleFullscreen(page, chatWindow, 'Fullscreen');
  await expectSourceNotPainted(page, draftId, point);
  await page.keyboard.type('stray');
  await toggleFullscreen(page, chatWindow, 'Exit fullscreen');
  await expect(sourceContent(draft)).toBeVisible();
  await expect(sourceContent(draft)).toContainText('before another pane is fullscreen');
  await expect(sourceContent(draft)).not.toContainText('stray');
  await typeIntoSource(page, draft, '\n# after the other pane exits fullscreen');

  await toggleFullscreen(page, draftWindow, 'Fullscreen');
  await expect(sourceContent(draft)).toBeVisible();
  await typeIntoSource(page, draft, '\n# inside its own fullscreen');
  await toggleFullscreen(page, draftWindow, 'Exit fullscreen');
  await expect(sourceContent(draft)).toBeVisible();

  const coverId = await openNewWorkflow(page);
  expect(await windowIdOf(page, coverId)).toBe(draftWindow);
  await expectSourceNotPainted(page, draftId, point);
  await selectTab(page, draftId);
  for (const marker of ['before another pane is fullscreen', 'after the other pane exits fullscreen', 'inside its own fullscreen']) {
    await expect(sourceContent(draft)).toContainText(marker);
  }
  await typeIntoSource(page, draft, '\n# after returning to the tab');
}
