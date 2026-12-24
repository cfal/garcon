import { realpath } from 'node:fs/promises';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { isWorkflowModelSpec, WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect as bunExpect, test } from 'bun:test';
import { expect, type Locator, type Page, type Response } from 'playwright/test';
import type { WorkflowDecideRequest, WorkflowDefinition, WorkflowDefinitionResponse, WorkflowModelSpec, WorkflowRunDetail, WorkflowRunResponse, WorkflowRunsResponse, WorkflowSimulateResponse, WorkflowStartRequest } from '../../../contract/workflow-types.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { resultFromModelInput, setExecutorScriptRules } from '../../support/garcon-script.js';
import { withTimeout } from '../../support/deferred.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';
import { importAndLaunchRemoteWorkflow, remoteWorkflowBrowserOptions } from '../../support/workflow-browser-scenarios.js';
import { chooseWorkflowModel, configureLaunch, editorSurface, liveActions, openLaunchDefaults, openLiveRunById, openNewWorkflow, openWorkflowLibrary, recordLiveDecision, refreshLaunchPreview, runSurface, saveAndRun, savedRow, selectLaunchExecutor, showSimulationPane } from '../../support/workflow-browser.js';

const CHOICE_SOURCE = `async def run(wf, inputs):
    return (await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}, {"id": "no"}]))["choice"]
workflow(name="Synthetic choice", run=run)
`;

async function openWorkspace(page: Page, baseUrl: string, chatId?: string): Promise<void> {
  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(chatId ? `${baseUrl}/chat/${chatId}` : baseUrl);
  const setup = page.getByRole('dialog', { name: 'Setup' });
  if (await setup.isVisible({ timeout: 2_000 }).catch(() => false)) {
    await setup.getByRole('button', { name: 'Close', exact: true }).last().click();
  }
  if (!chatId) await dismissNewChatLanding(page);
  await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
}

async function startSavedRun(launch: Locator, action: 'Run' | 'Run with bypass'): Promise<Locator> {
  const page = launch.page();
  const start = launch.locator('[data-workflow-start]');
  await expect(start).toHaveText(action);
  const [reply] = await Promise.all([
    page.waitForResponse(response => response.request().method() === 'POST'
      && new URL(response.url()).pathname === '/api/v1/workflows/runs'),
    start.click(),
  ]);
  bunExpect(reply.ok()).toBe(true);
  const request: WorkflowStartRequest = reply.request().postDataJSON();
  const { run }: WorkflowRunResponse = await reply.json();
  bunExpect(request.confirmBypass).toBe(action === 'Run with bypass');
  bunExpect(run.published).toEqual(request.source.published);
  bunExpect(run.runId).toMatch(/^\d{16}$/);
  await expect(launch).toHaveCount(0);
  await expect(page.locator('[data-workflow-editor-surface]')).toHaveCount(0);
  return runSurface(page, `workflow-run:${run.runId}`);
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

function isDecision(response: Response): boolean {
  return response.request().method() === 'POST'
    && new URL(response.url()).pathname === '/api/v1/workflows/runs/decide';
}

async function showLiveActions(surface: Locator, operationId: string): Promise<Locator> {
  const actions = liveActions(surface, operationId);
  if (!await actions.isVisible()) await surface.locator(`[data-workflow-decision="${operationId}"]`).click();
  await expect(actions).toBeVisible();
  return actions;
}

async function nodeIds(scope: Locator): Promise<string[]> {
  return scope.locator('[data-workflow-node]').evaluateAll((nodes) =>
    nodes.map((node) => node.getAttribute('data-workflow-node') ?? ''));
}

test('a browser imports a workflow and starts its saved revision on that worker', async () => {
  await withChromiumFixture('workflow-editor-remote-launch', async ({ page, integration }) => {
    await importAndLaunchRemoteWorkflow(page, integration);
  }, undefined, remoteWorkflowBrowserOptions);
}, 180_000);

async function prepareSimulation(page: Page, baseUrl: string, source: string) {
  await openWorkspace(page, baseUrl);
  const draft = editorSurface(page, await openNewWorkflow(page));
  await replaceSource(page, draft, source);
  await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
  await showSimulationPane(draft);
  const simulation = draft.locator('[data-workflow-simulation]');
  for (let remaining = await simulation.getByRole('button', { name: 'Remove', exact: true }).count(); remaining > 0; remaining -= 1) {
    await simulation.getByRole('button', { name: 'Remove', exact: true }).first().click();
  }
  return { draft, simulation };
}

async function simulateWithButton(button: Locator): Promise<WorkflowSimulateResponse> {
  const [response] = await Promise.all([
    button.page().waitForResponse(reply => reply.request().method() === 'POST'
      && new URL(reply.url()).pathname === '/api/v1/workflows/simulate'),
    button.click(),
  ]);
  bunExpect(response.ok()).toBe(true);
  return response.json();
}

test('direct workflow calls simulate with untouched receipt and turn defaults on long branches', async () => {
  await withChromiumFixture('workflow-direct-simulation', async ({ page, integration, assertNoBrowserErrors }) => {
    const outer = 'project_validation_with_independent_review_and_follow_up';
    const inner = 'shell_checks_and_conversation_with_the_assigned_reviewer';
    const source = `async def run(wf, inputs):
    async def review(branch):
        command_receipt = await branch.run_shell("echo synthetic", name="check")
        checked = await branch.get_turn(command_receipt, name="checked")
        chat = await branch.start_chat("Review the checks.", name="review")
        answer = await branch.get_turn(chat, name="answer")
        follow = await branch.resume_chat(chat["chat_id"], "Summarize.", name="follow")
        summary = await branch.get_turn(follow, name="summary")
        return [checked["exit_code"], answer["status"], summary["status"]]

    async def validate(branch):
        return await branch.parallel({"${inner}": review})

    return await wf.parallel({"${outer}": validate})

workflow(name="Synthetic direct calls", run=run)`;
    const { simulation } = await prepareSimulation(page, integration.garcon.baseUrl, source);
    let result = await simulateWithButton(simulation.locator('[data-workflow-simulate]'));
    const actions = ['check', 'checked', 'review', 'answer', 'follow', 'summary'];
    for (const actionId of actions) {
      bunExpect(result.status).toBe('awaiting-fixture');
      bunExpect(result.pending).toMatchObject([{ actionId }]);
      const { operationId } = result.pending[0];
      bunExpect(operationId.length).toBeGreaterThan(106);
      const form = simulation.locator(`[data-workflow-pending] [data-workflow-fixture-form$="-pending-${operationId}"]`);
      result = await simulateWithButton(form.getByRole('button', { name: 'Add response and continue', exact: true }));
    }
    bunExpect(result.status).toBe('completed');
    bunExpect(result.unusedFixtures).toEqual([]);
    bunExpect(result.result).toEqual({ [outer]: { [inner]: [0, 'completed', 'completed'] } });
    const receipts = result.trace.flatMap(step => step.receipt ? [step.receipt] : []);
    bunExpect(receipts.map(item => item.kind)).toEqual(['shell', 'chat', 'chat']);
    bunExpect(new Set(receipts.map(item => item.receiptId)).size).toBe(3);
    bunExpect(receipts[1].chatId).not.toBe(receipts[0].chatId);
    bunExpect(receipts[2].chatId).toBe(receipts[1].chatId);
    bunExpect(receipts[2].turnId).not.toBe(receipts[1].turnId);
    bunExpect(result.trace.filter(step => step.kind === 'get_turn').map(step => step.turn)).toMatchObject(
      receipts.map(({ kind, chatId, turnId }) => ({ kind, chatId, turnId, status: 'completed' })),
    );
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Complete');
    await expect(simulation.locator('[data-workflow-pending]')).toHaveCount(0);
    bunExpect((await integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toHaveLength(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('a decision-only draft simulates without launching', async () => {
  await withChromiumFixture('workflow-editor-live-gate', async ({ page, integration, assertNoBrowserErrors }) => {
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    const { draft, simulation } = await prepareSimulation(page, integration.garcon.baseUrl, CHOICE_SOURCE);
    await simulation.locator('[data-workflow-simulate]').click();
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Awaiting scenario response');
    await answerPendingChoice(simulation, 'yes');
    await expect(simulation.locator('[data-workflow-simulation-status]')).toContainText('Complete');
    const simulatedNodes = await nodeIds(simulation);
    bunExpect(simulatedNodes).toHaveLength(1);
    await simulation.locator('[data-workflow-node]').first().click();
    await simulation.locator('[data-workflow-simulation-summary]').getByText('Details', { exact: true }).click();
    const inspector = simulation.locator('[data-workflow-inspector]');
    await expect(inspector).toBeVisible();
    await expect(inspector).toContainText('Simulation');
    await expect(simulation.getByRole('button', { name: 'Open chat' })).toHaveCount(0);
    bunExpect((await runs()).runs).toHaveLength(0);
    await draft.getByRole('tab', { name: 'Editor', exact: true }).click();
    await expect(draft.locator('[data-workflow-save]')).toBeEnabled();
    await expect(draft.locator('[data-workflow-test-draft]')).toHaveCount(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('Run on an unsaved draft saves a linked workflow and launches the saved selection', async () => {
  await withChromiumFixture('workflow-save-and-run', async ({ page, integration, assertNoBrowserErrors }) => {
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    await openWorkspace(page, integration.garcon.baseUrl);
    const draft = editorSurface(page, await openNewWorkflow(page));
    await replaceSource(page, draft, CHOICE_SOURCE);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    const launch = await saveAndRun(draft, 'Synthetic saved run');
    await expect(launch.locator('[data-workflow-launch-folder], [data-workflow-launch-model], [data-workflow-launch-agent]')).toHaveCount(0);
    const summary = launch.locator('[data-workflow-preview-summary]');
    await expect(summary).toBeVisible({ timeout: 15_000 });
    await expect(summary.locator('summary').filter({ hasText: 'choose' })).toContainText('You');
    await summary.getByText('Run details', { exact: true }).click();
    await expect(summary.getByText('No launch limit', { exact: true })).toBeVisible();
    const run = await startSavedRun(launch, 'Run');
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'awaiting-decision', { timeout: 20_000 });
    await expect(run.getByText('Draft test', { exact: true })).toHaveCount(0);
    const listed = (await runs()).runs;
    bunExpect(listed).toHaveLength(1);
    bunExpect(listed[0]).toMatchObject({ published: { revision: 1 } });
    await expect(run).toHaveAttribute('data-workflow-run-surface', `workflow-run:${listed[0].runId}`);

    await expect(run.getByRole('heading', { level: 2, name: listed[0].name, exact: true })).toBeVisible();
    const actions = run.locator('[data-workflow-live-actions]');
    await expect(actions.getByRole('heading', { name: 'Continue?', exact: true })).toBeVisible();
    const record = actions.getByRole('button', { name: 'Record decision', exact: true });
    await expect(actions.getByRole('radio', { checked: true })).toHaveCount(0);
    await expect(record).toBeDisabled();
    await actions.getByRole('radio', { name: 'yes', exact: true }).check();
    await expect(record).toBeEnabled();
    await record.click();
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
    const detail = await integration.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(listed[0].runId)}`);
    bunExpect(detail).toMatchObject({ result: 'yes', run: { status: 'completed', published: listed[0].published } });
    bunExpect(detail.trace).toHaveLength(1);
    bunExpect((await runs()).runs).toHaveLength(1);

    const reopenedLibrary = await openWorkflowLibrary(page);
    const identity = listed[0].published!;
    bunExpect(identity.revision).toBe(1);
    await savedRow(reopenedLibrary, identity.definitionId).getByRole('button', { name: 'View runs' }).click();
    await expect(reopenedLibrary).toHaveCount(0);
    await expect(page.locator('[data-slot="active-search-banner"] button').first())
      .toHaveAttribute('aria-label', `Search chats: workflow:id:${identity.definitionId}`);
    await expect(page.locator(`[data-sidebar-workflow-run="${listed[0].runId}"]`)).toBeVisible();
    assertNoBrowserErrors();
  });
}, 180_000);

test('the starter takes typed feedback through a native fork to an approved result from the browser', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withChromiumFixture('workflow-starter-revision-loop', async ({ page, integration, assertNoBrowserErrors }) => {
      const { client, executionDirs } = integration;
      const [firstDraft, revisedDraft] = ['DRAFT_FIRST', 'DRAFT_REVISED'];
      const feedback = 'Synthetic edits for the first draft';
      const runs = () => client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
      bunExpect((await runs()).runs).toHaveLength(0);
      await openWorkspace(page, integration.garcon.baseUrl);
      const draft = editorSurface(page, await openNewWorkflow(page));
      await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
      const launch = await saveAndRun(draft, 'Synthetic starter review');
      await launch.getByRole('textbox', { name: /^topic\b/ }).fill('Synthetic release topic');
      await configureLaunch(launch, {
        executorId: client.executorId, projectPath: executionDirs.project, agentId: 'claude',
      });
      environment.model.scriptTurn([claudeText(firstDraft)]);
      await startSavedRun(launch, 'Run');
      const [{ runId }] = (await runs()).runs;
      const surface = runSurface(page, `workflow-run:${runId}`);
      const question = (occurrence: number) => waitForRunDetail(integration, runId, (value) =>
        value.pending.some((item) => item.actionId === 'review' && item.occurrence === occurrence));

      const first = (await question(1)).pending[0]!;
      bunExpect(first.prompt).toContain(firstDraft);
      await expect(surface.locator('[data-workflow-run-status="awaiting-decision"]')).toBeVisible();
      const review = await showLiveActions(surface, first.operationId);
      await expect(review.getByRole('heading', { level: 4 }).filter({ hasText: firstDraft })).toBeVisible();

      environment.model.scriptTurn([claudeText(revisedDraft)]);
      await review.getByRole('radio', { name: 'changes_requested', exact: true }).check();
      await review.getByRole('textbox', { name: 'feedback (text)', exact: true }).fill(feedback);
      const [recorded] = await Promise.all([
        page.waitForResponse(isDecision),
        review.getByRole('button', { name: 'Record decision', exact: true }).click(),
      ]);
      bunExpect(recorded.ok(), await recorded.text()).toBe(true);
      const decision: WorkflowDecideRequest = recorded.request().postDataJSON();
      bunExpect(Object.keys(decision).sort()).toEqual(['choice', 'fields', 'operationId', 'requestId', 'runId']);
      bunExpect(decision).toMatchObject({
        runId, operationId: first.operationId, choice: 'changes_requested', fields: { feedback },
      });

      const second = (await question(2)).pending.find((item) => item.occurrence === 2)!;
      bunExpect(second.prompt).toContain(revisedDraft);
      bunExpect(second.operationId).not.toBe(first.operationId);
      const requests = environment.model.requests();
      bunExpect(requests).toHaveLength(2);
      const forkInput = claudeModelInputText(requests[1]!);
      bunExpect(forkInput).toContain(feedback);
      bunExpect(forkInput).toContain(firstDraft);
      const approval = await showLiveActions(surface, second.operationId);
      await expect(approval.getByRole('heading', { level: 4 }).filter({ hasText: revisedDraft })).toBeVisible();
      await recordLiveDecision(approval, 'approved');

      const done = await waitForRunDetail(integration, runId, (value) => value.run.status === 'completed');
      bunExpect(done.trace.map((operation) => [operation.actionId, operation.kind])).toEqual([
        ['write', 'agent'], ['review', 'user_decision'], ['fix', 'fork'], ['review', 'user_decision'],
      ]);
      const [draftChat, , revisionChat] = done.trace.map((operation) => operation.attempts[0]?.chatId);
      bunExpect(draftChat).toBeDefined();
      bunExpect(revisionChat).not.toBe(draftChat);
      bunExpect(done).toMatchObject({ pending: [], result: { text: revisedDraft }, budget: { launchesUsed: 2 } });
      bunExpect((await runs()).runs.map((run) => run.runId)).toEqual([runId]);
      await expect(surface.locator('[data-workflow-run-status="completed"]')).toBeVisible();
      await expect(surface.locator('[data-workflow-result]')).toContainText(revisedDraft);
      environment.model.assertSettled();
      assertNoBrowserErrors();
    }, undefined, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 180_000);

test('a workflow keeps writer and reviewer choices separate without changing saved prefills', async () => {
  await withChromiumFixture('workflow-role-models', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, executionDirs, directAgents, fakeProviders } = integration;
    const name = 'Synthetic two-role review';
    const task = 'Summarize the patch.\n\nCheck the revised tests.';
    const source = `async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Synthetic drafting step", name="write", model=inputs["author"], data={"task": inputs["task"]})
    review = await wf.start_chat_blocking("Synthetic review step", name="review", model=inputs["reviewer"], data={"draft": draft["text"]})
    return {"task": inputs["task"], "review": review["text"]}
workflow(name="${name}", inputs={"task": "text", "author": "model", "reviewer": "model"}, run=run)`;
    const route = ({ agentId, provider }: typeof directAgents.openAi): WorkflowModelSpec => ({
      kind: 'model', executorId: client.executorId, thinkingMode: 'none',
      agentId, model: provider.model, apiProviderId: provider.providerId, modelEndpointId: provider.endpointId,
    });
    const author = route(directAgents.openAi);
    const reviewer = route(directAgents.anthropic);
    const base = '/api/v1/workflows';
    const saved = await client.post<WorkflowDefinition>(`${base}/definitions/publish`, {
      definitionId: crypto.randomUUID(), requestId: crypto.randomUUID(), name,
      bundle: { ...singleFileWorkflowBundle(source), runDefaults: { inputDefaults: { reviewer: { ...author, thinkingMode: null } } } },
    });
    const published = { definitionId: saved.definitionId, revision: saved.revision };
    await openWorkspace(page, integration.garcon.baseUrl);
    const launch = page.getByRole('dialog', { name: `Run ${name}`, exact: true });
    const open = async () => {
      const library = await openWorkflowLibrary(page);
      await savedRow(library, saved.definitionId).getByRole('button', { name: 'Run', exact: true }).click();
      await expect(launch).toBeVisible();
      await openLaunchDefaults(launch);
      await selectLaunchExecutor(launch, client.executorId);
    };
    await open();
    const writerField = launch.locator('[data-workflow-model-input="author"]');
    const reviewField = launch.locator('[data-workflow-model-input="reviewer"]');
    const trigger = '[data-slot="model-selector-trigger"]';
    const start = launch.getByRole('button', { name: 'Run', exact: true });
    await expect(launch.locator('[data-workflow-launch-model]')).toHaveCount(0);
    await expect(reviewField.locator(trigger)).toContainText('Integration Echo');
    await expect(start).toBeDisabled();

    phase('checking the compact role picker and preserving the saved reviewer on dismissal');
    await page.setViewportSize({ width: 390, height: 844 });
    await reviewField.locator(trigger).click();
    const compact = page.locator('[data-slot="model-selector-compact"]');
    await expect(compact).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(compact).toBeHidden();
    await expect(reviewField.locator(trigger)).toContainText('Integration Echo');
    await page.setViewportSize({ width: 1600, height: 900 });

    phase('selecting distinct models and entering a multiline task');
    const projectPath = await realpath(executionDirs.project);
    await launch.locator('[data-workflow-launch-folder]').fill(projectPath);
    const input = launch.getByRole('textbox', { name: /^task\b/i });
    await input.fill(task);
    await expect(input).toHaveValue(task);
    await chooseWorkflowModel(reviewField, {
      agent: /^Anthropic\b/, provider: 'Integration Fake Anthropic', model: 'Integration Anthropic Echo',
    });
    await expect(start).toBeDisabled();
    await chooseWorkflowModel(writerField, {
      agent: /^Chat Completions\b/, provider: 'Integration Fake OpenAI', model: 'Integration Echo',
    });
    await expect(reviewField.locator(trigger)).toContainText('Integration Anthropic Echo');
    await expect(start).toBeEnabled({ timeout: 15_000 });
    const { request, preview } = await refreshLaunchPreview(launch);
    bunExpect(request.source).toEqual({ published });
    bunExpect(request.target).toMatchObject({ executorId: client.executorId, projectPath });
    bunExpect(request.target.modelSpec).toBeUndefined();
    bunExpect(request.inputs).toMatchObject({ task, author, reviewer });
    bunExpect(isWorkflowModelSpec(request.inputs.author)).toBe(true);
    bunExpect(isWorkflowModelSpec(request.inputs.reviewer)).toBe(true);
    bunExpect(preview.bundleDigest).toBe(saved.bundleDigest);
    const steps = [['write', author], ['review', reviewer]] as const;
    await expect(launch.getByText('Model Chosen later', { exact: true })).toHaveCount(steps.length);
    for (const [actionId] of steps) {
      bunExpect(preview.actions.find(action => action.actionId === actionId)).toMatchObject({
        dynamicModel: true, executorId: client.executorId, projectPath,
      });
    }
    bunExpect(fakeProviders.openAi.requests()).toHaveLength(0);
    bunExpect(fakeProviders.anthropic.requests()).toHaveLength(0);
    const [reply] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname === `${base}/runs`),
      start.click(),
    ]);
    bunExpect(reply.ok()).toBe(true);
    const sent: WorkflowStartRequest = reply.request().postDataJSON();
    bunExpect(sent.inputs).toEqual(request.inputs);
    bunExpect(sent.target).toEqual(request.target);
    bunExpect(sent.previewDigest).toBe(preview.previewDigest);
    const { run }: WorkflowRunResponse = await reply.json();
    await expect(runSurface(page, `workflow-run:${run.runId}`)).toBeVisible();
    const detail = await waitForRunDetail(integration, run.runId, value => value.run.status === 'completed');
    bunExpect(detail.run).toMatchObject({ runId: run.runId, published, bundleDigest: saved.bundleDigest });
    bunExpect(detail.inputs).toEqual(request.inputs);
    for (const [actionId, model] of steps) {
      const chatId = detail.trace.find(step => step.actionId === actionId)?.attempts[0]?.chatId;
      if (!chatId) throw new Error(`Missing chat for ${actionId}`);
      const { chat } = await client.getChatSnapshot(chatId, 0);
      bunExpect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
      bunExpect(chat).toMatchObject({
        agentId: model.agentId, model: model.model, apiProviderId: model.apiProviderId, modelEndpointId: model.modelEndpointId, projectPath,
      });
    }
    bunExpect(fakeProviders.openAi.requests()).toMatchObject([{ body: { model: author.model } }]);
    bunExpect(fakeProviders.anthropic.requests()).toMatchObject([{ body: { model: reviewer.model } }]);
    bunExpect(detail.result).toMatchObject({ task });
    const head = await client.get<WorkflowDefinitionResponse>(`${base}/definitions/detail?id=${saved.definitionId}`);
    bunExpect(head.definition).toEqual(saved);
    await open();
    await expect(reviewField.locator(trigger)).toContainText('Integration Echo');
    assertNoBrowserErrors();
  });
}, 180_000);

test('the step inherits the selected launch model and only Run with bypass authorizes it', async () => {
  await withChromiumFixture('workflow-bypass-consent', async ({ page, integration, assertNoBrowserErrors }) => {
    const reviewer = integration.directAgents.openAi;
    const prompt = 'Write the synthetic consent note.';
    const source = `async def run(wf, inputs):
    return (await wf.start_chat_blocking(${JSON.stringify(prompt)}, name="write", permission_mode="bypassPermissions"))["text"]
workflow(name="Synthetic bypass consent", run=run)
`;
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    await openWorkspace(page, integration.garcon.baseUrl);
    const draft = editorSurface(page, await openNewWorkflow(page));
    await replaceSource(page, draft, source);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

    const launch = await saveAndRun(draft, 'Synthetic bypass consent');
    const summary = await configureLaunch(launch, {
      executorId: integration.client.executorId, projectPath: integration.executionDirs.project, agentId: reviewer.agentId,
      modelChoice: { agent: /^Chat Completions\b/, provider: 'Integration Fake OpenAI', model: 'Integration Echo' },
    });
    const { model, providerId: apiProviderId, endpointId: modelEndpointId } = reviewer.provider;
    const modelSelection = { model, apiProviderId, modelEndpointId };
    const canonicalProject = await realpath(integration.executionDirs.project);
    const { request, preview } = await refreshLaunchPreview(launch);
    bunExpect(request.target).toMatchObject({
      executorId: integration.client.executorId, projectPath: integration.executionDirs.project,
      modelSpec: { kind: 'model', executorId: integration.client.executorId, agentId: reviewer.agentId, ...modelSelection, thinkingMode: 'none' },
    });
    bunExpect(preview.actions).toMatchObject([{
      actionId: 'write', agentId: reviewer.agentId, ...modelSelection, permissionMode: 'bypassPermissions',
      executorId: request.target.executorId, projectPath: canonicalProject,
    }]);
    await expect(summary.locator('[data-workflow-preview-permission="bypassPermissions"]')).toBeVisible();
    await summary.locator('summary').filter({ hasText: 'write' }).click();
    await expect(summary.locator('[data-workflow-step-kind]')).toBeVisible();
    await expect(summary.getByText(`Model ${reviewer.provider.model}`)).toBeVisible();
    const consent = launch.getByRole('checkbox', { name: /allow every bypass-permission action/i });
    await expect(consent).toHaveCount(0);
    bunExpect((await runs()).runs).toHaveLength(0);
    bunExpect(integration.fakeProviders.openAi.requests()).toHaveLength(0);
    const [start, run] = await Promise.all([
      page.waitForRequest(request => request.method() === 'POST'
        && new URL(request.url()).pathname === '/api/v1/workflows/runs'),
      startSavedRun(launch, 'Run with bypass'),
    ]);
    bunExpect(start.postDataJSON()).toMatchObject({ target: request.target, previewDigest: preview.previewDigest });
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
    await expect(run.getByRole('heading', { level: 2, name: 'Synthetic bypass consent', exact: true })).toBeVisible();
    const listed = (await runs()).runs;
    bunExpect(listed).toHaveLength(1);
    bunExpect(listed[0]).toMatchObject({ published: { revision: 1 }, name: 'Synthetic bypass consent' });
    const detail = await integration.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(listed[0].runId)}`);
    const chatId = detail.trace[0]?.attempts[0]?.chatId;
    if (!chatId) throw new Error('Missing workflow agent chat');
    const snapshot = await integration.client.getChatSnapshot(chatId, 0);
    bunExpect(effectiveExecutorId(snapshot.chat.executorId)).toBe(request.target.executorId);
    bunExpect(snapshot.chat).toMatchObject({ projectPath: canonicalProject, agentId: reviewer.agentId, ...modelSelection });
    const requests = integration.fakeProviders.openAi.requests();
    bunExpect(requests).toMatchObject([{ body: { model: reviewer.provider.model } }]);
    bunExpect(requests[0]?.lastUserText).toContain(prompt);
    bunExpect(detail).toMatchObject({
      result: `echo:${requests[0]?.lastUserText}`,
      run: { status: 'completed', published: { revision: 1 } },
    });
    bunExpect(requests).toHaveLength(1);
    assertNoBrowserErrors();
  });
}, 180_000);

for (const [path, response, decision] of [
  ['blocking', 'Script only', 'Deny'],
  ['blocking', 'Script only', 'Allow once'],
  ['blocking', 'text plus Script', 'Deny'],
  ['blocking', 'text plus Script', 'Allow once'],
  ['receipt', 'Script only', 'Allow once'],
  ['resume', 'Script only', 'Allow once'],
] as const) {
  const scenario = path === 'blocking' ? response : path === 'receipt' ? 'start_chat then get_turn' : 'resume_chat_blocking';
  test(`manual workflow agents wait for Script approval and follow-up · ${scenario} · ${decision}`, async () => {
    await withChromiumFixture(`workflow-script-approval-${scenario.replaceAll(' ', '-')}-${decision.replaceAll(' ', '-')}`, async ({ page, integration, assertNoBrowserErrors }) => {
      const { client, directAgents, fakeProviders, executionDirs } = integration;
      await setExecutorScriptRules(integration, { read_chat: 'ask' });
      const agent = directAgents.openAi;
      async function seedChat(content: string) {
        const chatId = integration.newChatId();
        const turn = await client.startDirectChat({ chatId, content, projectPath: executionDirs.project, agent });
        await client.waitForTurnTerminal(chatId, turn.turnId);
        return { chatId, turnId: turn.turnId };
      }
      const { chatId: target } = await seedChat('Synthetic context');
      const existing = path === 'resume' ? await seedChat('Unrelated conversation') : undefined;
      const body = existing
        ? `return (await wf.resume_chat_blocking("${existing.chatId}", "Synthetic context request", name="read"))["text"]`
        : path === 'receipt'
          ? `receipt = await wf.start_chat("Synthetic context request", name="read")
    return (await wf.get_turn(receipt, name="answer"))["text"]`
          : 'return (await wf.start_chat_blocking("Synthetic context request", name="read"))["text"]';
      const source = await saveWorkflowSource(client, {
        ...singleFileWorkflowBundle(`async def run(wf, inputs):
    ${body}
workflow(name="Synthetic approval", run=run)`),
        runDefaults: {
          permissionMode: 'default',
          modelSpec: {
            kind: 'model', executorId: client.executorId, thinkingMode: null, agentId: agent.agentId, model: agent.provider.model,
            apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
          },
        },
      });
      const held = fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.includes('Synthetic context request') });
      const followUp = fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      const run = await startWorkflowWithoutBypass(client, {
        source, inputs: {}, budget: {},
        target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: agent.agentId },
      });
      await withTimeout(held.received, 20_000, () => 'Workflow agent did not request its completion');
      const watchRun = decision === 'Allow once';
      if (watchRun) {
        await openWorkspace(page, integration.garcon.baseUrl, target);
        await openLiveRunById(page, run.runId);
      }
      const surface = runSurface(page, `workflow-run:${run.runId}`);
      const runRow = page.locator(`[data-sidebar-workflow-run="${run.runId}"]`);
      const attention = runRow.locator('[data-sidebar-workflow-attention="approvals"]');
      const openAgent = surface.getByRole('button', { name: /^Open chat · / });
      if (watchRun) {
        await expect(surface.locator('[data-workflow-run-status="running"]')).toBeVisible();
        await expect(openAgent).toHaveCount(0);
        await expect(attention).toHaveCount(0);
        const runningSpinner = runRow.locator('.chat-processing-spinner').first();
        const chatTimestamp = page.locator(
          `[data-sidebar-virtual-row="${target}"] [data-slot="sidebar-chat-timestamp-badge"]`,
        );
        await page.mouse.move(0, 0);
        await expect(runningSpinner.locator('svg')).toHaveCount(1);
        await expect.poll(() => Promise.all([runningSpinner, chatTimestamp].map(item =>
          item.evaluate(node => node.checkVisibility({ opacityProperty: true, visibilityProperty: true })),
        ))).toEqual([true, true]);
        await expect.poll(async () => Math.abs(
          await runningSpinner.locator('..').evaluate(node => node.getBoundingClientRect().right)
            - await chatTimestamp.evaluate(node => node.getBoundingClientRect().right),
        )).toBeLessThanOrEqual(2);
      }
      const detail = await waitForRunDetail(integration, run.runId, value =>
        Boolean(value.trace[0]?.receipt) && (path !== 'receipt' || value.trace.some(step => step.kind === 'get_turn')));
      const receipt = detail.trace[0].receipt!;
      const { chatId } = receipt;
      bunExpect(receipt).toMatchObject({ kind: 'chat', delivery: 'started' });
      if (existing) {
        bunExpect(chatId).toBe(existing.chatId);
        bunExpect(receipt.turnId).not.toBe(existing.turnId);
      }
      const chatRow = page.locator(`[data-sidebar-virtual-row="${chatId}"]`);
      const chatAttention = chatRow.locator('[data-slot="chat-activity-indicator"][data-status="pending-user-action"]');
      const openSidebarChat = async () => {
        await chatRow.locator('[data-slot="chat-summary-header"]').click();
        await expect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
      };
      const prefix = response === 'Script only' ? '' : 'Checking context.\n';
      bunExpect(held.releaseText(`${prefix}<garcon-script>return read_chat("${target}")</garcon-script>`)).toBe(true);
      if (watchRun) {
        await expect(openAgent).toBeVisible({ timeout: 15_000 });
        await expect(chatAttention).toBeVisible({ timeout: 15_000 });
        await expect(attention).toBeVisible({ timeout: 15_000 });
        await expect(attention).toHaveAttribute('title', /awaiting approval/);
        await page.mouse.move(0, 0);
        const approvalIcon = attention.locator('svg').first();
        const chatIcon = chatAttention.locator('svg').first();
        await expect(attention.locator('svg')).toHaveCount(1);
        await expect(attention.locator('span[aria-hidden="true"]')).toHaveCount(0);
        await expect.poll(() => Promise.all([attention, chatAttention].map(item =>
          item.evaluate(node => node.checkVisibility({ opacityProperty: true, visibilityProperty: true })),
        ))).toEqual([true, true]);
        await expect.poll(async () => {
          const style = (svg: SVGElement) => ({
            markup: svg.innerHTML,
            width: getComputedStyle(svg).width,
            height: getComputedStyle(svg).height,
            color: getComputedStyle(svg).color,
          });
          const [left, right] = await Promise.all([
            approvalIcon.evaluate(style), chatIcon.evaluate(style),
          ]);
          return left.markup === right.markup && left.width === right.width
            && left.height === right.height && left.color === right.color;
        }).toBe(true);
        await expect.poll(async () => {
          const [iconBox, chatBox, badgeBox] = await Promise.all([
            approvalIcon.boundingBox(), chatIcon.boundingBox(), attention.boundingBox(),
          ]);
          if (!iconBox || !chatBox || !badgeBox) return false;
          return Math.abs(iconBox.x + iconBox.width - (chatBox.x + chatBox.width)) <= 2
            && badgeBox.width - iconBox.width <= 8;
        }).toBe(true);
        await expect(runRow.locator('.chat-processing-spinner')).toBeHidden();
        await expect(surface.locator('[data-workflow-run-status="running"]')).toBeVisible();
        await expect(surface.locator('[data-workflow-decision]')).toHaveCount(0);
        await openAgent.click();
        await expect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
      } else {
        await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      }
      const feed = page.locator('[data-chat-feed-content]').filter({ visible: true });
      const approval = feed.getByText('Script approval required', { exact: true });
      await expect(approval).toBeVisible({ timeout: 15_000 });
      if (watchRun) {
        await openLiveRunById(page, run.runId);
        await expect(openAgent).toBeVisible({ timeout: 15_000 });
        await openSidebarChat();
        await expect(approval).toBeVisible({ timeout: 15_000 });
      }
      const readRun = () => client.get<WorkflowRunDetail>(`/api/v1/workflows/runs/detail?runId=${run.runId}`);
      const waiting = await readRun();
      bunExpect(waiting.pending).toEqual([]);
      const [reply] = await Promise.all([
        page.waitForResponse(response => response.request().method() === 'POST'
          && new URL(response.url()).pathname === '/api/v1/chats/script-permissions/decision'),
        feed.getByRole('button', { name: decision, exact: true }).click(),
      ]);
      bunExpect(reply.ok()).toBe(true);
      bunExpect(reply.request().postDataJSON()).toMatchObject({ chatId, decision: decision === 'Deny' ? 'deny' : 'allow-once' });
      const failed = decision === 'Deny';
      const request = await withTimeout(followUp.received, 20_000, () => 'Missing Script-result follow-up');
      const continuing = await readRun();
      await expect(approval).toHaveCount(0);
      if (watchRun) {
        await expect(runRow).toBeVisible();
        await expect(attention).toHaveCount(0);
        await expect(chatRow).toBeVisible();
        await expect(chatAttention).toHaveCount(0);
        await openLiveRunById(page, run.runId);
        await expect(surface.locator('[data-workflow-run-status="running"]')).toBeVisible();
        await expect(openAgent).toHaveCount(0);
        await openSidebarChat();
      }
      const finalText = `Synthetic final answer after ${decision} for ${response}`;
      bunExpect(followUp.releaseText(finalText)).toBe(true);
      bunExpect(resultFromModelInput(request.lastUserText)).toMatchObject(
        failed ? { status: 'error', error: { code: 'USER_DENIED' } } : { status: 'ok' },
      );
      await feed.getByRole('button', { name: failed ? 'Execute garcon-script Script failed' : 'Execute garcon-script', exact: true }).first().click();
      if (failed) await expect(feed.locator('[data-garcon-script-result="error"]')).toContainText('USER_DENIED');
      else await expect(feed.locator('[data-garcon-script-result="ok"]')).toBeVisible();
      const settled = await waitForRunDetail(integration, run.runId, value => value.run.status !== 'running');
      bunExpect({
        waiting: waiting.run.status,
        continuing: continuing.run.status,
        settled: settled.run.status,
        result: settled.result,
      }).toEqual({ waiting: 'running', continuing: 'running', settled: 'completed', result: finalText });
      const submission = {
        actionId: 'read', status: 'completed', receipt,
        attempts: [existing ? { status: 'completed' } : { chatId, status: 'completed' }],
      };
      bunExpect(settled.trace).toMatchObject(path === 'receipt' ? [
        { ...submission, kind: 'start-agent' },
        { kind: 'get_turn', status: 'completed', data: { receipt }, turn: { chatId, turnId: receipt.turnId, text: finalText } },
      ] : [{ ...submission, kind: existing ? 'resume_agent' : 'agent' }]);
      bunExpect(fakeProviders.openAi.requests().filter(item => item.lastUserText.startsWith('<garcon-script-result>'))).toHaveLength(1);
      bunExpect(settled.budget.launchesUsed).toBe(1);
      assertNoBrowserErrors();
    });
  }, 180_000);
}

test('logout clears local workflow drafts while saved workflows remain in the Library', async () => {
  await withChromiumFixture('workflow-owner-controls', async ({ page, integration }) => {
    const definition = await integration.client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic owner saved',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': CHOICE_SOURCE } },
    });
    await openWorkspace(page, integration.garcon.baseUrl);
    const library = await openWorkflowLibrary(page);
    await expect(library.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();
    await library.locator('[data-workflow-new]').click();
    const draft = page.locator('[data-workflow-editor-surface]');
    const draftId = (await draft.getAttribute('data-workflow-editor-surface'))!;
    await replaceSource(page, draft, CHOICE_SOURCE);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect.poll(() => page.evaluate(() => Object.keys(localStorage)
      .filter((key) => key.startsWith('workflow_python_draft_v1_')).length)).toBeGreaterThan(0);
    await page.getByRole('button', { name: 'Open Workflows library' }).click();
    const draftLibrary = page.locator('[data-workflow-library]');
    await expect(draftLibrary.locator(`[data-workflow-library-draft="${draftIdOf(draftId)}"]`)).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(draftLibrary).toHaveCount(0);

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
    await dismissNewChatLanding(page);
    await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
    const reopenedLibrary = await openWorkflowLibrary(page);
    await expect(reopenedLibrary.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();
    await expect(reopenedLibrary.locator('[data-workflow-library-draft]')).toHaveCount(0);
    await expect(reopenedLibrary.locator('[data-workflow-new]')).toBeEnabled();
  });
}, 120_000);
