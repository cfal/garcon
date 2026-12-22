import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type {
  WorkflowBundle, WorkflowDefinition, WorkflowPreviewRequest, WorkflowRunDetail, WorkflowRunsResponse,
  WorkflowSimulateResponse, WorkflowValidateRequest, WorkflowValidateResponse,
} from '../../../contract/workflow-types.js';
import { WORKFLOW_SCENARIO_PRESETS } from '../../../web/src/lib/workflows/simulation/workflow-presets.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { clickWorkspaceWindowAddAction } from '../../support/chromium-workspace.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { singleFileWorkflowBundle, startWorkflowWithoutBypass } from '../../support/workflow-runs.js';
import {
  REVIEW_LOOP_NODES, WORKFLOW_CONTROLLER_CAPABILITIES, configureLaunch, editorSurface, expectGraphNotPainted, expectServedWebBuild,
  hitsOutsideGraph, mockWorkflowAuthoring, openLiveRunById, openNewWorkflow, openWorkflowLibrary, openWorkspace, panGraph,
  paintedGraph, refreshLaunchPreview, runSimulation, runSurface, saveLibraryCopy, savedRow, selectFieldExecutor, selectTab, selectedNode,
  showSimulationPane, sourceContent, tabFor, typeIntoSource,
} from '../../support/workflow-browser.js';

test('a new workflow draft mounts its source editor on first open', async () => {
  await withChromiumFixture('workflow-editor-first-open', async ({ page, integration, assertNoBrowserErrors }) => {
    await expectServedWebBuild(integration.garcon.baseUrl);
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration);
    const draftId = await openNewWorkflow(page);
    await expect(editorSurface(page, draftId).locator('[data-workflow-source-editor] .cm-content')).toBeVisible({ timeout: 10_000 });
    assertNoBrowserErrors();
  });
}, 120_000);

test('More actions opens the Workflows Library with its actions and catalog without a sidebar footer', async () => {
  await withChromiumFixture('workflow-library-entry', async ({ page, integration, assertNoBrowserErrors }) => {
    const definition = await integration.client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic library entry',
      bundle: singleFileWorkflowBundle('async def run(wf, inputs):\n    return "synthetic"\nworkflow(name="Synthetic library entry", run=run)\n'),
    });
    await openWorkspace(page, integration);
    await expect(page.locator('[data-workflow-sidebar]')).toHaveCount(0);
    await expect(page.locator('[data-workflow-new], [data-workflow-from-files-open], [data-workflow-import], [data-workflow-run-link], [data-workflow-library-open]')).toHaveCount(0);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await expect(page.getByRole('menuitem', { name: 'Workflows', exact: true })).toBeVisible();
    await page.getByRole('menuitem', { name: 'Workflows', exact: true }).click();
    const library = page.locator('[data-workflow-library]').filter({ visible: true });
    await expect(library).toBeVisible();
    await expect(library.getByRole('button', { name: 'New', exact: true })).toBeVisible();
    await expect(library.getByRole('button', { name: 'Import', exact: true })).toBeVisible();
    await expect(library.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();

    await expect(library.locator('[data-workflow-template], [data-workflow-library-run], [data-workflow-from-files-open]')).toHaveCount(0);
    const search = library.getByRole('searchbox', { name: 'Search workflows' });
    await search.fill('absent');
    const row = savedRow(library, definition.definitionId);
    await expect(row).toHaveCount(0);
    await search.fill('library entry');
    for (const name of ['Edit', 'Run', 'View runs']) {
      await expect(row.getByRole('button', { name, exact: true })).toBeEnabled();
    }
    await row.getByRole('button', { name: 'Edit', exact: true }).click();
    const editor = page.locator('[data-workflow-editor-surface]');
    await editor.getByRole('button', { name: 'Run defaults', exact: true }).click();
    const defaults = page.getByRole('dialog', { name: 'Run defaults', exact: true });
    const executorId = integration.client.executorId;
    const modelField = defaults.locator('[data-workflow-model-input]');
    await selectFieldExecutor(modelField, executorId);
    const trigger = modelField.locator('[data-slot="model-selector-trigger"]');
    await expect(trigger).toContainText('Choose a model');
    await trigger.click();
    const picker = page.locator('[data-slot="model-selector-columns"]');
    await picker.getByRole('button', { name: /^Codex\b/ }).click();
    const model = picker.getByRole('option').first();
    const label = await model.innerText();
    await model.click();
    await picker.getByRole('button', { name: /^Default Provider default effort/ }).click();
    await expect(picker).toBeHidden();
    await expect(trigger).toContainText(label);
    await defaults.getByLabel('Garcon Script restriction').selectOption('off');
    await defaults.getByRole('button', { name: 'Done', exact: true }).click();
    await expect(editor.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await editor.locator('[data-workflow-save]').click();
    const [saved] = await Promise.all([
      page.waitForResponse(reply => reply.url().endsWith('/api/v1/workflows/definitions/publish')),
      page.locator('[data-workflow-save-submit]').click(),
    ]);
    const updated: WorkflowDefinition = await saved.json();
    expect(updated).toMatchObject({ definitionId: definition.definitionId, revision: 2 });
    await expect(page.locator('[data-workflow-save-submit]')).toHaveCount(0);
    await page.getByRole('button', { name: 'Open Workflows library' }).click();
    await row.getByRole('button', { name: 'More actions for Synthetic library entry' }).click();
    await page.getByRole('menuitem', { name: 'Duplicate', exact: true }).click();
    const copy = await saveLibraryCopy(page, 'Duplicate', 'Independent workflow');
    expect(copy.definitionId).not.toBe(definition.definitionId);
    expect(copy.revision).toBe(1);
    expect(copy.bundleDigest).toBe(updated.bundleDigest);
    const { bundle } = await integration.client.get<{ bundle: WorkflowBundle }>(`/api/v1/workflows/bundles?digest=${copy.bundleDigest}`);
    expect(bundle.runDefaults).toMatchObject({
      modelSpec: { kind: 'model', executorId, agentId: 'codex', model: expect.any(String) },
      scriptPermissions: { mode: 'off' },
    });
    expect(bundle.files['main.py']).toContain('Synthetic library entry');
    await savedRow(library, copy.definitionId).getByRole('button', { name: 'Edit', exact: true }).click();
    await editor.getByRole('button', { name: 'Run defaults', exact: true }).click();
    await expect(trigger).toContainText(label);
    if (executorId !== 'local') await expect(modelField.getByRole('combobox', { name: 'Executor', exact: true })).toHaveValue(executorId);
    await expect(defaults.getByLabel('Garcon Script restriction')).toHaveValue('off');
    assertNoBrowserErrors();
  });
}, 120_000);

test('a closed library drops pending Duplicate and controller previews never start a run', async () => {
  await withChromiumFixture('workflow-controller-preview', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const base = '/api/v1/workflows';
    const publish = (name: string, source: string) => integration.client.post<WorkflowDefinition>(`${base}/definitions/publish`, {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name, bundle: singleFileWorkflowBundle(source),
    });
    const simple = await publish('Controller only', `async def run(wf, inputs):
    return "synthetic"
workflow(name="Controller only", run=run)`);
    const inputOnly = await publish('Input only', `async def run(wf, inputs):
    return "Synthetic delivery for " + inputs["recipient"]
workflow(name="Input only", inputs={"recipient": "text"}, run=run)`);
    await openWorkspace(page, integration);
    const { sessions } = await integration.client.listChats();
    expect(sessions).toHaveLength(1);
    const chatIds = sessions.map(session => session.id);
    const recipient = 'Synthetic recipient';
    const mutations: string[] = [];
    const previews: WorkflowPreviewRequest[] = [];
    page.on('request', request => {
      if (request.method() !== 'POST') return;
      const path = new URL(request.url()).pathname;
      if (path === `${base}/preview`) previews.push(request.postDataJSON());
      if (path === `${base}/runs` || path === `${base}/definitions/publish`) mutations.push(path);
    });
    phase('closing the library while Duplicate loads its original definition');
    const library = await openWorkflowLibrary(page);
    const held = new Deferred<void>();
    const release = new Deferred<void>();
    const delivered = new Deferred<void>();
    await page.route('**/api/v1/workflows/definitions/detail?*', async route => {
      const response = await route.fetch();
      expect(response.ok()).toBe(true);
      expect(new URL(route.request().url()).searchParams.get('id')).toBe(simple.definitionId);
      held.resolve();
      await release.promise;
      await route.fulfill({ response });
      delivered.resolve();
    }, { times: 1 });
    try {
      await savedRow(library, simple.definitionId).getByRole('button', { name: 'More actions for Controller only' }).click();
      await page.getByRole('menuitem', { name: 'Duplicate', exact: true }).click();
      await withTimeout(held.promise, 10_000, () => 'Duplicate did not request the saved definition');
      await page.keyboard.press('Escape');
      await expect(library).toHaveCount(0);
      await openWorkflowLibrary(page);
      await expect(savedRow(library, inputOnly.definitionId)).toBeVisible();
    } finally {
      release.resolve();
    }
    await withTimeout(delivered.promise, 10_000, () => 'Duplicate response did not settle');
    await expect(page.getByRole('dialog', { name: 'Duplicate', exact: true })).toHaveCount(0);
    await expect(page.locator('[data-workflow-launch]')).toHaveCount(0);
    expect(previews).toEqual([]);
    for (const definition of [inputOnly, simple]) {
      phase(`checking the workspace catalog for ${definition.name}`);
      await savedRow(library, definition.definitionId).getByRole('button', { name: 'Run', exact: true }).click();
      const launch = page.getByRole('dialog', { name: `Run ${definition.name}`, exact: true });
      if (definition === inputOnly) await launch.getByRole('textbox', { name: /^recipient\b/ }).fill(recipient);
      const summary = await configureLaunch(launch, { projectPath: '' });
      await expect(launch.locator('[data-workflow-launch-executor], [data-workflow-launch-folder]')).toHaveCount(0);
      const { request, preview } = await refreshLaunchPreview(launch);
      expect(request.target).toEqual({ executorId: integration.client.executorId, projectPath: '', agentId: '' });
      expect(request.source).toEqual({ published: { definitionId: definition.definitionId, revision: definition.revision } });
      expect(request.inputs).toEqual(definition === inputOnly ? { recipient } : {});
      expect(preview.actions).toEqual([]);
      expect(preview.controllerActions.scope).toBe('workspace');
      expect(preview.controllerActions.capabilities).toHaveLength(WORKFLOW_CONTROLLER_CAPABILITIES.length);
      expect([...preview.controllerActions.capabilities].sort()).toEqual([...WORKFLOW_CONTROLLER_CAPABILITIES].sort());
      const access = summary.locator('[data-workflow-controller-actions]');
      const disclosure = access.locator('summary');
      await expect(disclosure).toBeVisible();
      await expect(disclosure).not.toContainText('message');
      await disclosure.click();
      await expect(access.getByText('The workflow can choose chats on any executor and workspace tickets as it runs.')).toBeVisible();
      const capabilities = access.getByRole('listitem');
      await expect(capabilities).toHaveCount(WORKFLOW_CONTROLLER_CAPABILITIES.length);
      expect((await capabilities.allTextContents()).sort()).toEqual([
        'List chats', 'Capture checkpoint', 'Search transcripts', 'Read chat', 'Resume chat',
        'Stop chat', 'List and read tickets and their history', 'Write ticket', 'Schedule prompt',
      ].sort());
      await expect(launch.locator('[data-workflow-start]')).toBeEnabled();
      await launch.getByRole('button', { name: 'Cancel', exact: true }).click();
      await expect(launch).toHaveCount(0);
      await expect(page.getByRole('dialog', { name: 'Duplicate', exact: true })).toHaveCount(0);
    }
    expect((await integration.client.get<WorkflowRunsResponse>(`${base}/runs`)).runs).toEqual([]);
    expect((await integration.client.listChats()).sessions.map(session => session.id)).toEqual(chatIds);
    expect(mutations).toEqual([]);
    assertNoBrowserErrors();
  });
}, 120_000);

test('the modal preserves draft text and resizes the simulation graph before stacking on phones', async () => {
  await withChromiumFixture('workflow-responsive-editor', async ({ page, integration, assertNoBrowserErrors }) => {
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration, 1800);
    const id = await openNewWorkflow(page);
    const draft = editorSurface(page, id);
    const modal = page.getByRole('dialog').filter({ has: draft });
    const width = async () => (await modal.boundingBox())!.width;
    const initial = await width();
    await modal.getByRole('button', { name: 'Maximize dialog' }).click();
    await expect.poll(width).toBeGreaterThan(initial);
    await typeIntoSource(page, draft, '\nmarker = "synthetic"');
    await runSimulation(draft);
    const separator = draft.getByRole('separator');
    await expect(separator).toBeVisible();
    const simulation = draft.locator('[data-workflow-simulation]');
    await expect(simulation).toHaveAttribute('data-workflow-simulation-layout', 'split');
    const graph = simulation.locator('[data-workflow-simulation-graph]');
    const graphWidth = async () => (await graph.boundingBox())!.width;
    const before = await graphWidth();
    const box = (await separator.boundingBox())!;
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x - 120, y, { steps: 8 });
    await page.mouse.up();
    await expect.poll(graphWidth).toBeLessThan(before - 40);
    const dragged = await graphWidth();
    await separator.press('ArrowRight');
    await expect.poll(graphWidth).toBeGreaterThan(dragged);
    const painted = await paintedGraph(page, draft, REVIEW_LOOP_NODES);
    await panGraph(page, draft, 30, -20);
    await expect.poll(async () => (await paintedGraph(page, draft, REVIEW_LOOP_NODES)).transform).not.toBe(painted.transform);
    await modal.getByRole('button', { name: 'Restore dialog' }).click();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(simulation).toHaveAttribute('data-workflow-simulation-layout', 'stacked');
    await expect(separator).toBeHidden();
    await expect(graph).toBeVisible();
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await expect.poll(() => simulation.evaluate((root, expectedWidth) => {
        const board = root.querySelector('[data-workflow-simulation-graph]');
        const viewport = board?.querySelector('[data-workflow-graph]')?.getBoundingClientRect();
        const toolbar = board?.querySelector('button[aria-label="Zoom in"]')?.parentElement;
        const controls = root.querySelector('[data-workflow-simulation-controls]')?.getBoundingClientRect();
        if (!board || !viewport || !toolbar || !controls) return null;
        const bounds = board.getBoundingClientRect();
        const bar = toolbar.getBoundingClientRect();
        const buttons = Array.from(toolbar.querySelectorAll('button'), button => button.getBoundingClientRect());
        return {
          width: window.innerWidth,
          stacked: root.getAttribute('data-workflow-simulation-layout') === 'stacked',
          fits: bounds.width <= expectedWidth && viewport.width > 0 && viewport.height > 0,
          separate: viewport.bottom <= bar.top && bar.bottom <= bounds.bottom && bounds.bottom <= controls.top + 1,
          touchTargets: buttons.filter(rect => rect.width >= 44 && rect.height >= 44).length,
        };
      }, width)).toEqual({ width, stacked: true, fits: true, separate: true, touchTargets: 3 });
    }
    expect(await modal.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
    await draft.getByRole('tab', { name: 'Editor', exact: true }).click();
    await expect(sourceContent(draft)).toContainText('synthetic');
    await page.setViewportSize({ width: 1400, height: 900 });
    await page.reload();
    const library = await openWorkflowLibrary(page);
    await library.locator('[data-workflow-library-draft]').click();
    await expect(sourceContent(draft)).toContainText('marker = "synthetic"');
    assertNoBrowserErrors();
  });
}, 120_000);

test('a delayed simulation stays hidden while editing', async () => {
  await withChromiumFixture('workflow-hidden-simulation', async ({ page, integration }) => {
    const mock = await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration);
    const draft = editorSurface(page, await openNewWorkflow(page));
    await showSimulationPane(draft);
    const response = page.waitForResponse(reply => reply.url().endsWith('/api/v1/workflows/simulate'));
    const release = mock.holdNextSimulation();
    try {
      await draft.locator('[data-workflow-simulate]').click();
      await expect.poll(mock.simulations).toBe(1);
      await draft.getByRole('tab', { name: 'Editor', exact: true }).click();
    } finally {
      release();
    }
    await (await response).finished();
    await expect(sourceContent(draft)).toBeVisible();
    await expect(draft.locator('[data-workflow-node]')).toHaveCount(0);
    await showSimulationPane(draft);
    await paintedGraph(page, draft, REVIEW_LOOP_NODES);
  });
}, 120_000);

test('the real validate and simulate routes paint each starter preset to completion and hide it with its tab', async () => {
  await withChromiumFixture('workflow-tab-visibility-real-authoring', async ({ page, integration, assertNoBrowserErrors }) => {
    const simulated: number[] = [];
    page.on('response', (response) => {
      if (response.url().endsWith('/api/v1/workflows/simulate')) simulated.push(response.status());
    });
    await openWorkspace(page, integration);
    const graphId = await openNewWorkflow(page);
    const graphSurface = editorSurface(page, graphId);
    const nodeIds = () => graphSurface.locator('[data-workflow-node]').evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-workflow-node')!));
    let paintedIds: string[] = [];
    for (const preset of WORKFLOW_SCENARIO_PRESETS) {
      const [reply] = await Promise.all([
        page.waitForResponse((response) => response.url().endsWith('/api/v1/workflows/simulate')),
        runSimulation(graphSurface, preset.id),
      ]);
      const simulation: WorkflowSimulateResponse = await reply.json();
      expect(simulation).toMatchObject({
        status: 'completed', pending: [], unusedFixtures: [],
        trace: preset.fixtures.map((fixture) => ({ actionId: fixture.actionId, occurrence: fixture.occurrence })),
      });
      await expect(graphSurface.locator('[data-workflow-simulation-status]')).toContainText('Complete');
      paintedIds = simulation.trace.map((operation) => operation.id);
      await expect.poll(nodeIds).toEqual(paintedIds);
    }
    expect(simulated).toEqual(WORKFLOW_SCENARIO_PRESETS.map(() => 200));
    await graphSurface.getByRole('button', { name: 'Fit graph', exact: true }).click();
    await paintedGraph(page, graphSurface, [paintedIds.at(-1)!]);
    await graphSurface.locator(`[data-workflow-node="${paintedIds[1]}"]`).click();
    const fitted = await paintedGraph(page, graphSurface, paintedIds);
    await panGraph(page, graphSurface, 30, -20);
    await expect.poll(async () => (await paintedGraph(page, graphSurface, paintedIds)).transform).not.toBe(fitted.transform);
    const before = await paintedGraph(page, graphSurface, paintedIds);
    await graphSurface.getByRole('tab', { name: 'Editor', exact: true }).click();
    await expectGraphNotPainted(page, before, graphSurface);
    await showSimulationPane(graphSurface);
    await expect.poll(async () => (await paintedGraph(page, graphSurface, paintedIds)).transform).toBe(before.transform);
    expect(await selectedNode(graphSurface)).toBe(paintedIds[1]!);
    assertNoBrowserErrors();
  });
}, 180_000);

const CHOICE_SOURCE = `async def run(wf, inputs):
    return (await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}, {"id": "no"}]))["choice"]
workflow(name="Synthetic live choice", run=run)
`;

test('the real workflow service shows a waiting live decision that hides with its tab and completes from the UI', async () => {
  await withChromiumFixture('workflow-live-decision-real', async ({ page, integration, assertNoBrowserErrors }) => {
    await openWorkspace(page, integration);
    const files = 'singleton:files';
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
    await expect(run.getByRole('heading', { level: 2, name: started.name, exact: true })).toBeVisible();
    await expect(run.locator('[data-workflow-run-status="awaiting-decision"]')).toBeVisible();
    await expect.poll(() => selectedNode(run)).toBe(pending!.operationId);
    const decision = run.locator(`[data-workflow-live-actions="${pending!.operationId}"]`);
    await expect(decision.getByRole('radio', { name: 'yes' })).toBeVisible();
    const before = await paintedGraph(page, run, [pending!.operationId], 1);

    const runWindow = (await tabFor(page, runId).getAttribute('id'))!.slice(0, -`-tab-${runId}`.length);
    await clickWorkspaceWindowAddAction(page, 'Open Files', runWindow);
    await selectTab(page, files);
    await expect(tabFor(page, runId)).toHaveAttribute('aria-selected', 'false');
    await expectGraphNotPainted(page, before, run);
    expect(await hitsOutsideGraph(page, Object.values(before.nodes), runId)).toBe(true);
    await selectTab(page, runId);
    await expect(tabFor(page, files)).toHaveAttribute('aria-selected', 'false');
    await expect.poll(async () => (await paintedGraph(page, run, [pending!.operationId], 1)).transform).toBe(before.transform);
    expect(await selectedNode(run)).toBe(pending!.operationId);
    await expect(decision.getByRole('radio', { name: 'yes' })).toBeVisible();

    const record = decision.getByRole('button', { name: 'Record decision', exact: true });
    await expect(decision.getByRole('radio', { checked: true })).toHaveCount(0);
    await expect(record).toBeDisabled();
    await decision.getByRole('radio', { name: 'yes', exact: true }).check();
    await expect(record).toBeEnabled();
    await record.click();
    await expect.poll(async () => {
      const settled = await detail(started.runId);
      return { status: settled.run.status, result: settled.result, pending: settled.pending.length };
    }, { timeout: 30_000 }).toEqual({ status: 'completed', result: 'yes', pending: 0 });
    await expect(run.locator('[data-workflow-run-status="completed"]')).toBeVisible({ timeout: 15_000 });
    assertNoBrowserErrors();
  });
}, 180_000);

const IMPORTED_SOURCE = {
  entry: 'flows/main.py', semanticsVersion: WORKFLOW_SEMANTICS,
  files: {
    'flows/main.py': 'async def run(wf, inputs):\n    return (await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}]))["choice"]\nworkflow(name="Imported synthetic", run=run)\n',
    'flows/lib/helper.py': '﻿# synthetic helper\r\ngreeting = "café \u{1F600}"\r\n',
    'flows/prompts/draft.md': 'Line with "quotes", a tab\tand \\ backslashes.\n',
  },
};

test('workflow source import and export round-trip exact bytes into independent saved copies without launching', async () => {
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
      const library = page.locator('[data-workflow-library]');
      if (!await library.isVisible()) await openWorkflowLibrary(page);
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
    const first = await saveLibraryCopy(page, 'Import', 'Imported first');
    const library = page.locator('[data-workflow-library]');
    await savedRow(library, first.definitionId).getByRole('button', { name: 'Edit', exact: true }).click();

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
    await page.getByRole('button', { name: 'Open Workflows library' }).click();
    await importText('again.workflow.json', exported);
    const copy = await saveLibraryCopy(page, 'Import', 'Imported again');
    expect(copy.definitionId).not.toBe(first.definitionId);
    expect(copy.bundleDigest).toBe(first.bundleDigest);
    await savedRow(library, copy.definitionId).getByRole('button', { name: 'Edit', exact: true }).click();
    const again = page.locator('[data-workflow-editor-surface]');
    const [second] = await Promise.all([page.waitForEvent('download'), again.locator('[data-workflow-export]').click()]);
    expect(workflowRequests.filter(request => request.startsWith('POST ') && !request.endsWith('/validate'))).toEqual([
      'POST /api/v1/workflows/definitions/publish', 'POST /api/v1/workflows/definitions/publish',
    ]);
    expect(await Bun.file((await second.path())!).text()).toBe(exported);

    expect((await integration.client.listChats()).sessions.length).toBe(chatsBefore);
    assertNoBrowserErrors();
  });
}, 180_000);

const CRLF_SOURCE = {
  entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
  files: {
    'main.py': 'async def run(wf, inputs):\r\n    return (await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}]))["choice"]\r\nworkflow(name="Synthetic CRLF", run=run)\r\n',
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
    const saved = await saveLibraryCopy(page, 'Import', 'Imported CRLF');
    await savedRow(library, saved.definitionId).getByRole('button', { name: 'Edit', exact: true }).click();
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
  });
}, 180_000);
