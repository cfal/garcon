import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect as bunExpect, test } from 'bun:test';
import { expect, type Page, type Route } from 'playwright/test';
import type {
  WorkflowDefinition, WorkflowPublishRequest, WorkflowRunsResponse,
} from '../../../contract/workflow-types.js';
import type {
  CreateScheduledPromptResponse, CreateWorkflowScheduleRequest,
  PreviewWorkflowScheduleUpdateRequest, UpdateWorkflowScheduleRequest,
  WorkflowScheduleConfig, WorkflowSchedulePreviewResponse,
} from '../../../contract/scheduled-prompts.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';

const DEFINITIONS_PATH = '/api/v1/workflows/definitions/publish';
const SCHEDULES_PATH = '/api/v1/scheduled-prompts/workflows';
const SCHEDULE_PREVIEW_PATH = `${SCHEDULES_PATH}/preview`;
const SCHEDULE_UPDATE_PREVIEW_PATH = `${SCHEDULES_PATH}/update-preview`;

function minuteAfter(minutes: number): string {
  return new Date(Math.ceil((Date.now() + minutes * 60_000) / 60_000) * 60_000).toISOString();
}

async function publishDefinition(client: GarconTestClient, input: {
  definitionId: string;
  name: string;
  expression: string;
  expectedRevision?: number;
}): Promise<WorkflowDefinition> {
  const bundle = {
    entry: 'main.py',
    semanticsVersion: WORKFLOW_SEMANTICS,
    files: {
      'main.py': `async def run(wf, inputs):\n    return ${input.expression}\nworkflow(name=${JSON.stringify(input.name)}, inputs={"text": "text"}, run=run)`,
    },
  };
  return client.post<WorkflowDefinition>(DEFINITIONS_PATH, {
    requestId: crypto.randomUUID(),
    definitionId: input.definitionId,
    ...(input.expectedRevision === undefined ? {} : { expectedRevision: input.expectedRevision }),
    name: input.name,
    bundle,
  } satisfies WorkflowPublishRequest);
}

async function openWorkspace(page: Page, baseUrl: string): Promise<void> {
  await page.setViewportSize({ width: 2200, height: 1000 });
  await page.goto(baseUrl);
  const setup = page.getByRole('dialog', { name: 'Setup' });
  if (await setup.isVisible({ timeout: 2_000 }).catch(() => false)) {
    await setup.getByRole('button', { name: 'Close', exact: true }).last().click();
  }
  await dismissNewChatLanding(page);
  await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
}

test('a schedule review reloads a newer save after a failed detail refresh and updates the pinned revision with fresh consent', async () => {
  await withChromiumFixture('workflow-schedule-review', async ({ page, integration, withExpectedConsoleErrors, assertNoBrowserErrors }, phase) => {
    const { client, executionDirs } = integration;
    const definitionId = crypto.randomUUID();
    const name = 'Synthetic schedule review';
    const first = await publishDefinition(client, {
      definitionId, name, expression: 'inputs["text"]',
    });
    const anchor = minuteAfter(15);
    const end = minuteAfter(60 * 24);
    const recurring = { type: 'recurring' as const, firstRunAtUtc: anchor, intervalMinutes: 60, endAtUtc: end };
    const target = { executorId: client.executorId, agentId: 'shell', projectPath: executionDirs.project };
    const config: WorkflowScheduleConfig = {
      definitionId, revision: first.revision, target,
      inputs: { text: 'initial synthetic input' }, budget: { maxLaunches: 1 },
      schedule: recurring, name, maxFirings: 2,
    };
    const initial = await client.getScheduledPrompts();
    const createdPreview = await client.post<WorkflowSchedulePreviewResponse>(SCHEDULE_PREVIEW_PATH, config);
    const created = await client.post<CreateScheduledPromptResponse>(SCHEDULES_PATH, {
      config, configDigest: createdPreview.configDigest, expectedRevision: initial.revision,
    } satisfies CreateWorkflowScheduleRequest);
    const promptId = created.scheduledPrompt.id;
    const createdSnapshot = created.snapshot;
    bunExpect(created.scheduledPrompt).toMatchObject({
      id: promptId, enabled: true, name,
      schedule: { type: 'recurring', intervalMinutes: 60, nextRunAt: anchor, endAt: end },
      target: {
        type: 'published-workflow', definitionId, revision: first.revision, target,
        inputs: config.inputs, budget: config.budget, remainingFirings: 2,
      },
    });
    const second = await publishDefinition(client, {
      definitionId, name, expectedRevision: first.revision, expression: '"synthetic revision two"',
    });
    bunExpect(second).toMatchObject({ definitionId, revision: first.revision + 1 });
    bunExpect(second.bundleDigest).not.toBe(first.bundleDigest);

    await openWorkspace(page, integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    const schedules = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
    const scheduleRow = schedules.getByRole('article').filter({ hasText: name });
    await expect(scheduleRow).toBeVisible();
    const status = scheduleRow.locator('[data-slot="workflow-schedule-status"]');
    await expect(status).toHaveText('Uses earlier save');
    const reviewButton = scheduleRow.locator('[data-workflow-schedule-review-update]');
    await expect(reviewButton).toBeEnabled();

    phase('opening the earlier-save review');
    await reviewButton.click();
    const dialog = page.locator('[data-workflow-schedule-review]');
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole('heading', { name: `Update schedule ${name}`, exact: true })).toBeVisible();
    const sourceDiff = dialog.locator('[data-workflow-source-diff]');
    await expect(sourceDiff).toContainText('synthetic revision two');
    const comparison = dialog.locator('table[data-workflow-schedule-target-comparison]');
    await expect(comparison).toBeVisible();
    const targetCell = (row: string, kind: 'current' | 'proposed') =>
      dialog.locator(`[data-workflow-schedule-target-row="${row}"] [data-workflow-schedule-target-${kind}]`);
    await expect(targetCell('executor', 'current')).toHaveText(client.executorId);
    await expect(targetCell('executor', 'proposed')).toHaveText(client.executorId);
    await expect(targetCell('folder', 'current')).toHaveText(executionDirs.project);
    await expect(targetCell('folder', 'proposed')).toHaveText(executionDirs.project);
    await expect(targetCell('agent', 'current')).toHaveText('shell');
    await expect(targetCell('agent', 'proposed')).toHaveText('shell');
    await expect(targetCell('budget', 'current')).toHaveText('1');
    await expect(targetCell('budget', 'proposed')).toHaveText('1');
    const input = dialog.getByLabel('text (text)', { exact: true });
    const budget = dialog.getByLabel('Launch budget', { exact: true });
    await expect(input).toHaveValue('initial synthetic input');
    await expect(budget).toHaveValue('1');
    const previewButton = dialog.locator('[data-workflow-schedule-preview]');
    const updateButton = dialog.locator('[data-workflow-schedule-save]');
    await expect(previewButton).toBeEnabled();
    await expect(updateButton).toBeDisabled();
    await expect(dialog.locator('[data-workflow-schedule-stale]')).toHaveCount(0);

    let updatePreviewRequests = 0;
    page.on('request', (request) => {
      if (request.method() === 'POST' && new URL(request.url()).pathname === SCHEDULE_UPDATE_PREVIEW_PATH) {
        updatePreviewRequests += 1;
      }
    });

    phase('observing a newer save through the server check');
    const third = await publishDefinition(client, {
      definitionId, name, expectedRevision: second.revision, expression: '"synthetic revision three"',
    });
    bunExpect(third).toMatchObject({ definitionId, revision: second.revision + 1 });
    await previewButton.click();
    const stale = dialog.locator('[data-workflow-schedule-stale]');
    await expect(stale).toBeVisible();
    const reload = dialog.locator('[data-workflow-schedule-reload]');
    await expect(reload).toBeEnabled();
    await expect(previewButton).toBeDisabled();
    await expect(updateButton).toBeDisabled();
    await expect(dialog.getByRole('checkbox', { name: /^Approve this updated schedule/ })).toHaveCount(0);
    await expect(dialog.locator('[data-workflow-preview-summary]')).toHaveCount(0);
    bunExpect(updatePreviewRequests).toBe(0);

    phase('failing one detail refresh during reload');
    const isDetailRequest = (url: URL) => url.pathname.endsWith('/api/v1/workflows/definitions/detail');
    let failedDetail = false;
    const failOnce = async (route: Route) => {
      if (failedDetail) {
        await route.continue();
        return;
      }
      failedDetail = true;
      await route.abort('failed');
    };
    await page.route(isDetailRequest, failOnce);
    await withExpectedConsoleErrors(['Failed to load resource: net::ERR_FAILED'], async () => {
      await reload.click();
      const reloadError = dialog.locator('[data-workflow-schedule-reload-error]');
      await expect(reloadError).toBeVisible();
      await expect(stale).toBeVisible();
      await expect(reload).toBeEnabled();
      await expect(previewButton).toBeDisabled();
      await expect(updateButton).toBeDisabled();
      await expect(input).toBeDisabled();
    });
    bunExpect(failedDetail).toBe(true);
    await page.unroute(isDetailRequest, failOnce);

    phase('reloading the latest save after the failed refresh');
    await reload.click();
    await expect(stale).toHaveCount(0);
    await expect(dialog.locator('[data-workflow-schedule-reload-error]')).toHaveCount(0);
    await expect(sourceDiff).toContainText('synthetic revision three');
    await expect(previewButton).toBeEnabled();
    await expect(updateButton).toBeDisabled();
    await expect(input).toBeEnabled();
    await expect(input).toHaveValue('initial synthetic input');

    phase('correcting the proposal and previewing the new save');
    await input.fill('updated synthetic input');
    await budget.fill('2');
    await expect(targetCell('budget', 'current')).toHaveText('1');
    await expect(targetCell('budget', 'proposed')).toHaveText('2');
    await expect(targetCell('executor', 'proposed')).toHaveText(client.executorId);
    await expect(targetCell('folder', 'proposed')).toHaveText(executionDirs.project);
    await expect(targetCell('agent', 'proposed')).toHaveText('shell');
    const updatedConfig: WorkflowScheduleConfig = {
      definitionId, revision: third.revision, target,
      inputs: { text: 'updated synthetic input' }, budget: { maxLaunches: 2 },
      schedule: recurring, name, maxFirings: 2,
    };
    const previewing = page.waitForResponse(response =>
      response.request().method() === 'POST'
      && new URL(response.url()).pathname === SCHEDULE_UPDATE_PREVIEW_PATH);
    await previewButton.click();
    const previewReply = await previewing;
    bunExpect(previewReply.status()).toBe(200);
    const previewBody = previewReply.request().postDataJSON() as PreviewWorkflowScheduleUpdateRequest;
    bunExpect(previewBody).toEqual({
      id: promptId, expectedRevision: createdSnapshot.revision,
      expectedWorkflowRevision: first.revision, config: updatedConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest);
    const previewResponse = await previewReply.json() as WorkflowSchedulePreviewResponse;
    bunExpect(previewResponse.configDigest).toMatch(/^sha256:/);
    bunExpect(updatePreviewRequests).toBe(1);
    await expect(dialog.locator('[data-workflow-preview-summary]')).toBeVisible();
    const approve = dialog.getByRole('checkbox', { name: /^Approve this updated schedule/ });
    await expect(approve).toBeVisible();
    await expect(approve).not.toBeChecked();
    await expect(updateButton).toBeDisabled();

    phase('approving and updating the schedule');
    await approve.check();
    await expect(updateButton).toBeEnabled();
    const updating = page.waitForResponse(response =>
      response.request().method() === 'PUT'
      && new URL(response.url()).pathname === SCHEDULES_PATH);
    await updateButton.click();
    const updateReply = await updating;
    bunExpect(updateReply.status()).toBe(200);
    const updateBody = updateReply.request().postDataJSON() as UpdateWorkflowScheduleRequest;
    bunExpect(updateBody).toEqual({
      id: promptId, expectedRevision: createdSnapshot.revision,
      expectedWorkflowRevision: first.revision, config: updatedConfig,
      configDigest: previewResponse.configDigest,
    } satisfies UpdateWorkflowScheduleRequest);
    const updated = await updateReply.json() as CreateScheduledPromptResponse;
    bunExpect(updated.success).toBe(true);
    await expect(dialog).toHaveCount(0);
    const schedulesDialog = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
    await expect(schedulesDialog).toBeVisible();
    const scheduledRow = schedulesDialog.getByRole('article').filter({ hasText: name });
    await expect(scheduledRow).toBeVisible();
    await expect(scheduledRow.locator('[data-slot="scheduled-prompt-target"]')).toContainText('2 firings left');
    await expect(scheduledRow.locator('[data-slot="workflow-schedule-status"]')).toHaveText('Uses latest save');

    phase('confirming the updated schedule kept its identity and remaining budget');
    const snapshot = await client.getScheduledPrompts();
    bunExpect(snapshot).toEqual(updated.snapshot);
    bunExpect(snapshot.revision).toBe(createdSnapshot.revision + 1);
    bunExpect(snapshot.prompts).toHaveLength(1);
    bunExpect(snapshot.prompts[0]).toMatchObject({
      id: promptId,
      enabled: true,
      name,
      prompt: created.scheduledPrompt.prompt,
      createdAt: created.scheduledPrompt.createdAt,
      schedule: created.scheduledPrompt.schedule,
      target: {
        type: 'published-workflow',
        definitionId,
        revision: third.revision,
        target,
        inputs: { text: 'updated synthetic input' },
        budget: { maxLaunches: 2 },
        remainingFirings: 2,
      },
    });
    bunExpect(snapshot.runLog).toEqual(createdSnapshot.runLog);
    bunExpect((await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
    assertNoBrowserErrors();
  }, undefined, {
    executionBackend: 'local',
  });
}, 180_000);
