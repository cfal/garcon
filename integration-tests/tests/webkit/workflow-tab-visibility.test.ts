import { expect as bunExpect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { webkit, type Page } from 'playwright';
import { expect } from 'playwright/test';
import { authenticateChromiumContext } from '../../support/chromium-fixture.js';
import { clickWorkspaceWindowAddAction } from '../../support/chromium-workspace.js';
import { withTimeout } from '../../support/deferred.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { type IntegrationFixture, type IntegrationFixtureOptions, withIntegrationFixture } from '../../support/integration-fixture.js';
import { requireCurrentWebBuild } from '../../support/web-build-gate.js';
import { importAndLaunchRemoteWorkflow, remoteWorkflowBrowserOptions } from '../../support/workflow-browser-scenarios.js';
import {
  REVIEW_LOOP_NODES, chatComposer, editorSurface, expectGraphNotPainted, expectServedWebBuild,
  hitsOutsideGraph, mockWorkflowAuthoring, openLiveRunById, openNewWorkflow, openWorkflowLibrary,
  openWorkspace, paintedGraph, runSimulation, runSurface, selectTab, selectedNode, showSimulationPane,
  sourceContent, tabFor, typeIntoSource,
} from '../../support/workflow-browser.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';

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

test('WebKit restores the graph camera and selection across rapid editor switches', async () => {
  await withWebKitPage('webkit-workflow-simulation', async (page, integration) => {
    await expectServedWebBuild(integration.garcon.baseUrl);
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration);
    const id = await openNewWorkflow(page);
    const draft = editorSurface(page, id);
    await runSimulation(draft);
    await expect.poll(() => draft.locator('[data-workflow-graph] .svelte-flow__viewport').evaluate(
      (viewport) => new DOMMatrixReadOnly(getComputedStyle(viewport).transform).isIdentity,
    )).toBe(false);
    const [selected, point] = Object.entries((await paintedGraph(page, draft, REVIEW_LOOP_NODES)).nodes)[0]!;
    await page.mouse.click(point.x, point.y);
    await expect.poll(() => selectedNode(draft)).toBe(selected);
    const before = await paintedGraph(page, draft, REVIEW_LOOP_NODES);
    await saveArtifact('simulation-visible', await draft.screenshot());
    const editor = draft.getByRole('tab', { name: 'Editor', exact: true });
    await editor.click();
    await expectGraphNotPainted(page, before, draft);
    await expect(sourceContent(draft)).toBeVisible();
    await saveArtifact('editor-with-hidden-graph', await draft.screenshot());
    await showSimulationPane(draft);
    for (let round = 0; round < 4; round += 1) {
      await editor.click();
      await showSimulationPane(draft);
    }
    await expect.poll(async () => (await paintedGraph(page, draft, REVIEW_LOOP_NODES)).transform).toBe(before.transform);
    bunExpect(await selectedNode(draft)).toBe(selected);
    await expect(page.locator('[data-workflow-graph] .svelte-flow')).toHaveCount(1);
    await page.keyboard.press('Escape');
    await expect(draft).toHaveCount(0);
    await expectGraphNotPainted(page, before, draft);
    bunExpect(await hitsOutsideGraph(page, Object.values(before.nodes), id)).toBe(true);
    const composer = chatComposer(page);
    await composer.click();
    await page.keyboard.type('WebKit replacement input');
    await expect(composer).toHaveValue('WebKit replacement input');
  });
}, 180_000);

test('WebKit resizes the simulation split and stacks the controls on phones', async () => {
  await withWebKitPage('webkit-workflow-panes', async (page, integration) => {
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration, 1600);
    const draft = editorSurface(page, await openNewWorkflow(page));
    await runSimulation(draft);
    await expect(draft.locator('[data-workflow-stop], [data-workflow-live-actions]')).toHaveCount(0);
    const divider = draft.getByRole('separator');
    const simulation = draft.locator('[data-workflow-simulation]');
    await expect(simulation).toHaveAttribute('data-workflow-simulation-layout', 'split');
    const graph = simulation.locator('[data-workflow-simulation-graph]');
    const width = async () => (await graph.boundingBox())!.width;
    const initial = await width();
    await divider.press('ArrowLeft');
    await expect.poll(width).toBeLessThan(initial);
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(simulation).toHaveAttribute('data-workflow-simulation-layout', 'stacked');
    await expect(divider).toBeHidden();
    await draft.getByRole('button', { name: 'Fit graph', exact: true }).click();
    const mobile = await paintedGraph(page, draft, REVIEW_LOOP_NODES, 1);
    const controls = (await simulation.locator('[data-workflow-simulation-controls]').boundingBox())!;
    const bounds = (await graph.boundingBox())!;
    bunExpect(controls.y).toBeGreaterThanOrEqual(bounds.y + bounds.height - 1);
    await draft.getByRole('tab', { name: 'Editor', exact: true }).click();
    await expectGraphNotPainted(page, mobile, draft);
    await showSimulationPane(draft);
    await paintedGraph(page, draft, REVIEW_LOOP_NODES, 1);
    await page.setViewportSize({ width: 1600, height: 900 });
    await expect(divider).toBeVisible();
    await paintedGraph(page, draft, REVIEW_LOOP_NODES);
  });
}, 180_000);

test('WebKit hides a real waiting run with its tab and restores the pinned source after reload', async () => {
  await withWebKitPage('webkit-workflow-live', async (page, integration) => {
    await openWorkspace(page, integration);
    const files = 'singleton:files';
    const name = 'Synthetic WebKit review';
    const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    return (await wf.ask("Continue?", name="review", choices=[{"id": "yes"}]))["choice"]
workflow(name="${name}", run=run)`);
    const { client, executionDirs } = integration;
    const started = await startWorkflowWithoutBypass(client, {
      source: await saveWorkflowSource(client, bundle, name), budget: {}, inputs: {},
      target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'shell' },
    });
    const detail = await waitForRunDetail(integration, started.runId, value => value.pending.length === 1);
    const operation = detail.pending[0]!.operationId;
    const id = await openLiveRunById(page, started.runId);
    const run = runSurface(page, id);
    await expect(run.locator('[data-workflow-stop]')).toBeEnabled();
    await run.locator(`[data-workflow-node="${operation}"]`).click();
    const live = await paintedGraph(page, run, [operation]);
    const runWindow = (await tabFor(page, id).getAttribute('id'))!.slice(0, -`-tab-${id}`.length);
    await clickWorkspaceWindowAddAction(page, 'Open Files', runWindow);
    await selectTab(page, files);
    await expect(tabFor(page, id)).toHaveAttribute('aria-selected', 'false');
    await expectGraphNotPainted(page, live, run);
    bunExpect(await hitsOutsideGraph(page, Object.values(live.nodes), id)).toBe(true);
    await selectTab(page, id);
    await expect(tabFor(page, files)).toHaveAttribute('aria-selected', 'false');
    await expect.poll(async () => (await paintedGraph(page, run, [operation])).transform).toBe(live.transform);
    bunExpect(await selectedNode(run)).toBe(operation);
    await run.getByRole('tab', { name: 'Pinned source', exact: true }).click();
    await expect(sourceContent(run)).toContainText(name);
    await expectGraphNotPainted(page, live, run);
    await page.reload();
    await expect(tabFor(page, id)).toHaveAttribute('aria-selected', 'true');
    await expect(run.getByRole('tab', { name: 'Pinned source', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(sourceContent(run)).toContainText(name);
    const pinned = sourceContent(run);
    await expect(pinned).toHaveAttribute('aria-readonly', 'true');
    await expect(pinned.locator('.cm-line')).toHaveText(bundle.files[bundle.entry].split('\n'));
    await pinned.click();
    await expect(pinned).toBeFocused();
    await pinned.press('Backspace');
    await page.keyboard.type('unexpected edit');
    await expect(pinned.locator('.cm-line')).toHaveText(bundle.files[bundle.entry].split('\n'));
    await run.getByRole('tab', { name: 'Trace', exact: true }).click();
    await expect.poll(async () => (await paintedGraph(page, run, [operation])).transform).toBe(live.transform);
    await expect.poll(() => selectedNode(run)).toBe(operation);
    const actions = run.locator('[data-workflow-live-actions]');
    await actions.getByRole('radio', { name: 'yes' }).check();
    await actions.getByRole('button', { name: 'Record decision' }).click();
    const done = await waitForRunDetail(integration, started.runId, value => value.run.status === 'completed');
    bunExpect(done.result).toBe('yes');
  });
}, 180_000);

test('WebKit keeps draft edits through maximize, library navigation and reload', async () => {
  await withWebKitPage('webkit-workflow-reload-sources', async (page, integration) => {
    await openWorkspace(page, integration, 1600);
    const draft = editorSurface(page, await openNewWorkflow(page));
    const modal = page.getByRole('dialog').filter({ has: draft });
    const width = async () => (await modal.boundingBox())!.width;
    const original = await width();
    await typeIntoSource(page, draft, '\nmarker = "before maximize"');
    await modal.getByRole('button', { name: 'Maximize dialog' }).click();
    await expect.poll(width).toBeGreaterThan(original);
    await typeIntoSource(page, draft, '\nsecond = "while maximized"');
    await modal.getByRole('button', { name: 'Restore dialog' }).click();
    await expect.poll(width).toBe(original);
    await modal.getByRole('button', { name: 'Open Workflows library' }).click();
    await expect(draft).toHaveCount(0);
    await expect(page.locator('[data-workflow-library-draft]')).toBeVisible();
    await page.reload();
    const library = await openWorkflowLibrary(page);
    await library.locator('[data-workflow-library-draft]').click();
    await expect(sourceContent(draft)).toContainText('before maximize');
    await expect(sourceContent(draft)).toContainText('while maximized');
    await typeIntoSource(page, draft, '\nthird = "after reload"');
  });
}, 180_000);

test('WebKit imports a saved workflow and starts the pinned revision on its remote executor', async () => {
  await withWebKitPage('webkit-workflow-remote-launch', importAndLaunchRemoteWorkflow, remoteWorkflowBrowserOptions);
}, 180_000);
