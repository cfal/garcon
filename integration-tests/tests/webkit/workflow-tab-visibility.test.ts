import { expect as bunExpect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { webkit, type Page } from 'playwright';
import { expect } from 'playwright/test';
import { authenticateChromiumContext } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { type IntegrationFixture, type IntegrationFixtureOptions, withIntegrationFixture } from '../../support/integration-fixture.js';
import { requireCurrentWebBuild } from '../../support/web-build-gate.js';
import {
  captureAndLaunchRemoteWorkflow,
  fullscreenDetachesAndRestoresSource,
  reloadRestoresVisibleSources,
  remoteWorkflowBrowserOptions,
} from '../../support/workflow-browser-scenarios.js';
import {
  LIVE_RUN_ID,
  REVIEW_LOOP_NODES,
  chatComposer,
  closeDraft,
  contentShot,
  editorSurface,
  expectGraphNotPainted,
  expectServedWebBuild,
  hitsOutsideGraph,
  mockWorkflowAuthoring,
  mockWorkflowRun,
  openNewWorkflow,
  openWorkspace,
  paintedGraph,
  pixelDifference,
  regionWithin,
  runSimulation,
  runSurface,
  selectTab,
  selectedNode,
  showSimulationPane,
  tabFor,
  windowIdOf,
} from '../../support/workflow-browser.js';

const ARTIFACTS = join(import.meta.dir, '..', '..', 'artifacts', 'webkit', 'workflow-tab-visibility');

async function withWebKitPage(
  name: string,
  run: (page: Page, integration: IntegrationFixture) => Promise<void>,
  options?: IntegrationFixtureOptions,
): Promise<void> {
  await requireCurrentWebBuild();
  await withIntegrationFixture(name, async (integration) => {
    const browser = await webkit.launch({ headless: true, timeout: 20_000 });
    try {
      const context = await browser.newContext({ viewport: { width: 1400, height: 900 }, serviceWorkers: 'block' });
      await authenticateChromiumContext(context, integration);
      await context.addInitScript(seedLocalSettings, { allowDirectChats: true, composerInputMode: 'source' });
      const errors: string[] = [];
      context.on('weberror', (event) => errors.push(`pageerror: ${event.error().message}`));
      const page = await context.newPage();
      page.setDefaultTimeout(15_000);
      try {
        await run(page, integration);
        bunExpect(errors).toEqual([]);
      } catch (error) {
        await mkdir(ARTIFACTS, { recursive: true });
        await page.screenshot({ path: join(ARTIFACTS, `${name}-failure.png`), timeout: 3_000 }).catch(() => undefined);
        throw error;
      }
    } finally {
      await withTimeout(browser.close(), 10_000, () => 'WebKit browser did not close.').catch(() => undefined);
    }
  }, options);
}

async function saveArtifact(name: string, image: Buffer): Promise<void> {
  await mkdir(ARTIFACTS, { recursive: true });
  await writeFile(join(ARTIFACTS, `${name}.png`), image);
}

test('[fixture trace] WebKit stops painting a hidden simulation graph and restores its view', async () => {
  await withWebKitPage('webkit-workflow-simulation', async (page, integration) => {
    await expectServedWebBuild(integration.garcon.baseUrl);
    await mockWorkflowAuthoring(page);
    const chatSurface = await openWorkspace(page, integration);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    await graphSurface.locator('[data-workflow-node="op-fix-1"]').click();
    const before = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    const windowId = await windowIdOf(page, graphId);
    const graphRegion = await regionWithin(page, graphSurface.locator('[data-workflow-graph]'), windowId);
    const withGraph = await contentShot(page, windowId);

    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, before, graphSurface);
    bunExpect(await hitsOutsideGraph(page, Object.values(before.nodes), graphId)).toBe(true);
    const composer = chatComposer(page);
    await composer.click();
    await page.keyboard.type('WebKit replacement input');
    await expect(composer).toHaveValue('WebKit replacement input');
    const withHiddenGraph = await contentShot(page, windowId);
    bunExpect(await pixelDifference(page, withGraph, withHiddenGraph, graphRegion)).toBeGreaterThan(500);

    await selectTab(page, graphId);
    const returned = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    bunExpect(returned.transform).toBe(before.transform);
    bunExpect(await selectedNode(graphSurface)).toBe('op-fix-1');
    for (let round = 0; round < 4; round += 1) {
      await tabFor(page, chatSurface).click();
      await tabFor(page, graphId).click();
    }
    const rapid = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    bunExpect(rapid.transform).toBe(before.transform);
    await expect(page.locator('[data-workflow-graph] .svelte-flow')).toHaveCount(1);

    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, before, graphSurface);
    const hiddenAgain = await contentShot(page, windowId);
    await closeDraft(page, graphId);
    const closed = await contentShot(page, windowId);
    bunExpect(await pixelDifference(page, hiddenAgain, closed)).toBe(0);
    await saveArtifact('simulation-visible', withGraph);
    await saveArtifact('replacement-with-hidden-graph', hiddenAgain);
    await saveArtifact('replacement-after-graph-closed', closed);
  });
}, 180_000);

test('[fixture trace] WebKit keeps split panes independent and hides the graph only in its own pane', async () => {
  await withWebKitPage('webkit-workflow-panes', async (page, integration) => {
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
    await page.keyboard.type('WebKit other pane');
    const unfocused = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    bunExpect(unfocused.transform).toBe(split.transform);
    const [nodeId, point] = Object.entries(unfocused.nodes).find(([id]) => id !== firstId)!;
    await page.mouse.click(point.x, point.y);
    await expect.poll(() => selectedNode(graphSurface)).toBe(nodeId);

    await page.locator(`[data-workspace-window-fullscreen="${chatWindow}"]`).click();
    await expect(page.locator(`[data-workspace-window-fullscreen="${chatWindow}"]`)).toHaveAttribute('aria-label', 'Exit fullscreen');
    await expectGraphNotPainted(page, unfocused, graphSurface);
    bunExpect(await hitsOutsideGraph(page, Object.values(unfocused.nodes), graphId)).toBe(true);
    await page.locator(`[data-workspace-window-fullscreen="${chatWindow}"]`).click();
    const restored = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    bunExpect(restored.transform).toBe(unfocused.transform);
    bunExpect(await selectedNode(graphSurface)).toBe(nodeId);

    await graphSurface.locator('[data-workflow-simulation-status]').click();
    const coverId = await openNewWorkflow(page);
    bunExpect(await windowIdOf(page, coverId)).toBe(graphWindow);
    await expectGraphNotPainted(page, unfocused, graphSurface);
    bunExpect(await hitsOutsideGraph(page, Object.values(unfocused.nodes), graphId)).toBe(true);
    await composer.click();
    await page.keyboard.type(' still typing');
    await expect(composer).toHaveValue('WebKit other pane still typing');
    await selectTab(page, graphId);
    await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    bunExpect(await selectedNode(graphSurface)).toBe(nodeId);
  });
}, 180_000);

test('[fixture run] WebKit hides a live run graph with its tab and on mobile panes', async () => {
  await withWebKitPage('webkit-workflow-live', async (page, integration) => {
    await mockWorkflowAuthoring(page);
    await mockWorkflowRun(page);
    const chatSurface = await openWorkspace(page, integration);
    const sidebar = page.locator('[data-workflow-sidebar]');
    const toggle = sidebar.locator('button[aria-expanded]').first();
    if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.click();
    await sidebar.locator(`[data-workflow-run-link="${LIVE_RUN_ID}"]`).click();
    const runId = (await page.locator('[data-workflow-run-surface]').getAttribute('data-workflow-run-surface'))!;
    const run = runSurface(page, runId);
    await expect(run.locator('[data-workflow-stop]')).toBeVisible();
    await run.locator('[data-workflow-node="op-review-3"]').click();
    const live = await paintedGraph(page, run, REVIEW_LOOP_NODES);
    await tabFor(page, chatSurface).click();
    await expectGraphNotPainted(page, live, run);
    bunExpect(await hitsOutsideGraph(page, Object.values(live.nodes), runId)).toBe(true);
    await selectTab(page, runId);
    const liveBack = await paintedGraph(page, run, REVIEW_LOOP_NODES);
    bunExpect(liveBack.transform).toBe(live.transform);
    bunExpect(await selectedNode(run)).toBe('op-review-3');

    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    await runSimulation(graphSurface);
    await graphSurface.locator('[data-workflow-node="op-fix-1"]').click();
    await expect(graphSurface.locator('[data-workflow-stop], [data-workflow-live-actions]')).toHaveCount(0);
    await page.setViewportSize({ width: 390, height: 844 });
    const panes = graphSurface.getByRole('tablist', { name: 'Workflow views' });
    await panes.getByRole('tab', { name: 'Simulation', exact: true }).click();
    await graphSurface.getByRole('button', { name: 'Fit graph', exact: true }).click();
    const mobile = await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES);
    await panes.getByRole('tab', { name: 'Source', exact: true }).click();
    await expectGraphNotPainted(page, mobile, graphSurface);
    await panes.getByRole('tab', { name: 'Simulation', exact: true }).click();
    bunExpect((await paintedGraph(page, graphSurface, REVIEW_LOOP_NODES)).transform).toBe(mobile.transform);
    bunExpect(await selectedNode(graphSurface)).toBe('op-fix-1');
  });
}, 180_000);

test('[fixture run] WebKit reload restores the active editor and run with visible, editable sources', async () => {
  await withWebKitPage('webkit-workflow-reload-sources', reloadRestoresVisibleSources);
}, 180_000);

test('[fixture trace] WebKit detaches a workflow source editor behind another fullscreen pane and restores it intact', async () => {
  await withWebKitPage('webkit-workflow-fullscreen-sources', fullscreenDetachesAndRestoresSource);
}, 180_000);

test('[live run] WebKit captures remote workflow files and starts the pinned draft on that worker', async () => {
  await withWebKitPage('webkit-workflow-remote-launch', captureAndLaunchRemoteWorkflow, remoteWorkflowBrowserOptions);
}, 180_000);
