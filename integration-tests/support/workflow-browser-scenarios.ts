import { realpath } from 'node:fs/promises';
import type { Locator, Page, Response } from 'playwright';
import { expect } from 'playwright/test';
import { isThinkingMode } from '../../contract/chat-modes.js';
import { effectiveExecutorId } from '../../contract/executors.js';
import type {
  WorkflowDecideRequest, WorkflowPendingFixture, WorkflowProjectSpec, WorkflowRun, WorkflowRunDetail,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest,
} from '../../contract/workflow-types.js';
import type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import type { ConfiguredDirectTestAgent } from './garcon-client.js';
import { dismissNewChatLanding } from './new-chat-project.js';
import {
  WORKFLOW_CONTROLLER_CAPABILITIES, chooseWorkflowModel, dismissWorkflowSetup, fillProjectPath, launchInputs, liveActions,
  modelInput as modelField, openLaunchDefaults, openLiveRunById, openWorkflowLibrary, projectInput as projectField,
  refreshLaunchPreview, runSurface, saveLibraryCopy, savedRow, selectFieldExecutor,
} from './workflow-browser.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from './workflow-runs.js';

export const remoteWorkflowBrowserOptions = {
  executionBackend: 'remote-controller-dials',
  projectRoots: 'separate',
} satisfies IntegrationFixtureOptions;

const WORKFLOW_RUNS = '/api/v1/workflows/runs';
const DECISIONS = `${WORKFLOW_RUNS}/decide`;
const OPEN_AI_CHOICE = { agent: /^Chat Completions\b/, provider: 'Integration Fake OpenAI', model: 'Integration Echo' } as const;
const ANTHROPIC_CHOICE = { agent: /^Anthropic\b/, provider: 'Integration Fake Anthropic', model: 'Integration Anthropic Echo' } as const;
const BYPASS_NOTICE = 'Agents marked bypass can use provider tools without asking. Script rules still apply.';

type DirectAgent = ConfiguredDirectTestAgent;

export function workflowProjectSpec(executorId: string, projectPath: string): WorkflowProjectSpec {
  return { kind: 'project', executorId, projectPath };
}

function modelRoute(agent: DirectAgent) {
  const { agentId, provider: { model, providerId: apiProviderId, endpointId: modelEndpointId } } = agent;
  return { agentId, model, apiProviderId, modelEndpointId };
}

async function expectStepChat(
  integration: IntegrationFixture,
  chatId: string,
  executorId: string,
  agent: DirectAgent,
  expected: { projectPath: string; permissionMode?: string },
): Promise<void> {
  const { chat } = await integration.client.getChatSnapshot(chatId, 0);
  expect(effectiveExecutorId(chat.executorId)).toBe(executorId);
  expect(chat).toMatchObject({ ...modelRoute(agent), ...expected });
}

function isDecision(response: Response): boolean {
  return response.request().method() === 'POST' && new URL(response.url()).pathname === DECISIONS;
}

function decisionRequests(page: Page): WorkflowDecideRequest[] {
  const requests: WorkflowDecideRequest[] = [];
  page.on('request', (request) => {
    if (request.method() === 'POST' && new URL(request.url()).pathname === DECISIONS) {
      requests.push(request.postDataJSON());
    }
  });
  return requests;
}

async function runDetail(integration: IntegrationFixture, runId: string): Promise<WorkflowRunDetail> {
  return integration.client.get<WorkflowRunDetail>(`${WORKFLOW_RUNS}/detail?runId=${encodeURIComponent(runId)}`);
}

async function pendingDecision(
  integration: IntegrationFixture,
  runId: string,
  accept: (pending: WorkflowPendingFixture) => boolean,
): Promise<WorkflowPendingFixture> {
  const detail = await waitForRunDetail(integration, runId, value => value.pending.some(accept));
  const pending = detail.pending.find(accept);
  if (!pending) throw new Error('The pending workflow question was not found.');
  return pending;
}

function chatIdOf(detail: WorkflowRunDetail, actionId: string): string {
  const chatId = detail.trace.find(operation => operation.actionId === actionId)?.attempts[0]?.chatId;
  if (!chatId) throw new Error(`The ${actionId} step did not record a chat.`);
  return chatId;
}

async function completedRun(page: Page, integration: IntegrationFixture, runId: string): Promise<WorkflowRunDetail> {
  await expect(runSurface(page, `workflow-run:${runId}`).locator('[data-workflow-run-status]'))
    .toHaveAttribute('data-workflow-run-status', 'completed', { timeout: 20_000 });
  const detail = await runDetail(integration, runId);
  expect(detail.run.status).toBe('completed');
  return detail;
}

async function openWorkspaceRoot(page: Page, integration: IntegrationFixture): Promise<void> {
  await page.setViewportSize({ width: 1800, height: 1000 });
  await page.goto(integration.garcon.baseUrl);
  await dismissWorkflowSetup(page);
}

async function openSavedLaunch(page: Page, name: string, definitionId: string): Promise<{ library: Locator; launch: Locator }> {
  const library = await openWorkflowLibrary(page);
  const launch = page.getByRole('dialog', { name: `Run ${name}`, exact: true });
  await savedRow(library, definitionId).getByRole('button', { name: 'Run', exact: true }).click();
  await expect(launch).toBeVisible();
  return { library, launch };
}

async function startFromBrowser(page: Page, launch: Locator): Promise<{ request: WorkflowStartRequest; run: WorkflowRun }> {
  const [reply] = await Promise.all([
    page.waitForResponse(response => response.request().method() === 'POST' && new URL(response.url()).pathname === WORKFLOW_RUNS),
    launch.locator('[data-workflow-start]').click(),
  ]);
  expect(reply.ok(), await reply.text()).toBe(true);
  const request: WorkflowStartRequest = reply.request().postDataJSON();
  const { run }: WorkflowRunResponse = await reply.json();
  await expect(launch).toHaveCount(0);
  return { request, run };
}

async function showLiveActions(surface: Locator, operationId: string): Promise<Locator> {
  const actions = liveActions(surface, operationId);
  if (!await actions.isVisible()) {
    await surface.locator(`[data-workflow-decision="${operationId}"]`).click({ timeout: 20_000 });
  }
  await expect(actions).toBeVisible();
  return actions;
}

async function submitDecision(page: Page, actions: Locator): Promise<WorkflowDecideRequest> {
  const [reply] = await Promise.all([
    page.waitForResponse(isDecision),
    actions.getByRole('button', { name: 'Record decision', exact: true }).click(),
  ]);
  expect(reply.ok(), await reply.text()).toBe(true);
  return reply.request().postDataJSON();
}

function resolvedRoute(executorId: string, projectPath: string, agent: DirectAgent) {
  return { executorId, projectPath, ...modelRoute(agent) };
}

function expectPickedModel(value: unknown, executorId: string, agent: DirectAgent): void {
  expect(value).toMatchObject({ kind: 'model', executorId, ...modelRoute(agent) });
  const effort = (value as { thinkingMode?: unknown }).thinkingMode;
  expect(effort === null || isThinkingMode(effort)).toBe(true);
}

function expectOrdinaryDecision(body: WorkflowDecideRequest, runId: string, operationId: string, fieldNames: string[]): void {
  expect(Object.keys(body).sort()).toEqual(['choice', 'fields', 'operationId', 'requestId', 'runId']);
  expect(body).toMatchObject({ runId, operationId, choice: '' });
  expect(Object.keys(body.fields).sort()).toEqual(fieldNames);
}

export async function importAndLaunchRemoteWorkflow(page: Page, integration: IntegrationFixture): Promise<void> {
  const { client, dirs, executionDirs, directAgents, fakeProviders } = integration;
  const { agentId, provider: { model, providerId: apiProviderId, endpointId: modelEndpointId } } = directAgents.openAi;
  const executorId = client.executorId;
  const projectPath = await realpath(executionDirs.project);
  const name = 'Synthetic remote workflow';
  const prompt = 'Write the synthetic remote workflow note.';
  const source = `async def run(wf, inputs):
    return (await wf.start_chat_blocking(${JSON.stringify(prompt)}, name="write", model=inputs["writer"], project=inputs["project"], permission_mode="default"))["text"]
workflow(name=${JSON.stringify(name)}, inputs={"project": "project", "writer": "model"}, run=run)
`;
  expect(executorId).not.toBe('local');
  expect(projectPath).not.toBe(await realpath(dirs.project));
  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(integration.garcon.baseUrl);

  await dismissWorkflowSetup(page);
  await dismissNewChatLanding(page);
  const runs = () => client.get<WorkflowRunsResponse>(WORKFLOW_RUNS);

  const library = await openWorkflowLibrary(page);
  await library.locator('[data-workflow-import-input]').setInputFiles({
    name: 'remote.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(singleFileWorkflowBundle(source))),
  });
  const saved = await saveLibraryCopy(page, 'Import', name);
  expect((await runs()).runs).toEqual([]);
  await savedRow(library, saved.definitionId).getByRole('button', { name: 'Run', exact: true }).click();
  const launch = page.getByRole('dialog', { name: `Run ${name}`, exact: true });
  const start = launch.locator('[data-workflow-start]');
  const summary = launch.locator('[data-workflow-preview-summary]');
  const project = projectField(launch, 'project');
  const writer = modelField(launch, 'writer');
  const projectExecutor = project.getByRole('combobox', { name: 'Executor', exact: true });
  await expect(start).toHaveText('Run');
  await expect(summary).toHaveCount(0);

  await selectFieldExecutor(project, executorId);
  const path = await fillProjectPath(project, projectPath);
  const unpin = project.getByRole('button', { name: 'Unpin project path', exact: true });
  await project.getByRole('button', { name: 'Pin project path', exact: true }).click();
  await expect(unpin).toHaveAttribute('aria-busy', 'false');
  const pins = project.getByRole('region', { name: 'Pinned paths', exact: true });
  const pinned = pins.getByRole('button', { name: projectPath, exact: true });
  await expect(pinned).toBeVisible();
  await path.clear();
  await expect(start).toBeDisabled();
  await expect(summary).toHaveCount(0);
  await pinned.click();
  await expect(path).toHaveValue(projectPath);

  await selectFieldExecutor(project, 'local');
  await expect(pins.getByRole('button', { name: projectPath, exact: true })).toHaveCount(0);
  await expect(path).not.toHaveValue(projectPath);
  await pins.getByRole('button', { name: 'Other executors…', exact: true }).click();
  const worker = page.getByRole('group', { name: 'Integration worker', exact: true });
  await worker.getByRole('button', { name: `Integration worker: ${projectPath}`, exact: true }).click();
  await expect(projectExecutor).toHaveValue(executorId);
  await expect(path).toHaveValue(projectPath);
  await expect(pinned).toBeVisible();

  await expect(start).toBeDisabled();
  await chooseWorkflowModel(writer, OPEN_AI_CHOICE, executorId);
  await expect(start).toBeEnabled({ timeout: 15_000 });
  const defaults = await openLaunchDefaults(launch);
  await defaults.getByLabel('Launch budget', { exact: true }).fill('1');

  const { request, preview } = await refreshLaunchPreview(launch);
  expect(request.target).toMatchObject({ projectPath: '', agentId: '' });
  expect(request.target.modelSpec).toBeUndefined();
  expect(request.target.projectSpec).toBeUndefined();
  expect(request.budget).toEqual({ maxLaunches: 1 });
  expect(request.inputs.project).toEqual(workflowProjectSpec(executorId, projectPath));
  expectPickedModel(request.inputs.writer, executorId, directAgents.openAi);
  expect(preview.diagnostics.filter(diagnostic => diagnostic.severity === 'error')).toEqual([]);
  expect(preview.bundleDigest).toBe(saved.bundleDigest);
  expect(preview.requiresBypassConfirmation).toBe(false);
  expect(preview.budget.maxLaunches).toBe(1);
  expect(preview.actions).toMatchObject([{
    actionId: 'write', kind: 'agent', dynamicModel: true, dynamicProject: true, permissionMode: 'default',
  }]);
  expect([...preview.controllerActions.capabilities].sort()).toEqual([...WORKFLOW_CONTROLLER_CAPABILITIES].sort());
  await expect(summary).toBeVisible();
  await summary.locator('summary').filter({ hasText: 'write' }).click();
  await expect(summary.getByText('Model Chosen later', { exact: true })).toBeVisible();
  await expect(summary.getByText('Project · Chosen later', { exact: true })).toBeVisible();
  await expect(summary.locator('[data-workflow-preview-permission="default"]')).toBeVisible();
  await expect(summary.locator('[data-workflow-step-kind]')).toBeVisible();
  await summary.getByText('Run details', { exact: true }).click();
  await expect(summary.locator('[data-workflow-preview-digest]')).toContainText(saved.bundleDigest);
  expect((await runs()).runs).toEqual([]);
  expect((await client.listChats()).sessions).toEqual([]);
  expect(fakeProviders.openAi.requests()).toHaveLength(0);

  const { request: sent, run } = await startFromBrowser(page, launch);
  expect(sent).toMatchObject({ target: request.target, inputs: request.inputs, previewDigest: preview.previewDigest });
  const detail = await completedRun(page, integration, run.runId);
  expect(detail.run).toMatchObject({
    name, published: { definitionId: saved.definitionId, revision: 1 }, bundleDigest: saved.bundleDigest,
  });
  expect(detail.inputs).toEqual(request.inputs);
  expect(detail.budget).toEqual({ maxLaunches: 1, launchesUsed: 1 });
  const resolved = {
    executorId, projectPath, agentId, model, apiProviderId, modelEndpointId, permissionMode: 'default',
  };
  expect(detail.trace).toMatchObject([{
    actionId: 'write', kind: 'agent', status: 'completed', resolvedSettings: resolved, attempts: [{ status: 'completed' }],
  }]);
  await expectStepChat(integration, chatIdOf(detail, 'write'), executorId, directAgents.openAi, { projectPath, permissionMode: 'default' });
  const requests = fakeProviders.openAi.requests();
  expect(requests).toMatchObject([{ body: { model }, lastUserText: expect.stringContaining(prompt) }]);
  expect(detail.result).toBe(`echo:${requests[0]?.lastUserText}`);
  expect((await runs()).runs.map(({ runId }) => runId)).toEqual([run.runId]);
}

export async function answerFirstQuestionAfterLaunch(page: Page, integration: IntegrationFixture): Promise<void> {
  const { client, executionDirs, directAgents, fakeProviders } = integration;
  const executorId = client.executorId;
  const projectPath = await realpath(executionDirs.project);
  const name = 'Synthetic first question';
  const question = 'Choose a reviewer and a project';
  const prompt = 'Review the synthetic change.';
  const reviewer = directAgents.openAi;
  const source = `async def run(wf, inputs):
    answer = await wf.ask(${JSON.stringify(question)}, name="pick", fields={"reviewer": "model", "project": "project"})
    result = await wf.start_chat_blocking(${JSON.stringify(prompt)}, name="review", model=answer["reviewer"], project=answer["project"])
    return result["text"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
  const saved = await saveWorkflowSource(client, singleFileWorkflowBundle(source), name);
  const definitionId = saved.published.definitionId;
  await openWorkspaceRoot(page, integration);
  await dismissNewChatLanding(page);
  const runs = () => client.get<WorkflowRunsResponse>(WORKFLOW_RUNS);
  const decisions = decisionRequests(page);

  const { library, launch: cancelled } = await openSavedLaunch(page, name, definitionId);
  const runSaved = async (): Promise<Locator> => {
    const dialog = page.getByRole('dialog', { name: `Run ${name}`, exact: true });
    await savedRow(library, definitionId).getByRole('button', { name: 'Run', exact: true }).click();
    await expect(dialog).toBeVisible();
    return dialog;
  };
  await expect(launchInputs(cancelled)).toHaveCount(0);
  await expect(cancelled.locator('[data-workflow-launch-folder]')).toHaveCount(0);
  await expect(cancelled.locator('[data-workflow-start]')).toHaveText('Run');
  await expect(cancelled.locator('[data-workflow-start]')).toBeEnabled({ timeout: 15_000 });
  await cancelled.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(cancelled).toHaveCount(0);
  expect((await runs()).runs).toEqual([]);

  const launch = await runSaved();
  const { request, preview } = await refreshLaunchPreview(launch);
  expect(request.inputs).toEqual({});
  expect(request.target).toMatchObject({ executorId: 'local', projectPath: '', agentId: '' });
  expect(preview.actions).toMatchObject([
    { actionId: 'pick', kind: 'user_decision' },
    { actionId: 'review', kind: 'agent', dynamicModel: true, dynamicProject: true },
  ]);
  await expect(launch.locator('[data-workflow-preview-summary] summary').filter({ hasText: 'pick' })).toContainText('You');
  const { run } = await startFromBrowser(page, launch);
  const surface = runSurface(page, `workflow-run:${run.runId}`);
  await expect(surface.locator('[data-workflow-run-status]'))
    .toHaveAttribute('data-workflow-run-status', 'awaiting-decision', { timeout: 20_000 });

  const pending = await pendingDecision(integration, run.runId, item => item.actionId === 'pick');
  expect(pending).toMatchObject({
    kind: 'user_decision', occurrence: 1, prompt: question,
    choices: [{ id: '', fields: { reviewer: 'model', project: 'project' } }],
  });
  const actions = await showLiveActions(surface, pending.operationId);
  await expect(actions.getByRole('heading', { name: question, exact: true })).toBeVisible();
  const inputs = launchInputs(actions);
  await expect(inputs.getByRole('radio')).toHaveCount(0);
  await expect(inputs).toContainText('Later steps can reuse these selections in this run.');
  const reviewerField = modelField(actions, 'reviewer');
  const projectQuestion = projectField(actions, 'project');
  await expect(reviewerField).toBeVisible();
  await expect(projectQuestion).toBeVisible();

  await actions.getByRole('button', { name: 'Record decision', exact: true }).click();
  await expect(actions.getByRole('alert')).toContainText('does not match its type');
  expect(decisions).toEqual([]);

  await chooseWorkflowModel(reviewerField, OPEN_AI_CHOICE, executorId);
  await selectFieldExecutor(projectQuestion, executorId);
  await fillProjectPath(projectQuestion, projectPath);
  const body = await submitDecision(page, actions);
  expectOrdinaryDecision(body, run.runId, pending.operationId, ['project', 'reviewer']);
  expect(body.fields.project).toEqual(workflowProjectSpec(executorId, projectPath));
  expectPickedModel(body.fields.reviewer, executorId, reviewer);

  const detail = await completedRun(page, integration, run.runId);
  expect(decisions).toHaveLength(1);
  expect(detail.pending).toEqual([]);
  expect(detail.trace.map(operation => operation.actionId)).toEqual(['pick', 'review']);
  expect(detail.trace[1]?.resolvedSettings).toMatchObject(resolvedRoute(executorId, projectPath, reviewer));
  await expectStepChat(integration, chatIdOf(detail, 'review'), executorId, reviewer, { projectPath });
  const requests = fakeProviders.openAi.requests();
  expect(requests).toHaveLength(1);
  expect(requests[0]?.lastUserText).toContain(prompt);
  expect(detail.result).toBe(`echo:${requests[0]?.lastUserText}`);
  expect(detail.budget.launchesUsed).toBe(1);
}

export async function reuseLaunchSelectionsAfterLaterQuestion(page: Page, integration: IntegrationFixture): Promise<void> {
  const { client, executionDirs, directAgents, fakeProviders } = integration;
  const executorId = client.executorId;
  const projectPath = await realpath(executionDirs.project);
  const name = 'Synthetic reused selections';
  const question = 'Choose a reviewer';
  const author = directAgents.openAi;
  const reviewer = directAgents.anthropic;
  const source = `async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft the synthetic note.", name="draft", model=inputs["author"], project=inputs["project"])
    answer = await wf.ask(${JSON.stringify(question)}, name="pick", fields={"reviewer": "model"})
    review = await wf.start_chat_blocking("Review the synthetic draft.", name="review", model=answer["reviewer"], project=inputs["project"], data={"draft": draft["text"]})
    notes = await wf.start_chat_blocking("Summarize the review.", name="notes", model=inputs["author"], project=inputs["project"], data={"review": review["text"]})
    return {"draft": draft["text"], "review": review["text"], "notes": notes["text"]}
workflow(name=${JSON.stringify(name)}, inputs={"project": "project", "author": "model"}, run=run)
`;
  const saved = await saveWorkflowSource(client, singleFileWorkflowBundle(source), name);
  await openWorkspaceRoot(page, integration);
  await dismissNewChatLanding(page);
  const decisions = decisionRequests(page);

  const { launch } = await openSavedLaunch(page, name, saved.published.definitionId);
  await chooseWorkflowModel(modelField(launch, 'author'), OPEN_AI_CHOICE, executorId);
  const project = projectField(launch, 'project');
  await selectFieldExecutor(project, executorId);
  await fillProjectPath(project, projectPath);
  await expect(launch.locator('[data-workflow-start]')).toBeEnabled({ timeout: 15_000 });
  const { request, preview } = await refreshLaunchPreview(launch);
  expect(request.target).toMatchObject({ executorId: 'local', projectPath: '', agentId: '' });
  expect(request.inputs.project).toEqual(workflowProjectSpec(executorId, projectPath));
  expectPickedModel(request.inputs.author, executorId, author);
  const chosenLater = { kind: 'agent', dynamicModel: true, dynamicProject: true };
  expect(preview.actions).toMatchObject([
    { actionId: 'draft', ...chosenLater },
    { actionId: 'pick', kind: 'user_decision' },
    { actionId: 'review', ...chosenLater },
    { actionId: 'notes', ...chosenLater },
  ]);
  expect(preview.requiresBypassConfirmation).toBe(false);
  const { run } = await startFromBrowser(page, launch);
  const surface = runSurface(page, `workflow-run:${run.runId}`);

  const pending = await pendingDecision(integration, run.runId, item => item.actionId === 'pick');
  expect(pending).toMatchObject({
    kind: 'user_decision', prompt: question, choices: [{ id: '', fields: { reviewer: 'model' } }],
  });
  expect((await runDetail(integration, run.runId)).trace.map(operation => operation.actionId)).toEqual(['draft', 'pick']);
  const actions = await showLiveActions(surface, pending.operationId);
  await expect(actions.getByRole('heading', { name: question, exact: true })).toBeVisible();
  await expect(modelField(actions, 'reviewer')).toBeVisible();
  await expect(actions.locator('[data-workflow-project-input]')).toHaveCount(0);
  await chooseWorkflowModel(modelField(actions, 'reviewer'), ANTHROPIC_CHOICE, executorId);
  const body = await submitDecision(page, actions);
  expectOrdinaryDecision(body, run.runId, pending.operationId, ['reviewer']);
  expectPickedModel(body.fields.reviewer, executorId, reviewer);

  const detail = await completedRun(page, integration, run.runId);
  expect(decisions).toHaveLength(1);
  expect(detail.pending).toEqual([]);
  expect(detail.trace.map(operation => operation.actionId)).toEqual(['draft', 'pick', 'review', 'notes']);
  for (const [actionId, agent] of [['draft', author], ['review', reviewer], ['notes', author]] as const) {
    expect(detail.trace.find(operation => operation.actionId === actionId)?.resolvedSettings)
      .toMatchObject(resolvedRoute(executorId, projectPath, agent));
    await expectStepChat(integration, chatIdOf(detail, actionId), executorId, agent, { projectPath });
  }
  const openAi = fakeProviders.openAi.requests();
  const anthropic = fakeProviders.anthropic.requests();
  expect(openAi.map(request => request.body.model)).toEqual([author.provider.model, author.provider.model]);
  expect(anthropic.map(request => request.body.model)).toEqual([reviewer.provider.model]);
  expect(anthropic[0]?.lastUserText).toContain('echo:Draft the synthetic note.');
  expect(openAi[1]?.lastUserText).toContain('echo:Review the synthetic draft.');
  expect(detail.result).toEqual({
    draft: `echo:${openAi[0]?.lastUserText}`,
    review: `echo:${anthropic[0]?.lastUserText}`,
    notes: `echo:${openAi[1]?.lastUserText}`,
  });
  expect(detail.budget.launchesUsed).toBe(3);
}

export async function approveLaterSelectionWithBypassOnce(page: Page, integration: IntegrationFixture): Promise<void> {
  const { client, executionDirs, directAgents, fakeProviders } = integration;
  const executorId = client.executorId;
  const projectPath = await realpath(executionDirs.project);
  const name = 'Synthetic later bypass';
  const question = 'Choose a reviewer';
  const reviewer = directAgents.openAi;
  const source = `async def run(wf, inputs):
    answer = await wf.ask(${JSON.stringify(question)}, name="pick", fields={"reviewer": "model"})
    first = await wf.start_chat_blocking("Review the synthetic change.", name="first", model=answer["reviewer"], project=inputs["project"], permission_mode="bypassPermissions")
    second = await wf.start_chat_blocking("Review the synthetic follow-up.", name="second", model=answer["reviewer"], project=inputs["project"], permission_mode="bypassPermissions")
    return [first["text"], second["text"]]
workflow(name=${JSON.stringify(name)}, inputs={"project": "project"}, run=run)
`;
  const run = await startWorkflowWithoutBypass(client, {
    source: await saveWorkflowSource(client, singleFileWorkflowBundle(source), name),
    inputs: { project: workflowProjectSpec(executorId, projectPath) }, budget: {},
    target: { executorId, projectPath, agentId: reviewer.agentId },
  });
  await openWorkspaceRoot(page, integration);
  const decisions = decisionRequests(page);
  const surface = runSurface(page, await openLiveRunById(page, run.runId));

  const pending = await pendingDecision(integration, run.runId, item => item.actionId === 'pick');
  const actions = await showLiveActions(surface, pending.operationId);
  await expect(actions.getByRole('button', { name: 'Submit with bypass', exact: true })).toHaveCount(0);
  await chooseWorkflowModel(modelField(actions, 'reviewer'), OPEN_AI_CHOICE, executorId);
  const answered = await submitDecision(page, actions);
  expectOrdinaryDecision(answered, run.runId, pending.operationId, ['reviewer']);
  expectPickedModel(answered.fields.reviewer, executorId, reviewer);

  const bypass = await pendingDecision(integration, run.runId, item => item.pendingBypass !== undefined);
  expect(bypass).toMatchObject({
    actionId: 'first', pendingBypass: { ...resolvedRoute(executorId, projectPath, reviewer), permissionMode: 'bypassPermissions' },
  });
  const approval = await showLiveActions(surface, bypass.operationId);
  await expect(approval.getByText(BYPASS_NOTICE, { exact: true })).toBeVisible();
  await expect(approval.getByText(`Model ${reviewer.provider.model}`, { exact: true })).toBeVisible();
  await expect(approval.getByText(projectPath, { exact: true })).toBeVisible();
  await expect(approval.getByRole('button', { name: 'Record decision', exact: true })).toHaveCount(0);
  const [reply] = await Promise.all([
    page.waitForResponse(isDecision),
    approval.getByRole('button', { name: 'Submit with bypass', exact: true }).click(),
  ]);
  expect(reply.ok(), await reply.text()).toBe(true);
  expect(reply.request().postDataJSON()).toEqual({
    requestId: expect.any(String), runId: run.runId, operationId: bypass.operationId,
    choice: '', fields: {}, approveBypass: true, bypassSettings: bypass.pendingBypass,
  });

  const detail = await completedRun(page, integration, run.runId);
  expect(decisions).toHaveLength(2);
  expect(detail.pending).toEqual([]);
  expect(detail.trace.map(operation => operation.actionId)).toEqual(['pick', 'first', 'second']);
  for (const actionId of ['first', 'second']) {
    await expectStepChat(integration, chatIdOf(detail, actionId), executorId, reviewer, { projectPath, permissionMode: 'bypassPermissions' });
  }
  expect(fakeProviders.openAi.requests()).toHaveLength(2);
  expect(detail.result).toEqual(fakeProviders.openAi.requests().map(request => `echo:${request.lastUserText}`));
  expect(detail.budget.launchesUsed).toBe(2);
}
