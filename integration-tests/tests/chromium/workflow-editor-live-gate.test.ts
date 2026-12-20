import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect as bunExpect, test } from 'bun:test';
import { expect, type Locator, type Page } from 'playwright/test';
import type { WorkflowDefinition, WorkflowRunDetail, WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest } from '../../../contract/workflow-types.js';
import { resultFromModelInput, setExecutorScriptRules } from '../../support/garcon-script.js';
import { withTimeout } from '../../support/deferred.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { importAndLaunchRemoteWorkflow, remoteWorkflowBrowserOptions } from '../../support/workflow-browser-scenarios.js';
import { configureLaunch, editorSurface, openLiveRunById, openNewWorkflow, openWorkflowLibrary, runSurface, saveAndRun, savedRow, showSimulationPane } from '../../support/workflow-browser.js';

const CHOICE_SOURCE = `check = user_decision(name= "choose", prompt = "Continue?", choices = [ { "id": "yes" }, { "id": "no" } ])
async def run(wf, inputs):
    return (await wf.ask(check, {}))["choice"]
workflow(name="Synthetic choice", run=run)
`;

async function openWorkspace(page: Page, baseUrl: string): Promise<void> {
  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(baseUrl);
  const setup = page.getByRole('dialog', { name: 'Setup' });
  if (await setup.isVisible({ timeout: 2_000 }).catch(() => false)) {
    await setup.getByRole('button', { name: 'Close', exact: true }).last().click();
  }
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

async function nodeIds(scope: Locator): Promise<string[]> {
  return scope.locator('[data-workflow-node]').evaluateAll((nodes) =>
    nodes.map((node) => node.getAttribute('data-workflow-node') ?? ''));
}

test('a browser imports a workflow and starts its saved revision on that worker', async () => {
  await withChromiumFixture('workflow-editor-remote-launch', async ({ page, integration }) => {
    await importAndLaunchRemoteWorkflow(page, integration);
  }, undefined, remoteWorkflowBrowserOptions);
}, 180_000);

test('a decision-only draft simulates without launching', async () => {
  await withChromiumFixture('workflow-editor-live-gate', async ({ page, integration, assertNoBrowserErrors }) => {
    const runs = () => integration.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs');
    bunExpect((await runs()).runs).toHaveLength(0);
    await openWorkspace(page, integration.garcon.baseUrl);
    const draft = editorSurface(page, await openNewWorkflow(page));
    await replaceSource(page, draft, CHOICE_SOURCE);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await showSimulationPane(draft);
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
    const summary = await configureLaunch(launch, { projectPath: integration.executionDirs.project, agentId: 'shell' });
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

test('bypass is authorized by the Run with bypass action alone', async () => {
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
    const draft = editorSurface(page, await openNewWorkflow(page));
    await replaceSource(page, draft, source);
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

    const launch = await saveAndRun(draft, 'Synthetic bypass consent');
    const summary = await configureLaunch(launch, {
      executorId: integration.client.executorId, projectPath: integration.executionDirs.project, agentId: reviewer.agentId,
    });
    await expect(summary.locator('[data-workflow-preview-permission="bypassPermissions"]')).toBeVisible();
    await summary.locator('summary').filter({ hasText: 'write' }).click();
    await expect(summary.locator('[data-workflow-step-kind]')).toBeVisible();
    await expect(summary.getByText(`Model ${reviewer.provider.model}`)).toBeVisible();
    const consent = launch.getByRole('checkbox', { name: /allow every bypass-permission action/i });
    await expect(consent).toHaveCount(0);
    bunExpect((await runs()).runs).toHaveLength(0);
    bunExpect(integration.fakeProviders.openAi.requests()).toHaveLength(0);
    const run = await startSavedRun(launch, 'Run with bypass');
    await expect(run.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
    await expect(run.getByRole('heading', { level: 2, name: 'Synthetic bypass consent', exact: true })).toBeVisible();
    const listed = (await runs()).runs;
    bunExpect(listed).toHaveLength(1);
    bunExpect(listed[0]).toMatchObject({ published: { revision: 1 }, name: 'Synthetic bypass consent' });
    const detail = await integration.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(listed[0].runId)}`);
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

for (const response of ['Script only', 'text plus Script']) {
  for (const decision of ['Deny', 'Allow once']) {
    test(`manual workflow agents wait for Script approval and follow-up · ${response} · ${decision}`, async () => {
      await withChromiumFixture(`workflow-script-approval-${response.replaceAll(' ', '-')}-${decision.replaceAll(' ', '-')}`, async ({ page, integration, assertNoBrowserErrors }) => {
        const { client, directAgents, fakeProviders, executionDirs } = integration;
        await setExecutorScriptRules(integration, { read_chat: 'ask' });
        const target = integration.newChatId();
        const agent = directAgents.openAi;
        const turn = await client.startDirectChat({
          chatId: target, content: 'Synthetic context', projectPath: executionDirs.project, agent,
        });
        await client.waitForTurnTerminal(target, turn.turnId);
        const source = await saveWorkflowSource(client, {
          ...singleFileWorkflowBundle(`reader = agent(name="read", prompt="Synthetic context request")
async def run(wf, inputs):
    return (await wf.run(reader, {}))["text"]
workflow(name="Synthetic approval", run=run)`),
          runDefaults: {
            agentId: agent.agentId, model: agent.provider.model, permissionMode: 'default',
            apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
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
          await openWorkspace(page, `${integration.garcon.baseUrl}/chat/${target}`);
          await openLiveRunById(page, run.runId);
        }
        const surface = runSurface(page, `workflow-run:${run.runId}`);
        const runRow = page.locator(`[data-sidebar-workflow-run="${run.runId}"]`);
        const attention = runRow.locator('[data-sidebar-workflow-attention="approvals"]');
        const openAgent = surface.getByRole('button', { name: 'Open chat · read #1', exact: true });
        if (watchRun) {
          await expect(surface.locator('[data-workflow-run-status="running"]')).toBeVisible();
          await expect(openAgent).toHaveCount(0);
          await expect(attention).toHaveCount(0);
        }
        const prefix = response === 'Script only' ? '' : 'Checking context.\n';
        bunExpect(held.releaseText(`${prefix}<garcon-script>return read_chat("${target}")</garcon-script>`)).toBe(true);
        const detail = await waitForRunDetail(integration, run.runId, value => Boolean(value.trace[0]?.attempts[0]?.chatId));
        const chatId = detail.trace[0].attempts[0].chatId!;
        if (watchRun) {
          await expect(openAgent).toBeVisible({ timeout: 15_000 });
          await expect(attention).toBeVisible();
          await expect(attention).toHaveAttribute('title', /awaiting approval/);
          await expect(attention.locator('span[aria-hidden="true"]')).toHaveText('1');
          await expect(surface.locator('[data-workflow-run-status="running"]')).toBeVisible();
          await expect(surface.locator('[data-workflow-decision]')).toHaveCount(0);
          await openAgent.click();
          await expect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
        } else {
          await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
        }
        const feed = page.locator('[data-chat-feed-content]').filter({ visible: true });
        const approval = feed.getByText('Script approval required', { exact: true });
        await expect(approval).toBeVisible();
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
        if (watchRun) {
          await expect(runRow).toBeVisible();
          await expect(attention).toHaveCount(0);
        }
        const continuing = await readRun();
        const finalText = `Synthetic final answer after ${decision} for ${response}`;
        bunExpect(followUp.releaseText(finalText)).toBe(true);
        bunExpect(resultFromModelInput(request.lastUserText)).toMatchObject(
          failed ? { status: 'error', error: { code: 'USER_DENIED' } } : { status: 'ok' },
        );
        await expect(approval).toHaveCount(0);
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
        bunExpect(settled.trace).toMatchObject([{
          actionId: 'read', status: 'completed', attempts: [{ chatId, status: 'completed' }],
        }]);
        bunExpect(settled.budget.launchesUsed).toBe(1);
        assertNoBrowserErrors();
      }, undefined, { executionBackend: 'local' });
    }, 180_000);
  }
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
    await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
    const reopenedLibrary = await openWorkflowLibrary(page);
    await expect(reopenedLibrary.locator(`[data-workflow-library-definition="${definition.definitionId}"]`)).toBeVisible();
    await expect(reopenedLibrary.locator('[data-workflow-library-draft]')).toHaveCount(0);
    await expect(reopenedLibrary.locator('[data-workflow-new]')).toBeEnabled();
  });
}, 120_000);
