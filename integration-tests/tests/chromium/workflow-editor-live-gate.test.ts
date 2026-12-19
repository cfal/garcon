import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect as bunExpect, test } from 'bun:test';
import { chmod, copyFile, mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, type Locator, type Page } from 'playwright/test';
import type { WorkflowDefinition, WorkflowDefinitionsResponse, WorkflowRunDetail, WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import type { PullRequestBrowserList, PullRequestConnectionResponse } from '../../../contract/pull-request-browser.js';
import type { PullRequestTriggerResponse } from '../../../contract/pull-request-trigger.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { captureAndLaunchRemoteWorkflow, remoteWorkflowBrowserOptions } from '../../support/workflow-browser-scenarios.js';
import { openWorkflowLibrary } from '../../support/workflow-browser.js';

const CHOICE_SOURCE = `check = user_decision(name= "choose", prompt = "Continue?", choices = [ { "id": "yes" }, { "id": "no" } ])
async def run(wf, inputs):
    return (await wf.ask(check, {}))["choice"]
workflow(name="Synthetic choice", run=run)
`;

const IMPORT_BUNDLE = {
  entry: 'main.py',
  semanticsVersion: WORKFLOW_SEMANTICS,
  files: {
    'main.py': 'async def run(wf, inputs):\n    return "imported"\nworkflow(name="Imported synthetic library", run=run)\n',
  },
};

async function openWorkspace(page: Page, baseUrl: string): Promise<void> {
  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(baseUrl);
  const setup = page.getByRole('dialog', { name: 'Setup' });
  if (await setup.isVisible({ timeout: 2_000 }).catch(() => false)) {
    await setup.getByRole('button', { name: 'Close', exact: true }).last().click();
  }
  await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
}

async function newSurfaceId(page: Page, selector: string, attribute: string, open: () => Promise<void>): Promise<string> {
  const before = new Set(await page.locator(selector).evaluateAll(
    (elements, name) => elements.map((element) => element.getAttribute(name) ?? ''), attribute));
  await open();
  let opened = '';
  await expect.poll(async () => {
    const ids = await page.locator(selector).evaluateAll(
      (elements, name) => elements.map((element) => element.getAttribute(name) ?? ''), attribute);
    opened = ids.find((id) => !before.has(id)) ?? '';
    return opened;
  }).not.toBe('');
  return opened;
}

function draftIdOf(surfaceId: string): string {
  return surfaceId.startsWith('workflow-editor:') ? surfaceId.slice('workflow-editor:'.length) : surfaceId;
}

async function replaceSource(page: Page, surface: Locator, source: string): Promise<void> {
  const content = surface.locator('[data-workflow-source-editor] .cm-content');
  await expect(content).toBeVisible();
  await content.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(source);
}

async function answerPendingChoice(surface: Locator, choice: string): Promise<void> {
  const pending = surface.locator('[data-workflow-pending] [data-workflow-fixture-form]').first();
  await pending.getByRole('radio', { name: choice, exact: true }).check();
  await pending.getByRole('button', { name: 'Add response and continue', exact: true }).click();
}

async function nodeIds(scope: Locator): Promise<string[]> {
  return scope.locator('[data-workflow-node]').evaluateAll((nodes) =>
    nodes.map((node) => node.getAttribute('data-workflow-node') ?? ''));
}

test('the Workflows library creates an editable sample and saves without launching', async () => {
  await withChromiumFixture('workflow-library-authoring', async ({ page, integration, assertNoBrowserErrors }) => {
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    await library.getByRole('searchbox', { name: 'Search workflows' }).fill('Auto-review');
    await expect(library.locator('[data-workflow-template="release-note"]')).toHaveCount(0);
    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface',
      () => library.locator('[data-workflow-template="auto-review"]').press('Enter'));
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    await page.setViewportSize({ width: 1050, height: 900 });
    const source = draft.locator('[data-workflow-source-editor] .cm-content');
    await expect(source).toContainText('Review the supplied pull request');
    const original = await source.innerText();
    await replaceSource(page, draft, original.replace('Review the supplied pull request', 'Check the sample pull request'));
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    const sourceTab = draft.getByRole('tab', { name: 'Source', exact: true });
    await sourceTab.press('ArrowRight');
    await expect(draft.getByRole('tab', { name: 'Simulation', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(source).toHaveCount(0);
    const simulation = draft.locator('[data-workflow-simulation]');
    await simulation.locator('[data-workflow-simulate]').click();
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Complete');
    await simulation.getByRole('textbox', { name: 'repository', exact: true }).fill('example/updated-report-order');
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Stale');
    await simulation.locator('[data-workflow-simulate]').click();
    const comparison = simulation.locator('[data-workflow-trace-comparison]');
    await expect(comparison).toContainText('First change:');
    await comparison.getByRole('button', { name: 'Inspect first change' }).press('Enter');
    await expect(simulation.locator('[data-workflow-inspector]')).toContainText('example/updated-report-order');
    await draft.locator('[data-workflow-save]').click();
    const save = page.getByRole('dialog', { name: 'Save workflow' });
    await expect(save.locator('[data-workflow-save-scope]')).toContainText('First save creates this workflow in the workspace.');
    await save.getByLabel('Name', { exact: true }).fill('Sample library review');
    await save.locator('[data-workflow-save-submit]').click();
    await expect(save).toHaveCount(0);
    await expect(draft.locator('[data-workflow-save-status]')).toHaveText('Saved to workspace');
    await expect(draft.locator('[data-workflow-draft-status]')).toHaveText('Draft saved on this device');
    const definitions = await integration.client.get<WorkflowDefinitionsResponse>('/api/v1/workflows/definitions');
    bunExpect(definitions.definitions).toMatchObject([{ name: 'Sample library review', revision: 1 }]);
    bunExpect((await integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
    await draft.locator('[data-workflow-save]').click();
    await expect(page.getByRole('dialog', { name: 'Save workflow' })).toHaveCount(0);
    const savedLibrary = await openWorkflowLibrary(page);
    const savedSearch = savedLibrary.getByRole('searchbox', { name: 'Search workflows' });
    await expect(savedSearch).toHaveValue('Auto-review');
    await expect(savedLibrary.locator('[data-workflow-library-definition]').filter({ hasText: 'Sample library review' })).toHaveCount(0);
    await expect(savedLibrary.locator(`[data-workflow-library-draft="${draftIdOf(draftId)}"]`)).toHaveCount(0);
    await savedSearch.fill('');
    await expect(savedLibrary.locator('[data-workflow-library-definition]').filter({ hasText: 'Sample library review' })).toBeVisible();
    await expect(savedLibrary.locator(`[data-workflow-library-draft="${draftIdOf(draftId)}"]`)).toContainText('Sample library review');
    await page.locator(`[role="tab"][id$="-tab-${draftId}"]`).click();
    await page.reload();
    await expect(draft.getByRole('tab', { name: 'Simulation', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(draft.locator('[data-workflow-save-status]')).toHaveText('Saved to workspace');
    await draft.getByRole('tab', { name: 'Simulation', exact: true }).press('ArrowLeft');
    await expect(source).toContainText('Check the sample pull request');
    const libraryAfterReload = await openWorkflowLibrary(page);
    const importedId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface', async () => {
      const [chooser] = await Promise.all([page.waitForEvent('filechooser'), libraryAfterReload.locator('[data-workflow-import]').click()]);
      await chooser.setFiles({ name: 'synthetic.workflow.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(IMPORT_BUNDLE)) });
    });
    const imported = page.locator(`[data-workflow-editor-surface="${importedId}"]`);
    await expect(imported.locator('[data-workflow-source-editor] .cm-content')).toContainText('Imported synthetic library');
    await expect(imported.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect(imported.locator('[data-workflow-save-status]')).toHaveText('Not saved to workspace');
    bunExpect((await integration.client.get<WorkflowDefinitionsResponse>('/api/v1/workflows/definitions')).definitions)
      .toMatchObject([{ name: 'Sample library review', revision: 1 }]);
    bunExpect((await integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('a browser captures remote workflow files and starts the pinned draft on that worker', async () => {
  await withChromiumFixture('workflow-editor-remote-launch', async ({ page, integration }) => {
    await captureAndLaunchRemoteWorkflow(page, integration);
  }, undefined, remoteWorkflowBrowserOptions);
}, 180_000);

test('a published workflow schedule enrolls the selected revision without firing', async () => {
  await withChromiumFixture('workflow-schedule-enrollment', async ({ page, integration }) => {
    const { client, executionDirs } = integration;
    const definition = await client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic scheduled workflow',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': CHOICE_SOURCE } },
    });
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    await library.locator(`[data-workflow-library-definition="${definition.definitionId}"]`).click();
    const details = page.locator('[data-workflow-definition-details]');
    await expect(details).toBeVisible();
    await expect(details.locator('[data-workflow-revision-status]')).toContainText('Synthetic scheduled workflow is ready.');
    await expect(details.locator('[data-workflow-history]')).toHaveCount(0);
    await details.locator('[data-workflow-configure-schedule]').click();
    const dialog = page.locator('[data-workflow-schedule-dialog]');
    await dialog.getByLabel('Folder', { exact: true }).fill(executionDirs.project);
    await dialog.getByLabel('Agent', { exact: true }).selectOption('shell');
    await dialog.getByRole('combobox', { name: 'Cadence', exact: true }).selectOption('recurring');
    await dialog.getByLabel('First date', { exact: true }).fill('2099-02-02');
    await dialog.getByLabel(/^Time \(/).fill('09:15');
    await dialog.getByLabel('Maximum firings', { exact: true }).fill('2');
    const save = dialog.locator('[data-workflow-schedule-save]');
    await expect(save).toBeDisabled();
    await dialog.locator('[data-workflow-schedule-preview]').click();
    await expect(dialog.locator('[data-workflow-preview-summary]')).toContainText(definition.bundleDigest);
    bunExpect((await client.getScheduledPrompts()).prompts).toEqual([]);
    await expect(save).toBeDisabled();
    await dialog.getByRole('checkbox', { name: /^Approve this schedule/ }).check();
    await save.click();
    const schedules = page.getByRole('dialog', { name: 'Scheduled Prompts' });
    const row = schedules.getByRole('article').filter({ hasText: 'Synthetic scheduled workflow' });
    await expect(row).toBeVisible();
    await expect(row.locator('[data-slot="scheduled-prompt-target"]')).toContainText('2 firings left');
    const snapshot = await client.getScheduledPrompts();
    bunExpect(snapshot.prompts).toMatchObject([{
      enabled: true, schedule: { type: 'recurring', intervalMinutes: 1440 },
      target: { type: 'published-workflow', definitionId: definition.definitionId, revision: 1, remainingFirings: 2 },
    }]);
    bunExpect(snapshot.runLog).toEqual([]);
    bunExpect((await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
  }, undefined, { executionBackend: 'local', serverEnvironment: { GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1' } });
}, 120_000);

test('the editable Auto-review template previews a connected PR without enabling or launching', async () => {
  await withChromiumFixture('workflow-pr-template-preview', async ({ page, integration }) => {
    const { client, executionDirs } = integration;
    const repo = '/api/v1/pull-requests';
    const { connection } = await client.post<PullRequestConnectionResponse>(`${repo}/connections`, {
      executorId: client.executorId, projectPath: executionDirs.project,
    });
    const query = `?connectionId=${encodeURIComponent(connection.id)}`;
    await expect.poll(async () => (await client.get<PullRequestBrowserList>(`${repo}/list${query}`)).connection.scan.status).toBe('ok');
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface',
      () => library.locator('[data-workflow-template="auto-review"]').click());
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    const source = draft.locator('.cm-content');
    await expect(source).toContainText('Review the supplied pull request');
    const original = await source.innerText();
    const reviewer = integration.directAgents.openAi;
    const settings = `agent(
  model = ${JSON.stringify(reviewer.provider.model)},
  api_provider_id = ${JSON.stringify(reviewer.provider.providerId)},
  model_endpoint_id = ${JSON.stringify(reviewer.provider.endpointId)},
  permission_mode = "default",`;
    await replaceSource(page, draft, original.replace('agent(', settings).replace('Review the supplied pull request', 'Check the selected pull request'));
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await draft.locator('[data-workflow-save]').click();
    const save = page.getByRole('dialog', { name: 'Save workflow' });
    await save.getByLabel('Name', { exact: true }).fill('Synthetic PR preview');
    await save.locator('[data-workflow-save-submit]').click();
    await expect(save).toHaveCount(0);
    await expect(draft.locator('[data-workflow-save-status]')).toHaveText('Saved to workspace');
    const savedLibrary = await openWorkflowLibrary(page);
    await savedLibrary.locator('[data-workflow-library-definition]').filter({ hasText: 'Synthetic PR preview' }).click();
    const details = page.locator('[data-workflow-definition-details]');
    await expect(details.locator('[data-workflow-revision-status]')).toContainText('Synthetic PR preview is ready.');
    await details.locator('[data-workflow-configure-pr]').click();
    const setup = page.locator('[data-workflow-pr-trigger]');
    await expect(setup).toBeVisible();
    const agent = setup.getByLabel('Agent', { exact: true });
    await expect(agent.locator(`option[value="${reviewer.agentId}"]`)).toHaveCount(1);
    await agent.selectOption(reviewer.agentId);
    await expect(setup.getByRole('combobox', { name: 'Source for observed_head', exact: true })).toHaveValue('observedHead');
    const previewing = page.waitForResponse(response => new URL(response.url()).pathname === `${repo}/triggers/preview`);
    await setup.locator('[data-workflow-pr-trigger-preview]').click();
    const previewReply = await previewing;
    bunExpect({ status: previewReply.status(), body: await previewReply.json() }).toMatchObject({ status: 200 });
    await expect(setup.locator('[data-workflow-pr-trigger-matches]')).toContainText('#7');
    const enable = setup.locator('[data-workflow-pr-trigger-enable]');
    await expect(enable).toBeDisabled();
    await setup.getByRole('checkbox', { name: /^Approve future eligible heads/ }).check();
    await expect(enable).toBeEnabled();
    bunExpect(await client.get<PullRequestTriggerResponse>(`${repo}/triggers${query}`)).toEqual({ trigger: null });
    bunExpect((await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
    bunExpect((await client.listChats()).sessions).toEqual([]);
    bunExpect(await Bun.file(join(executionDirs.project, 'gh-comments.json')).exists()).toBe(false);
  }, undefined, {
    executionBackend: 'local',
    resolveServerEnvironment: dirs => ({ GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1', PATH: join(dirs.root, 'gh-bin') }),
    prepareWorkspace: async dirs => {
      const bin = join(dirs.root, 'gh-bin');
      const git = Bun.which('git');
      if (!git) throw new Error('Missing Git for the repository fixture.');
      await mkdir(bin);
      await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
      await chmod(join(bin, 'gh'), 0o755);
      await symlink(process.execPath, join(bin, 'bun'));
      await symlink(git, join(bin, 'git'));
      await initializeFixtureRepository(dirs.project);
      await writeFile(join(dirs.project, 'gh-fixture.json'), JSON.stringify({
        label: 'synthetic-reviewer', pulls: [{ number: 7, title: 'Synthetic pull request', headRefOid: 'a'.repeat(40) }],
      }));
    },
  });
}, 120_000);

test('a decision-only draft validates, simulates, previews and starts one distinct live run', async () => {
  await withChromiumFixture('workflow-editor-live-gate', async ({ page, integration, assertNoBrowserErrors }) => {
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface',
      () => library.locator('[data-workflow-new]').click());
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    await replaceSource(page, draft, CHOICE_SOURCE);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect(draft.getByPlaceholder('Synthetic choice')).toBeVisible();

    const simulation = draft.locator('[data-workflow-simulation]');
    for (let remaining = await simulation.getByRole('button', { name: 'Remove', exact: true }).count(); remaining > 0; remaining -= 1) {
      await simulation.getByRole('button', { name: 'Remove', exact: true }).first().click();
    }
    await simulation.locator('[data-workflow-simulate]').click();
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Awaiting scenario response');
    await answerPendingChoice(simulation, 'yes');
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Complete');
    const simulatedNodes = await nodeIds(simulation);
    bunExpect(simulatedNodes).toHaveLength(1);
    await simulation.locator('[data-workflow-node]').first().click();
    await expect(simulation.locator('[data-workflow-inspector]')).toContainText('Simulation');
    await expect(simulation.getByRole('button', { name: 'Open chat' })).toHaveCount(0);
    bunExpect((await runs()).runs).toHaveLength(0);

    await draft.locator('[data-workflow-test-draft]').click();
    const launch = page.getByRole('dialog', { name: 'Test draft as a live run' });
    await launch.getByLabel('Folder', { exact: true }).fill(integration.executionDirs.project);
    const agent = launch.getByLabel('Agent', { exact: true });
    if (await agent.locator('option[value="shell"]').count()) await agent.selectOption('shell');
    await launch.locator('[data-workflow-preview]').click();
    const summary = launch.locator('[data-workflow-preview-summary]');
    await expect(summary).toContainText('choose');
    await expect(summary.locator('[data-workflow-preview-simulation-match]')).toHaveAttribute(
      'data-workflow-preview-simulation-match', 'true');
    const start = launch.locator('[data-workflow-start]');
    const runSurfaceId = await newSurfaceId(page, '[data-workflow-run-surface]', 'data-workflow-run-surface',
      () => start.dblclick());
    await expect(launch).toHaveCount(0);
    const run = page.locator(`[data-workflow-run-surface="${runSurfaceId}"]`);
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'awaiting-decision', { timeout: 20_000 });
    await expect(run).toContainText('Live run');
    await expect(run).toContainText('Draft test');

    const listed = (await runs()).runs;
    bunExpect(listed).toHaveLength(1);
    bunExpect(listed[0]).toMatchObject({ isDraftTest: true, name: 'Synthetic choice' });
    bunExpect(runSurfaceId).toBe(`workflow-run:${listed[0].runId}`);
    const liveNodes = await nodeIds(run);
    bunExpect(liveNodes).toHaveLength(1);
    bunExpect(liveNodes[0]).not.toBe(simulatedNodes[0]);

    await run.locator('[data-workflow-node]').first().click();
    const actions = run.locator('[data-workflow-live-actions]');
    await actions.getByRole('radio', { name: 'yes', exact: true }).check();
    await actions.getByRole('button', { name: 'Record decision', exact: true }).click();
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
    const detail = await integration.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(listed[0].runId)}`);
    bunExpect(detail).toMatchObject({ result: 'yes', run: { status: 'completed', isDraftTest: true } });
    bunExpect(detail.trace).toHaveLength(1);
    bunExpect((await runs()).runs).toHaveLength(1);
    await page.locator(`[role="tab"][id$="-tab-${draftId}"]`).click();
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Complete');
    await expect(simulation.locator('[data-workflow-node]')).toHaveCount(1);
    bunExpect(await nodeIds(simulation)).toEqual(simulatedNodes);
    await expect(simulation.getByRole('button', { name: 'Record decision' })).toHaveCount(0);
    const reopenedLibrary = await openWorkflowLibrary(page);
    const runRow = reopenedLibrary.locator(`[data-workflow-library-run="${listed[0].runId}"]`);
    await expect(runRow).toBeVisible();
    await expect(runRow).toContainText('Draft test');
    await runRow.click();
    await expect(run).toBeVisible();
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('a file-backed draft captures unsaved Files edits and requires a recapture when they change', async () => {
  await withChromiumFixture('workflow-editor-capture-gate', async ({ page, integration, assertNoBrowserErrors }) => {
    const project = integration.executionDirs.project;
    await mkdir(join(project, 'flows'), { recursive: true });
    await writeFile(join(project, 'flows', 'choice.py'), CHOICE_SOURCE);
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);

    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface', async () => {
      await library.locator('[data-workflow-from-files-open]').click();
      const dialog = page.locator('[data-workflow-from-files]');
      await dialog.getByLabel('Folder', { exact: true }).fill(project);
      await dialog.getByLabel('Entry file', { exact: true }).fill('flows/choice.py');
      await dialog.getByRole('button', { name: 'Create', exact: true }).click();
    });
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    const manifest = draft.locator('[data-workflow-manifest]');
    await expect(manifest.locator('[data-workflow-capture-status]')).toContainText('Captured');
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect(draft.locator('[data-workflow-simulate]')).toBeEnabled();

    const fileSurfaceId = await newSurfaceId(page, '[data-workspace-surface-id^="file:"]', 'data-workspace-surface-id',
      () => manifest.locator('[data-workflow-manifest-file="flows/choice.py"]').getByRole('button', { name: 'Open', exact: true }).click());
    const fileEditor = page.locator(`[data-workspace-surface-id="${fileSurfaceId}"] .cm-content`);
    await expect(fileEditor).toContainText('Synthetic choice');
    await fileEditor.click();
    await page.keyboard.press('ControlOrMeta+End');
    await page.keyboard.insertText('# synthetic unsaved edit\n');

    await page.locator(`[role="tab"][id$="-tab-${draftId}"]`).click();
    const row = manifest.locator('[data-workflow-manifest-file="flows/choice.py"]');
    await expect(row).toContainText('Unsaved edits');
    await expect(row).toContainText('Changed');
    await expect(draft.locator('[data-workflow-capture-required]')).toContainText('Files changed since the last capture');
    await expect(draft.locator('[data-workflow-simulate]')).toBeDisabled();
    await expect(draft.getByRole('button', { name: 'Check', exact: true })).toBeDisabled();
    await expect(draft.locator('[data-workflow-test-draft]')).toBeDisabled();

    await draft.locator('[data-workflow-capture-required]').getByRole('button', { name: 'Capture again', exact: true }).click();
    await expect(draft.locator('[data-workflow-capture-required]')).toHaveCount(0);
    await expect(row).toContainText('from editor');
    await expect(row).not.toContainText('Changed');
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect(draft.locator('[data-workflow-simulate]')).toBeEnabled();
    bunExpect((await integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toHaveLength(0);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('Run on an unsaved draft saves a linked workflow and launches the saved selection', async () => {
  await withChromiumFixture('workflow-save-and-run', async ({ page, integration, assertNoBrowserErrors }) => {
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface',
      () => library.locator('[data-workflow-new]').click());
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    await replaceSource(page, draft, CHOICE_SOURCE);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await draft.getByLabel('Workflow name', { exact: true }).fill('Synthetic choice');

    await draft.locator('[data-workflow-run]').click();
    const choice = page.getByRole('dialog', { name: 'Save changes before running?' });
    await expect(choice).toBeVisible();
    await expect(choice.locator('[data-workflow-run-test-draft]')).toBeEnabled();
    await choice.locator('[data-workflow-run-save-and-run]').click();
    const save = page.getByRole('dialog', { name: 'Save workflow' });
    await expect(save.getByLabel('Name', { exact: true })).toHaveValue('Synthetic choice');
    await save.getByLabel('Name', { exact: true }).fill('Synthetic saved run');
    await save.locator('[data-workflow-save-submit]').click();
    await expect(save).toHaveCount(0);

    const launch = page.getByRole('dialog', { name: 'Run Synthetic saved run', exact: true });
    await expect(launch).toBeVisible();
    await expect(launch.locator('[data-workflow-launch-context]')).toHaveAttribute('data-workflow-launch-context', 'saved');
    await launch.getByLabel('Folder', { exact: true }).fill(integration.executionDirs.project);
    const agent = launch.getByLabel('Agent', { exact: true });
    if (await agent.locator('option[value="shell"]').count()) await agent.selectOption('shell');
    await launch.locator('[data-workflow-preview]').click();
    const summary = launch.locator('[data-workflow-preview-summary]');
    await expect(summary).toContainText('choose');
    const start = launch.locator('[data-workflow-start]');
    await expect(start).toHaveText('Start live run');
    await expect(start).toBeEnabled();
    const runSurfaceId = await newSurfaceId(page, '[data-workflow-run-surface]', 'data-workflow-run-surface',
      () => start.click());
    await expect(launch).toHaveCount(0);
    const run = page.locator(`[data-workflow-run-surface="${runSurfaceId}"]`);
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'awaiting-decision', { timeout: 20_000 });
    await expect(run).toContainText('Live run');
    await expect(run.getByText('Draft test', { exact: true })).toHaveCount(0);
    const listed = (await runs()).runs;
    bunExpect(listed).toHaveLength(1);
    bunExpect(listed[0]).toMatchObject({ isDraftTest: false, name: 'Synthetic choice' });
    bunExpect(runSurfaceId).toBe(`workflow-run:${listed[0].runId}`);

    await run.locator('[data-workflow-node]').first().click();
    const actions = run.locator('[data-workflow-live-actions]');
    await actions.getByRole('radio', { name: 'yes', exact: true }).check();
    await actions.getByRole('button', { name: 'Record decision', exact: true }).click();
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
    const detail = await integration.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(listed[0].runId)}`);
    bunExpect(detail).toMatchObject({ result: 'yes', run: { status: 'completed', isDraftTest: false } });
    bunExpect(detail.trace).toHaveLength(1);
    bunExpect((await runs()).runs).toHaveLength(1);

    await page.locator(`[role="tab"][id$="-tab-${draftId}"]`).click();
    await expect(draft.locator('[data-workflow-save-status]')).toHaveText('Saved to workspace');
    await draft.locator('[data-workflow-save]').click();
    await expect(page.getByRole('dialog', { name: 'Save workflow' })).toHaveCount(0);
    const definitions = await integration.client.get<WorkflowDefinitionsResponse>('/api/v1/workflows/definitions');
    bunExpect(definitions.definitions).toMatchObject([{ name: 'Synthetic saved run', revision: 1 }]);
    const reopenedLibrary = await openWorkflowLibrary(page);
    await expect(reopenedLibrary.locator('[data-workflow-library-definition]').filter({ hasText: 'Synthetic saved run' })).toBeVisible();
    const runRow = reopenedLibrary.locator(`[data-workflow-library-run="${listed[0].runId}"]`);
    await expect(runRow).toBeVisible();
    await runRow.click();
    await expect(run).toBeVisible();
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('a bypass-permission action requires explicit consent before a live test starts', async () => {
  await withChromiumFixture('workflow-bypass-consent', async ({ page, integration, assertNoBrowserErrors }) => {
    const reviewer = integration.directAgents.openAi;
    const prompt = 'Write the synthetic consent note.';
    const source = `write = agent(name= "write",
  prompt = ${JSON.stringify(prompt)},
  model = ${JSON.stringify(reviewer.provider.model)},
  api_provider_id = ${JSON.stringify(reviewer.provider.providerId)},
  model_endpoint_id = ${JSON.stringify(reviewer.provider.endpointId)},
  permission_mode = "bypassPermissions")
async def run(wf, inputs):
    return (await wf.run(write, {}))["text"]
workflow(name="Synthetic bypass consent", run=run)
`;
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface',
      () => library.locator('[data-workflow-new]').click());
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    await replaceSource(page, draft, source);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

    await draft.locator('[data-workflow-test-draft]').click();
    const launch = page.getByRole('dialog', { name: 'Test draft as a live run' });
    await launch.getByLabel('Executor', { exact: true }).selectOption(integration.client.executorId);
    await launch.getByLabel('Folder', { exact: true }).fill(integration.executionDirs.project);
    const agent = launch.getByLabel('Agent', { exact: true });
    await expect(agent.locator(`option[value="${reviewer.agentId}"]`)).toHaveCount(1);
    await agent.selectOption(reviewer.agentId);
    await launch.locator('[data-workflow-preview]').click();
    const summary = launch.locator('[data-workflow-preview-summary]');
    await expect(summary).toContainText('write');
    await expect(summary.locator('[data-workflow-preview-permission="bypassPermissions"]')).toHaveCount(1);
    const consent = launch.getByRole('checkbox', { name: /allow every bypass-permission action/i });
    await expect(consent).toBeVisible();
    await expect(consent).not.toBeChecked();
    const start = launch.locator('[data-workflow-start]');
    await expect(start).toBeDisabled();
    await consent.check();
    await expect(start).toBeEnabled();
    await expect(start).toHaveText('Start live test');
    await consent.uncheck();
    await expect(start).toBeDisabled();
    await consent.check();
    await expect(start).toBeEnabled();
    const runSurfaceId = await newSurfaceId(page, '[data-workflow-run-surface]', 'data-workflow-run-surface',
      () => start.click());
    await expect(launch).toHaveCount(0);
    const run = page.locator(`[data-workflow-run-surface="${runSurfaceId}"]`);
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
    await expect(run).toContainText('Live run');
    await expect(run).toContainText('Draft test');
    const listed = (await runs()).runs;
    bunExpect(listed).toHaveLength(1);
    bunExpect(listed[0]).toMatchObject({ isDraftTest: true, name: 'Synthetic bypass consent' });
    const detail = await integration.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(listed[0].runId)}`);
    const requests = integration.fakeProviders.openAi.requests();
    bunExpect(requests).toMatchObject([{ body: { model: reviewer.provider.model } }]);
    bunExpect(requests[0]?.lastUserText).toContain(prompt);
    bunExpect(detail).toMatchObject({
      result: `echo:${requests[0]?.lastUserText}`,
      run: { status: 'completed', isDraftTest: true },
    });
    bunExpect(requests).toHaveLength(1);
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

test('logout clears local workflow drafts while saved workflows remain in the Library', async () => {
  await withChromiumFixture('workflow-owner-controls', async ({ page, integration }) => {
    const definition = await integration.client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic owner saved',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': CHOICE_SOURCE } },
    });
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    await expect(library.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();
    const draftId = await newSurfaceId(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface',
      () => library.locator('[data-workflow-new]').click());
    const draft = page.locator(`[data-workflow-editor-surface="${draftId}"]`);
    await replaceSource(page, draft, CHOICE_SOURCE);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect.poll(() => page.evaluate(() => Object.keys(localStorage)
      .filter((key) => key.startsWith('workflow_python_draft_v1_')).length)).toBeGreaterThan(0);
    const draftLibrary = await openWorkflowLibrary(page);
    await expect(draftLibrary.locator(`[data-workflow-library-draft="${draftIdOf(draftId)}"]`)).toBeVisible();

    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Authentication', exact: true }).click();
    await settings.getByRole('button', { name: 'Log out', exact: true }).click();
    const confirm = page.getByRole('dialog', { name: 'Log out of this browser?', exact: true });
    await confirm.getByRole('button', { name: 'Log out', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible();
    await expect.poll(() => page.evaluate(() => Object.keys(localStorage)
      .filter((key) => key.startsWith('workflow_python_draft_v1_')).length)).toBe(0);

    await page.getByLabel('Username', { exact: true }).fill(integration.garcon.credentials!.username);
    await page.getByLabel('Password', { exact: true }).fill(integration.garcon.credentials!.password);
    await page.getByRole('button', { name: 'Sign in', exact: true }).click();
    await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
    const reopenedLibrary = await openWorkflowLibrary(page);
    await expect(reopenedLibrary.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();
    await expect(reopenedLibrary.locator('[data-workflow-library-draft]')).toHaveCount(0);
    await expect(reopenedLibrary.locator('[data-workflow-new]')).toBeEnabled();
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 120_000);
