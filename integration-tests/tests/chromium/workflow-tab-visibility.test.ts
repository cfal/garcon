import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect } from 'playwright/test';
import type {
  WorkflowBundle, WorkflowDefinition, WorkflowPreviewRequest, WorkflowRunDetail,
  WorkflowValidateRequest, WorkflowValidateResponse,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { fullscreenDetachesAndRestoresSource, reloadRestoresVisibleSources } from '../../support/workflow-browser-scenarios.js';
import { singleFileWorkflowBundle, startWorkflowWithoutBypass } from '../../support/workflow-runs.js';
import {
  LIVE_RUN_ID,
  REVIEW_LOOP_NODES,
  chatComposer,
  closeDraft,
  contentShot,
  editorSurface,
  expectGraphNotPainted,
  expectServedWebBuild,
  expectTabStopsOutside,
  hitsOutsideGraph,
  mockWorkflowAuthoring,
  mockWorkflowRun,
  openLiveRunById,
  openNewWorkflow,
  openWorkflowLibrary,
  openWorkspace,
  panGraph,
  paintedGraph,
  pixelDifference,
  regionWithin,
  runSimulation,
  runSurface,
  selectTab,
  selectedNode,
  showSimulationPane,
  surfaceIds,
  tabFor,
  windowIdOf,
} from '../../support/workflow-browser.js';

const ARTIFACTS = join(import.meta.dir, '..', '..', 'artifacts', 'chromium', 'workflow-tab-visibility');

async function saveArtifact(name: string, image: Buffer): Promise<void> {
  await mkdir(ARTIFACTS, { recursive: true });
  await writeFile(join(ARTIFACTS, `${name}.png`), image);
}

test('a new workflow draft mounts its source editor on first open', async () => {
  await withChromiumFixture('workflow-editor-first-open', async ({ page, integration, assertNoBrowserErrors }) => {
    await expectServedWebBuild(integration.garcon.baseUrl);
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration);
    const draftId = await openNewWorkflow(page);
    await expect(editorSurface(page, draftId).locator('[data-workflow-source-editor] .cm-content')).toBeVisible({ timeout: 10_000 });
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 120_000);

test('More actions opens the Workflows Library with its actions and catalog without a sidebar footer', async () => {
  await withChromiumFixture('workflow-library-entry', async ({ page, integration, assertNoBrowserErrors }) => {
    const definition = await integration.client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic library entry',
      bundle: singleFileWorkflowBundle('async def run(wf, inputs):\n    return "synthetic"\nworkflow(name="Synthetic library entry", run=run)\n'),
    });
    await mockWorkflowRun(page);
    await openWorkspace(page, integration);
    await expect(page.locator('[data-workflow-sidebar]')).toHaveCount(0);
    await expect(page.locator('[data-workflow-new], [data-workflow-from-files-open], [data-workflow-import], [data-workflow-run-link], [data-workflow-library-open]')).toHaveCount(0);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await expect(page.getByRole('menuitem', { name: 'Workflows', exact: true })).toBeVisible();
    await page.getByRole('menuitem', { name: 'Workflows', exact: true }).click();
    const library = page.locator('[data-workflow-library]').filter({ visible: true });
    await expect(library).toBeVisible();
    await expect(library.getByRole('button', { name: 'New', exact: true })).toBeVisible();
    await expect(library.getByRole('button', { name: 'From files', exact: true })).toBeVisible();
    await expect(library.getByRole('button', { name: 'Import', exact: true })).toBeVisible();
    await expect(library.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();
    await expect(library.locator(`[data-workflow-library-run="${LIVE_RUN_ID}"]`)).toBeVisible();
    await expect(page.locator('[data-workflow-sidebar]')).toHaveCount(0);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 120_000);

test('[fixture trace] a replaced simulation tab stops painting its graph and returns with its camera and selection', async () => {
  await withChromiumFixture('workflow-tab-visibility-simulation', async ({ page, integration, assertNoBrowserErrors }) => {
    await mockWorkflowAuthoring(page);
    const chatSurface = await openWorkspace(page, integration);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    await showSimulationPane(graphSurface);
    await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    await panGraph(page, graphSurface, 40, -30);
    await graphSurface.locator('[data-workflow-node="op-fix-1"]').click();
    await expect(graphSurface.locator('[data-workflow-inspector]')).toContainText('fix #1');
    const before = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(await selectedNode(graphSurface)).toBe('op-fix-1');
    const windowId = await windowIdOf(page, graphId);
    const graphRegion = await regionWithin(page, graphSurface.locator('[data-workflow-graph]'), windowId);
    const withGraph = await contentShot(page, windowId);

    await tabFor(page, chatSurface).click();
    await expect(tabFor(page, graphId)).toHaveAttribute('aria-selected', 'false');
    await expectGraphNotPainted(page, before, graphSurface);
    expect(await hitsOutsideGraph(page, Object.values(before.nodes), graphId)).toBe(true);
    const composer = chatComposer(page);
    await composer.click();
    await page.keyboard.type('Synthetic replacement input');
    await expect(composer).toHaveValue('Synthetic replacement input');
    await expectTabStopsOutside(page, `[data-workspace-surface-id="${graphId}"], [data-workflow-editor-surface="${graphId}"]`, composer);

    await selectTab(page, graphId);
    const returned = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(returned.transform).toBe(before.transform);
    expect(await selectedNode(graphSurface)).toBe('op-fix-1');
    await expect(page.locator('[data-workflow-graph] .svelte-flow')).toHaveCount(1);

    for (let round = 0; round < 4; round += 1) {
      await tabFor(page, chatSurface).click();
      await tabFor(page, graphId).click();
    }
    const rapid = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(rapid.transform).toBe(before.transform);
    expect(await selectedNode(graphSurface)).toBe('op-fix-1');
    await expect(page.locator('[data-workflow-graph] .svelte-flow')).toHaveCount(1);

    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, before, graphSurface);
    const withHiddenGraph = await contentShot(page, windowId);
    await closeDraft(page, graphId);
    await expect(tabFor(page, chatSurface)).toHaveAttribute('aria-selected', 'true');
    const withoutGraph = await contentShot(page, windowId);
    await saveArtifact('simulation-visible', withGraph);
    await saveArtifact('replacement-with-hidden-graph', withHiddenGraph);
    await saveArtifact('replacement-after-graph-closed', withoutGraph);
    expect(await pixelDifference(page, withGraph, withHiddenGraph, graphRegion)).toBeGreaterThan(500);
    expect(await pixelDifference(page, withHiddenGraph, withoutGraph)).toBe(0);
    await expect(composer).toHaveValue('Synthetic replacement input');
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('[fixture trace] graph visibility follows each split pane, not global focus, through move and close', async () => {
  await withChromiumFixture('workflow-tab-visibility-panes', async ({ page, integration, assertNoBrowserErrors }) => {
    await mockWorkflowAuthoring(page);
    const chatSurface = await openWorkspace(page, integration, 1600);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    const chatWindow = await windowIdOf(page, graphId);
    await page.locator(`[data-workspace-window-menu-trigger="${chatWindow}"]`).click();
    await page.locator(`[data-workspace-window-menu="${chatWindow}"] [data-workspace-window-tab-action="move-new-right"]`).click();
    await expect.poll(() => windowIdOf(page, graphId)).not.toBe(chatWindow);
    const graphWindow = await windowIdOf(page, graphId);
    await selectTab(page, chatSurface);
    await expect(tabFor(page, chatSurface)).toHaveAttribute('aria-selected', 'true');
    await showSimulationPane(graphSurface);
    await graphSurface.getByRole('button', { name: 'Fit graph', exact: true }).click();
    const fitted = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    const [firstId, firstPoint] = Object.entries(fitted.nodes)[0]!;
    await page.mouse.click(firstPoint.x, firstPoint.y);
    await expect.poll(() => selectedNode(graphSurface)).toBe(firstId);
    const split = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);

    const composer = chatComposer(page);
    await composer.click();
    await page.keyboard.type('Focus in the other pane');
    await expect(composer).toHaveValue('Focus in the other pane');
    const unfocused = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(unfocused.transform).toBe(split.transform);
    const [nodeId, point] = Object.entries(unfocused.nodes).find(([id]) => id !== firstId)!;
    await page.mouse.click(point.x, point.y);
    await expect.poll(() => selectedNode(graphSurface)).toBe(nodeId);

    await page.locator(`[data-workspace-window-fullscreen="${chatWindow}"]`).click();
    await expect(page.locator(`[data-workspace-window-fullscreen="${chatWindow}"]`)).toHaveAttribute('aria-label', 'Exit fullscreen');
    await expectGraphNotPainted(page, unfocused, graphSurface);
    expect(await hitsOutsideGraph(page, Object.values(unfocused.nodes), graphId)).toBe(true);
    await page.locator(`[data-workspace-window-fullscreen="${chatWindow}"]`).click();
    const restored = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(restored.transform).toBe(unfocused.transform);
    expect(await selectedNode(graphSurface)).toBe(nodeId);

    await graphSurface.locator('[data-workflow-simulation-status]').click();
    const coverId = await openNewWorkflow(page);
    expect(await windowIdOf(page, coverId)).toBe(graphWindow);
    await expectGraphNotPainted(page, unfocused, graphSurface);
    expect(await hitsOutsideGraph(page, Object.values(unfocused.nodes), graphId)).toBe(true);
    await composer.click();
    await page.keyboard.type(' while hidden');
    await expect(composer).toHaveValue('Focus in the other pane while hidden');

    await selectTab(page, graphId);
    await page.locator(`[data-workspace-window-menu-trigger="${graphWindow}"]`).click();
    await page.locator(`[data-workspace-window-menu="${graphWindow}"] [data-workspace-window-tab-action="move-new-bottom"]`).click();
    await expect.poll(() => windowIdOf(page, graphId)).not.toBe(graphWindow);
    await showSimulationPane(graphSurface);
    await graphSurface.getByRole('button', { name: 'Fit graph', exact: true }).click();
    const moved = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(await selectedNode(graphSurface)).toBe(nodeId);
    await expect(page.locator('[data-workflow-graph] .svelte-flow')).toHaveCount(1);

    await closeDraft(page, graphId);
    await expect(page.locator('[data-workflow-node]')).toHaveCount(0);
    await expect(page.locator('[data-workflow-graph]')).toHaveCount(0);
    await expect(page.locator('[data-workflow-inspector]')).toHaveCount(0);
    expect(await page.evaluate((points) => points.some(({ x, y }) =>
      Boolean(document.elementFromPoint(x, y)?.closest('[data-workflow-graph], [data-workflow-node]'))),
    Object.values(moved.nodes))).toBe(false);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('[fixture trace] narrow, mobile and fullscreen presentations hide the graph pane without losing its view', async () => {
  await withChromiumFixture('workflow-tab-visibility-narrow', async ({ page, integration, assertNoBrowserErrors }) => {
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    await showSimulationPane(graphSurface);
    await graphSurface.locator('[data-workflow-node="op-fix-2"]').click();
    const windowId = await windowIdOf(page, graphId);

    await page.locator(`[data-workspace-window-fullscreen="${windowId}"]`).click();
    await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    await page.locator(`[data-workspace-window-fullscreen="${windowId}"]`).click();
    await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    expect(await selectedNode(graphSurface)).toBe('op-fix-2');

    for (const viewport of [{ width: 820, height: 900 }, { width: 390, height: 844 }]) {
      await page.setViewportSize(viewport);
      const panes = graphSurface.getByRole('tablist', { name: 'Workflow views' });
      await expect(panes).toBeVisible();
      await panes.getByRole('tab', { name: 'Simulation', exact: true }).click();
      await graphSurface.getByRole('button', { name: 'Fit graph', exact: true }).click();
      const shown = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
      expect(await selectedNode(graphSurface)).toBe('op-fix-2');
      await panes.getByRole('tab', { name: 'Source', exact: true }).click();
      await expectGraphNotPainted(page, shown, graphSurface);
      expect(await hitsOutsideGraph(page, Object.values(shown.nodes), '')).toBe(true);
      await panes.getByRole('tab', { name: 'Simulation', exact: true }).click();
      const back = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
      expect(back.transform).toBe(shown.transform);
      expect(await selectedNode(graphSurface)).toBe('op-fix-2');
    }
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('[fixture run] a live run graph hides with its tab while simulation exposes no live controls', async () => {
  await withChromiumFixture('workflow-tab-visibility-live', async ({ page, integration, assertNoBrowserErrors }) => {
    await mockWorkflowAuthoring(page);
    await mockWorkflowRun(page);
    const chatSurface = await openWorkspace(page, integration);
    const simulationId = await openNewWorkflow(page);
    const simulation = editorSurface(page, simulationId);
    await runSimulation(simulation);
    await showSimulationPane(simulation);
    await simulation.locator('[data-workflow-node="op-write"]').click();
    await expect(simulation.locator('[data-workflow-inspector]')).toContainText('write #1');
    await expect(simulation.locator('[data-workflow-stop], [data-workflow-live-actions], [data-workflow-run-status]')).toHaveCount(0);
    await expect(simulation.getByRole('button', { name: 'Open chat', exact: true })).toHaveCount(0);

    await expect(page.locator('[data-workflow-sidebar]')).toHaveCount(0);
    const runId = await openLiveRunById(page, LIVE_RUN_ID);
    const run = runSurface(page, runId);
    await expect(run.locator('[data-workflow-run-status="awaiting-decision"]')).toBeVisible();
    await expect(run.locator('[data-workflow-stop]')).toBeVisible();
    await run.locator('[data-workflow-node="op-fix-1"]').click();
    await expect(run.getByRole('button', { name: 'Open chat', exact: true })).toBeVisible();
    const initial = await paintedGraph(page, run, REVIEW_LOOP_NODES);
    await panGraph(page, run, -40, 25);
    const before = await paintedGraph(page, run, REVIEW_LOOP_NODES);
    expect(before.transform).not.toBe(initial.transform);
    const windowId = await windowIdOf(page, runId);

    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, before, run);
    await expect(run.locator('[data-workflow-stop]')).toBeHidden();
    expect(await hitsOutsideGraph(page, Object.values(before.nodes), runId)).toBe(true);

    await selectTab(page, runId);
    const returned = await paintedGraph(page, run, REVIEW_LOOP_NODES);
    expect(returned.transform).toBe(before.transform);
    expect(await selectedNode(run)).toBe('op-fix-1');
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('[fixture trace] a simulation reply that lands while its tab is hidden paints nothing until the tab returns', async () => {
  await withChromiumFixture('workflow-tab-visibility-late-reply', async ({ page, integration, assertNoBrowserErrors }) => {
    const authoring = await mockWorkflowAuthoring(page);
    const chatSurface = await openWorkspace(page, integration);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    const first = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    const release = authoring.holdNextSimulation();
    await graphSurface.locator('[data-workflow-simulate]').click();
    await expect.poll(() => authoring.simulations()).toBe(2);
    await expect(graphSurface.locator('[data-workflow-simulation-status]')).toContainText('Simulating');
    const windowId = await windowIdOf(page, graphId);
    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, first, graphSurface);
    const beforeReply = await contentShot(page, windowId);
    const replied = page.waitForResponse('**/api/v1/workflows/simulate');
    release();
    await replied;
    await page.waitForTimeout(500);
    await expect(page.locator('[data-workflow-node]')).toHaveCount(0);
    const afterReply = await contentShot(page, windowId);
    expect(await pixelDifference(page, beforeReply, afterReply)).toBe(0);
    await selectTab(page, graphId);
    await expect(graphSurface.locator('[data-workflow-simulation-status]')).toContainText('Complete');
    await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('the real validate and simulate routes paint the starter trace and hide it with its tab', async () => {
  await withChromiumFixture('workflow-tab-visibility-real-authoring', async ({ page, integration, assertNoBrowserErrors }) => {
    const simulated: number[] = [];
    page.on('response', (response) => {
      if (response.url().endsWith('/api/v1/workflows/simulate')) simulated.push(response.status());
    });
    const chatSurface = await openWorkspace(page, integration);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    await showSimulationPane(graphSurface);
    expect(simulated).toEqual([200]);
    const nodeIds = await graphSurface.locator('[data-workflow-node]').evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-workflow-node')!));
    expect(nodeIds.length).toBeGreaterThanOrEqual(3);
    await graphSurface.locator(`[data-workflow-node="${nodeIds[1]}"]`).click();
    const before = await paintedGraph(page, graphSurface, nodeIds);
    const windowId = await windowIdOf(page, graphId);
    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, before, graphSurface);
    await selectTab(page, graphId);
    const returned = await paintedGraph(page, graphSurface, nodeIds);
    expect(returned.transform).toBe(before.transform);
    expect(await selectedNode(graphSurface)).toBe(nodeIds[1]!);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('[fixture run] a real reload restores the active editor and run with visible, editable sources', async () => {
  await withChromiumFixture('workflow-reload-sources', async ({ page, integration, assertNoBrowserErrors }) => {
    await reloadRestoresVisibleSources(page, integration);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('[fixture trace] another pane going fullscreen detaches a workflow source editor and restores it intact', async () => {
  await withChromiumFixture('workflow-fullscreen-sources', async ({ page, integration, assertNoBrowserErrors }) => {
    await fullscreenDetachesAndRestoresSource(page, integration);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

const CHOICE_SOURCE = `check = user_decision(name= "choose", prompt = "Continue?", choices = [ { "id": "yes" }, { "id": "no" } ])
async def run(wf, inputs):
    return (await wf.ask(check, {}))["choice"]
workflow(name="Synthetic live choice", run=run)
`;

test('the real workflow service shows a waiting live decision that hides with its tab and completes from the UI', async () => {
  await withChromiumFixture('workflow-live-decision-real', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatSurface = await openWorkspace(page, integration);
    const base = '/api/v1/workflows';
    const definitionId = crypto.randomUUID();
    const bundle = singleFileWorkflowBundle(CHOICE_SOURCE);
    const published = await integration.client.post<WorkflowDefinition>(`${base}/definitions/publish`, {
      requestId: crypto.randomUUID(), definitionId, name: 'Synthetic live choice', bundle,
    });
    const intent: WorkflowPreviewRequest = {
      source: { published: { definitionId, revision: published.revision } }, inputs: {}, budget: { maxLaunches: 2 },
      target: { executorId: integration.client.executorId, projectPath: integration.executionDirs.project, agentId: 'shell' },
    };
    const started = await startWorkflowWithoutBypass(integration.client, intent);
    const detail = (runId: string) => integration.client.get<WorkflowRunDetail>(`${base}/runs/detail?runId=${encodeURIComponent(runId)}`);
    await expect.poll(async () => (await detail(started.runId)).pending.length, { timeout: 30_000 }).toBe(1);
    const [pending] = (await detail(started.runId)).pending;

    const runId = await openLiveRunById(page, started.runId);
    const run = runSurface(page, runId);
    await expect(run.getByText('Live run', { exact: true })).toBeVisible();
    await expect(run.locator('[data-workflow-run-status="awaiting-decision"]')).toBeVisible();
    await run.locator(`[data-workflow-node="${pending!.operationId}"]`).click();
    const decision = run.locator(`[data-workflow-live-actions="${pending!.operationId}"]`);
    await expect(decision.getByRole('radio', { name: 'yes' })).toBeVisible();
    const before = await paintedGraph(page, run, [pending!.operationId], 1);

    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, before, run);
    expect(await hitsOutsideGraph(page, Object.values(before.nodes), runId)).toBe(true);
    await selectTab(page, runId);
    const returned = await paintedGraph(page, run, [pending!.operationId], 1);
    expect(returned.transform).toBe(before.transform);
    expect(await selectedNode(run)).toBe(pending!.operationId);
    await expect(decision.getByRole('radio', { name: 'yes' })).toBeVisible();

    await decision.getByRole('radio', { name: 'yes' }).check();
    await decision.getByRole('button', { name: 'Record decision', exact: true }).click();
    await expect.poll(async () => {
      const settled = await detail(started.runId);
      return { status: settled.run.status, result: settled.result, pending: settled.pending.length };
    }, { timeout: 30_000 }).toEqual({ status: 'completed', result: 'yes', pending: 0 });
    await expect(run.locator('[data-workflow-run-status="completed"]')).toBeVisible({ timeout: 15_000 });
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

const IMPORTED_SOURCE = {
  entry: 'flows/main.py', semanticsVersion: WORKFLOW_SEMANTICS,
  files: {
    'flows/main.py': 'check = user_decision(name= "choose", prompt = "Continue?", choices = [ { "id": "yes" } ])\nasync def run(wf, inputs):\n    return (await wf.ask(check, {}))["choice"]\nworkflow(name="Imported synthetic", run=run)\n',
    'flows/lib/helper.py': '﻿# synthetic helper\r\ngreeting = "café \u{1F600}"\r\n',
    'flows/prompts/draft.md': 'Line with "quotes", a tab\tand \\ backslashes.\n',
  },
};

test('workflow source import and export round-trip exact bytes into a new local draft without side effects', async () => {
  await withChromiumFixture('workflow-source-import-export', async ({ page, integration, assertNoBrowserErrors }) => {
    await openWorkspace(page, integration);
    const workflowRequests: string[] = [];
    let captureWorkflowRequests = false;
    page.on('request', (request) => {
      if (!captureWorkflowRequests) return;
      const url = new URL(request.url());
      if (url.pathname.startsWith('/api/v1/workflows')) workflowRequests.push(`${request.method()} ${url.pathname}`);
    });
    const chatsBefore = (await integration.client.listChats()).sessions.length;
    const openImportLibrary = async () => {
      captureWorkflowRequests = false;
      const library = await openWorkflowLibrary(page);
      await expect(library.locator('[data-workflow-library-refresh]')).toBeEnabled();
      captureWorkflowRequests = true;
      return library;
    };
    const importText = async (name: string, text: string) => {
      const library = await openImportLibrary();
      await library.locator('[data-workflow-import-input]').setInputFiles({
        name, mimeType: 'application/json', buffer: Buffer.from(text, 'utf8'),
      });
    };

    const editorsBefore = await page.locator('[data-workflow-editor-surface]').count();
    for (const [name, text, message] of [
      ['not-json.json', '{', 'it is not valid JSON'],
      [
        'extra.json',
        JSON.stringify({ ...IMPORTED_SOURCE, inputs: { topic: 'secret' } }),
        'it must be a JSON object with a .py entry, files, and the supported semanticsVersion',
      ],
      ['traversal.json', JSON.stringify({ entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': '', '../escape.py': '' } }), '../escape.py is not a normalized relative path'],
      ['oversize.json', JSON.stringify({ entry: 'a.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'a.py': 'x'.repeat(600_000), 'b.py': 'y'.repeat(600_000) } }), 'exceed'],
    ] as const) {
      await importText(name, text);
      await expect(page.getByText(message, { exact: false })).toBeVisible();
    }
    await expect(page.locator('[data-workflow-editor-surface]')).toHaveCount(editorsBefore);

    await importText('synthetic.workflow.json', JSON.stringify(IMPORTED_SOURCE));
    await expect(page.locator('[data-workflow-editor-surface]')).toHaveCount(editorsBefore + 1);
    const imported = page.locator('[data-workflow-editor-surface]').last();
    await expect(imported.locator('[data-workflow-source-editor] .cm-content')).toContainText('Imported synthetic');
    const exportButton = imported.locator('[data-workflow-export]');
    await expect(exportButton).toBeEnabled();
    const [download] = await Promise.all([page.waitForEvent('download'), exportButton.click()]);
    const exported = await Bun.file((await download.path())!).text();
    expect(JSON.parse(exported)).toEqual(IMPORTED_SOURCE);
    for (const [path, content] of Object.entries(IMPORTED_SOURCE.files)) {
      expect(Buffer.from(JSON.parse(exported).files[path], 'utf8').equals(Buffer.from(content, 'utf8'))).toBe(true);
    }

    const firstId = await imported.getAttribute('data-workflow-editor-surface');
    await importText('again.workflow.json', exported);
    await expect.poll(async () => (await surfaceIds(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface'))
      .some((id) => id !== firstId)).toBe(true);
    await expect(tabFor(page, firstId!)).toHaveAttribute('aria-selected', 'false');
    const againId = (await surfaceIds(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface')).find((id) => id !== firstId)!;
    const again = editorSurface(page, againId);
    await expect(again.locator('[data-workflow-source-editor] .cm-content')).toContainText('Imported synthetic');
    const [second] = await Promise.all([page.waitForEvent('download'), again.locator('[data-workflow-export]').click()]);
    expect(await Bun.file((await second.path())!).text()).toBe(exported);

    expect(workflowRequests.filter((request) => request !== 'POST /api/v1/workflows/validate')).toEqual([]);
    expect((await integration.client.listChats()).sessions.length).toBe(chatsBefore);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

const CRLF_SOURCE = {
  entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
  files: {
    'main.py': 'check = user_decision(name= "choose", prompt = "Continue?", choices = [ { "id": "yes" } ])\r\nasync def run(wf, inputs):\r\n    return (await wf.ask(check, {}))["choice"]\r\nworkflow(name="Synthetic CRLF", run=run)\r\n',
    'lib/helper.py': '﻿# synthetic helper\r\ngreeting = "test"\r\n',
  },
};

test('an imported CRLF entry keeps its exact bytes for validation and export until it is edited', async () => {
  await withChromiumFixture('workflow-source-crlf-entry', async ({ page, integration, assertNoBrowserErrors }) => {
    await openWorkspace(page, integration);
    const library = await openWorkflowLibrary(page);
    const expected = await integration.client.post<WorkflowValidateResponse>('/api/v1/workflows/validate', { draftRevision: 1, bundle: CRLF_SOURCE });
    const validations: { bundle: WorkflowBundle; digest: string }[] = [];
    page.on('response', async (response) => {
      if (!response.url().endsWith('/api/v1/workflows/validate') || response.status() !== 200) return;
      const request = response.request().postDataJSON() as WorkflowValidateRequest;
      validations.push({ bundle: request.bundle, digest: ((await response.json()) as WorkflowValidateResponse).bundleDigest });
    });
    await library.locator('[data-workflow-import-input]').setInputFiles({
      name: 'crlf.workflow.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(CRLF_SOURCE), 'utf8'),
    });
    const draft = page.locator('[data-workflow-editor-surface]').last();
    await expect(draft.locator('[data-workflow-source-editor] .cm-content')).toContainText('Synthetic CRLF');
    await expect.poll(() => validations.find((entry) => entry.digest === expected.bundleDigest) !== undefined).toBe(true);
    for (const entry of validations) expect(entry.bundle).toEqual(CRLF_SOURCE);
    const [download] = await Promise.all([page.waitForEvent('download'), draft.locator('[data-workflow-export]').click()]);
    expect(JSON.parse(await Bun.file((await download.path())!).text())).toEqual(CRLF_SOURCE);

    const content = draft.locator('[data-workflow-source-editor] .cm-content');
    await content.click();
    await page.keyboard.press('ControlOrMeta+End');
    await page.keyboard.type('# synthetic edit');
    await expect.poll(() => validations.some((entry) => entry.bundle.files['main.py']!.includes('# synthetic edit'))).toBe(true);
    const edited = validations.find((entry) => entry.bundle.files['main.py']!.includes('# synthetic edit'))!;
    expect(edited.digest).not.toBe(expected.bundleDigest);
    expect(edited.bundle.files['lib/helper.py']).toBe(CRLF_SOURCE.files['lib/helper.py']);
    expect(edited.bundle.files['main.py']).toBe(`${CRLF_SOURCE.files['main.py']}# synthetic edit`);
    const [after] = await Promise.all([page.waitForEvent('download'), draft.locator('[data-workflow-export]').click()]);
    expect(JSON.parse(await Bun.file((await after.path())!).text())).toEqual({
      entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
      files: { ...CRLF_SOURCE.files, 'main.py': `${CRLF_SOURCE.files['main.py']}# synthetic edit` },
    });
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);
