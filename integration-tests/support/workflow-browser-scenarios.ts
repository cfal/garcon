import { realpath } from 'node:fs/promises';
import type { Page } from 'playwright';
import { expect } from 'playwright/test';
import type { WorkflowRunDetail, WorkflowRunResponse, WorkflowRunsResponse } from '../../contract/workflow-types.js';
import type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import { configureLaunch, refreshLaunchPreview, dismissWorkflowSetup, openWorkflowLibrary, runSurface, saveLibraryCopy, savedRow } from './workflow-browser.js';
import { singleFileWorkflowBundle } from './workflow-runs.js';

export const remoteWorkflowBrowserOptions = {
  executionBackend: 'remote-controller-dials',
  projectRoots: 'separate',
} satisfies IntegrationFixtureOptions;

export async function importAndLaunchRemoteWorkflow(page: Page, integration: IntegrationFixture): Promise<void> {
  const { client, dirs, executionDirs, directAgents, fakeProviders } = integration;
  const { agentId, provider: { model, providerId: apiProviderId, endpointId: modelEndpointId } } = directAgents.openAi;
  const executorId = client.executorId;
  const projectPath = await realpath(executionDirs.project);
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
  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(integration.garcon.baseUrl);

  await dismissWorkflowSetup(page);
  const workflowRuns = '/api/v1/workflows/runs';
  const runs = () => client.get<WorkflowRunsResponse>(workflowRuns);
  const posted = (path: string) => page.waitForResponse(response =>
    response.request().method() === 'POST' && new URL(response.url()).pathname === path);

  const library = await openWorkflowLibrary(page);
  await library.locator('[data-workflow-import-input]').setInputFiles({
    name: 'remote.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(singleFileWorkflowBundle(source))),
  });
  const saved = await saveLibraryCopy(page, 'Import', name);
  expect((await runs()).runs).toEqual([]);
  await savedRow(library, saved.definitionId).getByRole('button', { name: 'Run', exact: true }).click();
  const launch = page.getByRole('dialog', { name: `Run ${name}`, exact: true });

  const summary = await configureLaunch(launch, { executorId, projectPath, agentId, maxLaunches: 1 });
  const { preview } = await refreshLaunchPreview(launch);
  expect(preview.diagnostics.filter(diagnostic => diagnostic.severity === 'error')).toEqual([]);
  expect(preview.bundleDigest).toBe(saved.bundleDigest);
  const resolved = { executorId, projectPath, agentId, model, apiProviderId, modelEndpointId, permissionMode: 'default' };
  expect(preview.actions).toMatchObject([{ actionId: 'write', kind: 'agent', ...resolved }]);
  await summary.locator('summary').filter({ hasText: 'write' }).click();
  await expect(summary.getByText(`Model ${model}`)).toBeVisible();
  await summary.getByText('Run details', { exact: true }).click();
  await expect(summary.locator('[data-workflow-preview-digest]')).toContainText(saved.bundleDigest);
  expect(preview.budget.maxLaunches).toBe(1);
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
  expect(detail.run).toMatchObject({ name, status: 'completed', published: { definitionId: saved.definitionId, revision: 1 }, bundleDigest: saved.bundleDigest });
  expect(detail.trace).toMatchObject([{ actionId: 'write', kind: 'agent', attempts: [{ status: 'completed' }] }]);
  const chatId = detail.trace[0]?.attempts[0]?.chatId;
  if (!chatId) throw new Error('The completed workflow attempt did not record a chat.');
  expect((await client.getChatSnapshot(chatId, 0)).chat).toMatchObject(resolved);
  const requests = fakeProviders.openAi.requests();
  expect(requests).toMatchObject([{ body: { model }, lastUserText: expect.stringContaining(prompt) }]);
  expect(detail.result).toBe(`echo:${requests[0]?.lastUserText}`);
  expect((await runs()).runs.map(({ runId }) => runId)).toEqual([run.runId]);
}
