import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { AuthSessionResponse, ChangePasswordRequest } from '../../../contract/auth.js';
import type {
  CreateScheduledPromptResponse, CreateWorkflowScheduleRequest,
  PreviewWorkflowScheduleUpdateRequest, ScheduledPromptsSnapshot,
  UpdateWorkflowScheduleRequest, WorkflowScheduleConfig, WorkflowSchedulePreviewResponse,
} from '../../../contract/scheduled-prompts.js';
import type {
  WorkflowBudget, WorkflowDefinition, WorkflowPublishRequest, WorkflowTarget,
} from '../../../contract/workflow-types.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const MINUTE_MS = 60_000;
const workflowSchedulePath = '/api/v1/scheduled-prompts/workflows';
const workflowSchedulePreviewPath = `${workflowSchedulePath}/preview`;
const workflowScheduleUpdatePreviewPath = `${workflowSchedulePath}/update-preview`;
const serverEnvironment = { GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1' };

function minuteAfter(minutes: number): string {
  return new Date(Math.ceil((Date.now() + minutes * MINUTE_MS) / MINUTE_MS) * MINUTE_MS).toISOString();
}

function soonestMinuteAfterLead(leadMs: number): string {
  return new Date(Math.ceil((Date.now() + leadMs) / MINUTE_MS) * MINUTE_MS).toISOString();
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
  return client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
    requestId: crypto.randomUUID(),
    definitionId: input.definitionId,
    ...(input.expectedRevision === undefined ? {} : { expectedRevision: input.expectedRevision }),
    name: input.name,
    bundle,
  } satisfies WorkflowPublishRequest);
}

async function refusal(promise: Promise<unknown>, status: number, errorCode?: string): Promise<void> {
  expect(await rejectionOf(promise)).toMatchObject(
    errorCode === undefined ? { status } : { status, body: { errorCode } },
  );
}

async function putSchedule(client: GarconTestClient, request: UpdateWorkflowScheduleRequest): Promise<CreateScheduledPromptResponse> {
  const response = await client.fetch(workflowSchedulePath, {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(request),
  });
  expect(response.status).toBe(200);
  return await response.json() as CreateScheduledPromptResponse;
}

test('workflow schedule updates replace the pinned save with fresh consent while keeping locked identity', async () => {
  await withIntegrationFixture('workflow-schedule-updates', async fixture => {
    const { client } = fixture;
    const definitionId = crypto.randomUUID();
    const otherDefinitionId = crypto.randomUUID();
    const name = 'Synthetic update schedule';
    const first = await publishDefinition(client, {
      definitionId, name, expression: 'inputs["text"]',
    });
    const other = await publishDefinition(client, {
      definitionId: otherDefinitionId, name: 'Synthetic other schedule', expression: 'inputs["text"]',
    });
    const anchor = minuteAfter(15);
    const end = minuteAfter(60 * 24);
    const updatedProject = join(fixture.executionDirs.project, 'updated-project');
    await mkdir(updatedProject, { recursive: true });
    const baseTarget: WorkflowTarget = {
      executorId: client.executorId, agentId: 'shell', projectPath: fixture.executionDirs.project,
    };
    const recurringSchedule = {
      type: 'recurring' as const, firstRunAtUtc: anchor, intervalMinutes: 60, endAtUtc: end,
    };
    const config: WorkflowScheduleConfig = {
      definitionId, revision: first.revision, target: baseTarget,
      inputs: { text: 'initial synthetic input' }, budget: { maxLaunches: 1 },
      schedule: recurringSchedule, name, maxFirings: 2,
    };
    const initial = await client.getScheduledPrompts();
    const createdPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, config,
    );
    const created = await client.post<CreateScheduledPromptResponse>(workflowSchedulePath, {
      config, configDigest: createdPreview.configDigest, expectedRevision: initial.revision,
    } satisfies CreateWorkflowScheduleRequest);
    const promptId = created.scheduledPrompt.id;
    const createdSnapshot = created.snapshot;
    expect(created.scheduledPrompt).toMatchObject({
      enabled: true, name,
      schedule: { type: 'recurring', intervalMinutes: 60, nextRunAt: anchor, endAt: end },
      target: {
        type: 'published-workflow', definitionId, revision: first.revision, target: baseTarget,
        inputs: config.inputs, budget: config.budget, remainingFirings: 2,
      },
    });
    expect(createdSnapshot.revision).toBe(initial.revision + 1);
    expect(createdSnapshot.prompts).toEqual([created.scheduledPrompt]);
    expect(createdSnapshot.runLog).toEqual([]);

    const second = await publishDefinition(client, {
      definitionId, name, expectedRevision: first.revision, expression: '"synthetic revision two"',
    });
    expect(second).toMatchObject({ definitionId, revision: first.revision + 1 });
    expect(second.bundleDigest).not.toBe(first.bundleDigest);
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    const updatedTarget: WorkflowTarget = {
      executorId: client.executorId, agentId: 'shell', projectPath: updatedProject,
    };
    const updatedBudget: WorkflowBudget = { maxLaunches: 2 };
    const updatedConfig: WorkflowScheduleConfig = {
      definitionId, revision: second.revision, target: updatedTarget,
      inputs: { text: 'updated synthetic input' }, budget: updatedBudget,
      schedule: recurringSchedule, name, maxFirings: 2,
    };
    const proposedCreatePreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, updatedConfig,
    );
    const updatePreviewRequest = {
      id: promptId, expectedRevision: createdSnapshot.revision,
      expectedWorkflowRevision: first.revision, config: updatedConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const updatePreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, updatePreviewRequest,
    );
    expect(Object.keys(updatePreview).sort()).toEqual(['configDigest', 'preview']);
    expect(updatePreview.preview).toEqual(proposedCreatePreview.preview);
    expect(updatePreview.configDigest).toMatch(/^sha256:/);
    expect(updatePreview.configDigest).not.toBe(createdPreview.configDigest);
    expect(updatePreview.configDigest).not.toBe(proposedCreatePreview.configDigest);
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...updatePreviewRequest, id: 'synthetic-missing-schedule',
    }), 404, 'SCHEDULED_PROMPT_NOT_FOUND');
    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...updatePreviewRequest, expectedRevision: createdSnapshot.revision + 1,
    }), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...updatePreviewRequest, expectedWorkflowRevision: second.revision,
    }), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...updatePreviewRequest, config: { ...updatedConfig, revision: 99 },
    }), 404, 'WORKFLOW_NOT_FOUND');
    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...updatePreviewRequest, config: { ...updatedConfig, inputs: { wrong: 'synthetic missing input' } },
    }), 409, 'WORKFLOW_PREVIEW_CHANGED');

    const lockedConfigs: WorkflowScheduleConfig[] = [
      { ...updatedConfig, definitionId: other.definitionId, revision: other.revision },
      { ...updatedConfig, name: 'Synthetic renamed schedule' },
      { ...updatedConfig, schedule: { type: 'once', runAtUtc: anchor } },
      { ...updatedConfig, schedule: { ...recurringSchedule, firstRunAtUtc: minuteAfter(75) } },
      { ...updatedConfig, schedule: { ...recurringSchedule, intervalMinutes: 30 } },
      { ...updatedConfig, schedule: { ...recurringSchedule, endAtUtc: minuteAfter(60 * 25) } },
      { ...updatedConfig, maxFirings: 3 },
      { ...updatedConfig, maxFirings: 1 },
      { ...updatedConfig, maxFirings: 0 },
    ];
    for (const lockedConfig of lockedConfigs) {
      await refusal(client.post(workflowScheduleUpdatePreviewPath, {
        ...updatePreviewRequest, config: lockedConfig,
      }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    }
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    const validPut = {
      ...updatePreviewRequest, configDigest: updatePreview.configDigest,
    } satisfies UpdateWorkflowScheduleRequest;
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, expectedRevision: createdSnapshot.revision + 1,
    }), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, expectedWorkflowRevision: second.revision,
    }), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, configDigest: createdPreview.configDigest,
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, configDigest: proposedCreatePreview.configDigest,
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, configDigest: 'sha256:synthetic-wrong-digest',
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, config: { ...updatedConfig, inputs: { text: 'tampered after preview' } },
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, config: { ...updatedConfig, budget: { maxLaunches: 3 } },
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);
    const paused = await client.put<{ success: true; snapshot: ScheduledPromptsSnapshot }>(
      '/api/v1/scheduled-prompts/enabled',
      { id: promptId, expectedRevision: createdSnapshot.revision, enabled: false },
    );
    expect(paused.snapshot.revision).toBe(createdSnapshot.revision + 1);
    expect(paused.snapshot.prompts).toEqual([expect.objectContaining({ id: promptId, enabled: false })]);
    await refusal(client.put(workflowSchedulePath, validPut), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    const resumed = await client.put<{ success: true; snapshot: ScheduledPromptsSnapshot }>(
      '/api/v1/scheduled-prompts/enabled',
      { id: promptId, expectedRevision: paused.snapshot.revision, enabled: true },
    );
    expect(resumed.snapshot.revision).toBe(paused.snapshot.revision + 1);
    expect(resumed.snapshot.prompts).toEqual([expect.objectContaining({ id: promptId, enabled: true })]);
    const refreshedRequest = {
      ...updatePreviewRequest, expectedRevision: resumed.snapshot.revision,
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, expectedRevision: resumed.snapshot.revision,
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    const refreshedPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, refreshedRequest,
    );
    expect(refreshedPreview.configDigest).not.toBe(updatePreview.configDigest);
    const acceptedPut = {
      ...refreshedRequest, configDigest: refreshedPreview.configDigest,
    } satisfies UpdateWorkflowScheduleRequest;
    const updated = await putSchedule(client, acceptedPut);
    expect(Object.keys(updated).sort()).toEqual(['scheduledPrompt', 'snapshot', 'success']);
    expect(updated.success).toBe(true);
    expect(updated.scheduledPrompt).toMatchObject({
      id: promptId, enabled: true, name,
      schedule: created.scheduledPrompt.schedule,
      prompt: created.scheduledPrompt.prompt,
      createdAt: created.scheduledPrompt.createdAt,
      target: {
        type: 'published-workflow', definitionId, revision: second.revision,
        target: updatedTarget, inputs: updatedConfig.inputs, budget: updatedBudget,
        remainingFirings: 2,
      },
    });
    expect(updated.snapshot.revision).toBe(resumed.snapshot.revision + 1);
    expect(updated.snapshot.prompts).toEqual([updated.scheduledPrompt]);
    expect(updated.snapshot.runLog).toEqual(createdSnapshot.runLog);
    expect(await client.getScheduledPrompts()).toEqual(updated.snapshot);

    await refusal(client.put(workflowSchedulePath, acceptedPut), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    expect(await client.getScheduledPrompts()).toEqual(updated.snapshot);

    const third = await publishDefinition(client, {
      definitionId, name, expectedRevision: second.revision, expression: '"synthetic revision three"',
    });
    expect(third).toMatchObject({ definitionId, revision: second.revision + 1 });
    expect(await client.getScheduledPrompts()).toEqual(updated.snapshot);

    const thirdPreviewRequest = {
      id: promptId, expectedRevision: updated.snapshot.revision,
      expectedWorkflowRevision: second.revision, config: { ...updatedConfig, revision: third.revision },
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const thirdPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, thirdPreviewRequest,
    );
    const thirdPut = {
      ...thirdPreviewRequest, configDigest: thirdPreview.configDigest,
    } satisfies UpdateWorkflowScheduleRequest;
    await refusal(client.put(workflowSchedulePath, {
      ...thirdPut, expectedWorkflowRevision: third.revision,
    }), 409, 'SCHEDULED_PROMPT_REVISION_CONFLICT');
    const thirdUpdated = await putSchedule(client, thirdPut);
    expect(thirdUpdated.scheduledPrompt).toMatchObject({
      id: promptId,
      target: { type: 'published-workflow', definitionId, revision: third.revision, remainingFirings: 2 },
    });
    expect(thirdUpdated.snapshot.revision).toBe(updated.snapshot.revision + 1);
    expect(await client.getScheduledPrompts()).toEqual(thirdUpdated.snapshot);

    const fourth = await publishDefinition(client, {
      definitionId, name, expectedRevision: third.revision, expression: '"synthetic revision three"',
    });
    expect(fourth.revision).toBe(third.revision + 1);
    expect(fourth.bundleDigest).toBe(third.bundleDigest);
    expect(await client.getScheduledPrompts()).toEqual(thirdUpdated.snapshot);
    const fourthPreviewRequest = {
      id: promptId, expectedRevision: thirdUpdated.snapshot.revision,
      expectedWorkflowRevision: third.revision, config: { ...updatedConfig, revision: fourth.revision },
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const fourthPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, fourthPreviewRequest,
    );
    const fourthUpdated = await putSchedule(client, {
      ...fourthPreviewRequest, configDigest: fourthPreview.configDigest,
    });
    expect(fourthUpdated.scheduledPrompt).toMatchObject({
      id: promptId,
      target: { type: 'published-workflow', definitionId, revision: fourth.revision, remainingFirings: 2 },
    });
    expect(fourthUpdated.snapshot.revision).toBe(thirdUpdated.snapshot.revision + 1);
  }, { projectRoots: 'separate', serverEnvironment });
}, 90_000);

test('a schedule update rejects a proposed save superseded by a newer identical save', async () => {
  await withIntegrationFixture('workflow-schedule-superseded-save', async fixture => {
    const { client } = fixture;
    const definitionId = crypto.randomUUID();
    const name = 'Synthetic superseded save schedule';
    const first = await publishDefinition(client, {
      definitionId, name, expression: 'inputs["text"]',
    });
    const anchor = minuteAfter(15);
    const end = minuteAfter(60 * 24);
    const target: WorkflowTarget = {
      executorId: client.executorId, agentId: 'shell', projectPath: fixture.executionDirs.project,
    };
    const recurringSchedule = {
      type: 'recurring' as const, firstRunAtUtc: anchor, intervalMinutes: 60, endAtUtc: end,
    };
    const config: WorkflowScheduleConfig = {
      definitionId, revision: first.revision, target,
      inputs: { text: 'synthetic pinned input' }, budget: { maxLaunches: 1 },
      schedule: recurringSchedule, name, maxFirings: 2,
    };
    const initial = await client.getScheduledPrompts();
    const createdPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, config,
    );
    const created = await client.post<CreateScheduledPromptResponse>(workflowSchedulePath, {
      config, configDigest: createdPreview.configDigest, expectedRevision: initial.revision,
    } satisfies CreateWorkflowScheduleRequest);
    const promptId = created.scheduledPrompt.id;
    const createdSnapshot = created.snapshot;
    expect(created.scheduledPrompt).toMatchObject({
      id: promptId, enabled: true, name,
      target: {
        type: 'published-workflow', definitionId, revision: first.revision, remainingFirings: 2,
      },
    });

    const second = await publishDefinition(client, {
      definitionId, name, expectedRevision: first.revision, expression: '"synthetic reviewed save"',
    });
    expect(second).toMatchObject({ definitionId, revision: first.revision + 1 });
    const updatedConfig: WorkflowScheduleConfig = {
      ...config, revision: second.revision,
      inputs: { text: 'synthetic reviewed input' }, budget: { maxLaunches: 2 },
    };
    const reviewedPreviewRequest = {
      id: promptId, expectedRevision: createdSnapshot.revision,
      expectedWorkflowRevision: first.revision, config: updatedConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const reviewedPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, reviewedPreviewRequest,
    );
    expect(reviewedPreview.configDigest).toMatch(/^sha256:/);
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    const third = await publishDefinition(client, {
      definitionId, name, expectedRevision: second.revision, expression: '"synthetic reviewed save"',
    });
    expect(third).toMatchObject({ definitionId, revision: second.revision + 1 });
    expect(third.bundleDigest).toBe(second.bundleDigest);
    expect(third.bundleDigest).not.toBe(first.bundleDigest);
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    const reviewedPut = {
      ...reviewedPreviewRequest, configDigest: reviewedPreview.configDigest,
    } satisfies UpdateWorkflowScheduleRequest;
    await refusal(client.put(workflowSchedulePath, reviewedPut), 409, 'WORKFLOW_CONFLICT');
    await refusal(client.post(workflowScheduleUpdatePreviewPath, reviewedPreviewRequest), 409, 'WORKFLOW_CONFLICT');
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    const supersededCreatePreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, updatedConfig,
    );
    expect(supersededCreatePreview.configDigest).not.toBe(reviewedPreview.configDigest);
    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...reviewedPreviewRequest, config: { ...updatedConfig, revision: 999 },
    }), 404, 'WORKFLOW_NOT_FOUND');
    await refusal(client.put(workflowSchedulePath, {
      ...reviewedPut, config: { ...updatedConfig, revision: 999 },
    }), 404, 'WORKFLOW_NOT_FOUND');
    expect(await client.getScheduledPrompts()).toEqual(createdSnapshot);

    const latestConfig: WorkflowScheduleConfig = { ...updatedConfig, revision: third.revision };
    const latestPreviewRequest = {
      id: promptId, expectedRevision: createdSnapshot.revision,
      expectedWorkflowRevision: first.revision, config: latestConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const latestPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, latestPreviewRequest,
    );
    expect(latestPreview.configDigest).not.toBe(reviewedPreview.configDigest);
    expect(latestPreview.preview.bundleDigest).toBe(supersededCreatePreview.preview.bundleDigest);
    expect(latestPreview.preview.actions).toEqual(supersededCreatePreview.preview.actions);
    expect(latestPreview.preview.previewDigest).not.toBe(supersededCreatePreview.preview.previewDigest);
    const updated = await putSchedule(client, {
      ...latestPreviewRequest, configDigest: latestPreview.configDigest,
    });
    expect(updated.scheduledPrompt).toMatchObject({
      id: promptId, enabled: true, name,
      schedule: created.scheduledPrompt.schedule,
      prompt: created.scheduledPrompt.prompt,
      createdAt: created.scheduledPrompt.createdAt,
      target: {
        type: 'published-workflow', definitionId, revision: third.revision,
        target, inputs: latestConfig.inputs, budget: latestConfig.budget, remainingFirings: 2,
      },
    });
    expect(updated.snapshot.revision).toBe(createdSnapshot.revision + 1);
    expect(updated.snapshot.prompts).toEqual([updated.scheduledPrompt]);
    expect(updated.snapshot.runLog).toEqual(createdSnapshot.runLog);
    expect(await client.getScheduledPrompts()).toEqual(updated.snapshot);
  }, { projectRoots: 'separate', serverEnvironment });
}, 60_000);

test('workflow schedule updates require browser authority, fresh update consent and a current approver grant', async () => {
  await withIntegrationFixture('workflow-schedule-update-consent', async fixture => {
    const { client } = fixture;
    const definitionId = crypto.randomUUID();
    const name = 'Synthetic consent schedule';
    const first = await publishDefinition(client, {
      definitionId, name, expression: 'inputs["text"]',
    });
    const anchor = minuteAfter(15);
    const target: WorkflowTarget = {
      executorId: client.executorId, agentId: 'shell', projectPath: fixture.executionDirs.project,
    };
    const config: WorkflowScheduleConfig = {
      definitionId, revision: first.revision, target,
      inputs: { text: 'synthetic consent input' }, budget: { maxLaunches: 1 },
      schedule: { type: 'once', runAtUtc: anchor }, name, maxFirings: 1,
    };
    const initial = await client.getScheduledPrompts();
    const createdPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, config,
    );
    const created = await client.post<CreateScheduledPromptResponse>(workflowSchedulePath, {
      config, configDigest: createdPreview.configDigest, expectedRevision: initial.revision,
    } satisfies CreateWorkflowScheduleRequest);
    const promptId = created.scheduledPrompt.id;
    const second = await publishDefinition(client, {
      definitionId, name, expectedRevision: first.revision, expression: '"synthetic consent replacement"',
    });
    const updatedConfig: WorkflowScheduleConfig = {
      ...config, revision: second.revision,
      inputs: { text: 'synthetic consent updated input' }, budget: { maxLaunches: 2 },
    };
    const updatePreviewRequest = {
      id: promptId, expectedRevision: created.snapshot.revision,
      expectedWorkflowRevision: first.revision, config: updatedConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const base = fixture.garcon.baseUrl;
    const raw = (path: string, method: string, body: unknown, token?: string) => fetch(`${base}${path}`, {
      method,
      headers: {
        'content-type': 'application/json',
        ...(token === undefined ? {} : { authorization: `Bearer ${token}` }),
      },
      body: JSON.stringify(body),
    });
    expect((await raw(workflowScheduleUpdatePreviewPath, 'POST', updatePreviewRequest)).status).toBe(401);
    expect((await raw(workflowSchedulePath, 'PUT', {
      ...updatePreviewRequest, configDigest: 'sha256:synthetic-digest',
    })).status).toBe(401);
    expect((await raw(workflowScheduleUpdatePreviewPath, 'POST', updatePreviewRequest, 'synthetic-invalid-token')).status).toBe(401);
    expect((await raw(workflowSchedulePath, 'PUT', {
      ...updatePreviewRequest, configDigest: 'sha256:synthetic-digest',
    }, 'synthetic-invalid-token')).status).toBe(401);

    await refusal(client.post(workflowScheduleUpdatePreviewPath, updatedConfig), 400, 'WORKFLOW_VALIDATION_FAILED');
    await refusal(client.post(workflowSchedulePreviewPath, updatePreviewRequest), 400, 'WORKFLOW_VALIDATION_FAILED');
    await refusal(client.post(workflowScheduleUpdatePreviewPath, {
      ...updatePreviewRequest, id: 'synthetic-missing-schedule',
    }), 404, 'SCHEDULED_PROMPT_NOT_FOUND');

    const proposedCreatePreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, updatedConfig,
    );
    const updatePreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, updatePreviewRequest,
    );
    expect(Object.keys(updatePreview).sort()).toEqual(['configDigest', 'preview']);
    expect(updatePreview.preview).toEqual(proposedCreatePreview.preview);
    expect(updatePreview.configDigest).not.toBe(createdPreview.configDigest);
    expect(updatePreview.configDigest).not.toBe(proposedCreatePreview.configDigest);
    expect(await client.getScheduledPrompts()).toEqual(created.snapshot);

    const validPut = {
      ...updatePreviewRequest, configDigest: updatePreview.configDigest,
    } satisfies UpdateWorkflowScheduleRequest;
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, configDigest: createdPreview.configDigest,
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, configDigest: proposedCreatePreview.configDigest,
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, configDigest: '',
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    await refusal(client.put(workflowSchedulePath, {
      ...validPut, config: { ...updatedConfig, budget: { maxLaunches: 3 } },
    }), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    const missingDigest: Omit<UpdateWorkflowScheduleRequest, 'configDigest'> = updatePreviewRequest;
    await refusal(client.put(workflowSchedulePath, missingDigest), 400, 'WORKFLOW_VALIDATION_FAILED');
    expect(await client.getScheduledPrompts()).toEqual(created.snapshot);

    const updated = await putSchedule(client, validPut);
    expect(updated.scheduledPrompt).toMatchObject({
      id: promptId, enabled: true,
      target: {
        type: 'published-workflow', definitionId, revision: second.revision, remainingFirings: 1,
      },
    });
    expect(updated.snapshot.revision).toBe(created.snapshot.revision + 1);
    expect(await client.getScheduledPrompts()).toEqual(updated.snapshot);

    const third = await publishDefinition(client, {
      definitionId, name, expectedRevision: second.revision, expression: '"synthetic consent third"',
    });
    expect(third).toMatchObject({ definitionId, revision: second.revision + 1 });
    const thirdPreviewRequest = {
      id: promptId, expectedRevision: updated.snapshot.revision,
      expectedWorkflowRevision: second.revision, config: { ...updatedConfig, revision: third.revision },
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const thirdPreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, thirdPreviewRequest,
    );
    const thirdPut = {
      ...thirdPreviewRequest, configDigest: thirdPreview.configDigest,
    } satisfies UpdateWorkflowScheduleRequest;

    const credentials = fixture.garcon.credentials!;
    const rotation = await raw('/api/v1/auth/password', 'PATCH', {
      currentPassword: credentials.password, newPassword: 'synthetic-updated-password',
    } satisfies ChangePasswordRequest, fixture.garcon.authToken!);
    expect(rotation.status).toBe(200);
    const rotated = await rotation.json() as AuthSessionResponse;
    expect(rotated.token).toEqual(expect.any(String));
    expect((await raw(workflowScheduleUpdatePreviewPath, 'POST', thirdPreviewRequest, fixture.garcon.authToken!)).status).toBe(401);
    const stalePreview = await raw(workflowScheduleUpdatePreviewPath, 'POST', thirdPreviewRequest, rotated.token);
    expect(stalePreview.status).toBe(409);
    expect(await stalePreview.json()).toMatchObject({
      success: false, errorCode: 'WORKFLOW_CONFLICT',
    });
    const staleRefusal = await raw(workflowSchedulePath, 'PUT', thirdPut, rotated.token);
    expect(staleRefusal.status).toBe(409);
    expect(await staleRefusal.json()).toMatchObject({
      success: false, errorCode: 'WORKFLOW_CONFLICT',
    });
    const retainedResponse = await fetch(`${base}/api/v1/scheduled-prompts`, {
      headers: { authorization: `Bearer ${rotated.token}` },
    });
    expect(retainedResponse.status).toBe(200);
    expect(await retainedResponse.json()).toEqual(updated.snapshot);
  }, { projectRoots: 'separate', serverEnvironment });
}, 60_000);

test('a paused workflow schedule keeps its past anchor when updated while creation rejects the same anchor', async () => {
  await withIntegrationFixture('workflow-schedule-paused-anchor', async fixture => {
    const { client } = fixture;
    const definitionId = crypto.randomUUID();
    const name = 'Synthetic paused schedule';
    const first = await publishDefinition(client, {
      definitionId, name, expression: 'inputs["text"]',
    });
    const anchor = soonestMinuteAfterLead(30_000);
    const target: WorkflowTarget = {
      executorId: client.executorId, agentId: 'shell', projectPath: fixture.executionDirs.project,
    };
    const schedule = {
      type: 'recurring' as const, firstRunAtUtc: anchor, intervalMinutes: 60, endAtUtc: null,
    };
    const config: WorkflowScheduleConfig = {
      definitionId, revision: first.revision, target,
      inputs: { text: 'synthetic paused input' }, budget: { maxLaunches: 1 },
      schedule, name, maxFirings: 2,
    };
    const initial = await client.getScheduledPrompts();
    const preview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowSchedulePreviewPath, config,
    );
    const created = await client.post<CreateScheduledPromptResponse>(workflowSchedulePath, {
      config, configDigest: preview.configDigest, expectedRevision: initial.revision,
    } satisfies CreateWorkflowScheduleRequest);
    const promptId = created.scheduledPrompt.id;
    const paused = await client.put<{ success: true; snapshot: ScheduledPromptsSnapshot }>(
      '/api/v1/scheduled-prompts/enabled',
      { id: promptId, expectedRevision: created.snapshot.revision, enabled: false },
    );
    expect(paused.snapshot.revision).toBe(created.snapshot.revision + 1);
    expect(paused.snapshot.prompts).toEqual([expect.objectContaining({
      id: promptId, enabled: false, name,
      schedule: { type: 'recurring', intervalMinutes: 60, nextRunAt: anchor, endAt: null },
    })]);
    const pausedSnapshot = paused.snapshot;
    const waitMs = Date.parse(anchor) + 2_000 - Date.now();
    if (waitMs > 0) await Bun.sleep(waitMs);
    expect(await client.getScheduledPrompts()).toEqual(pausedSnapshot);

    const second = await publishDefinition(client, {
      definitionId, name, expectedRevision: first.revision, expression: '"synthetic paused replacement"',
    });
    const updatedConfig: WorkflowScheduleConfig = { ...config, revision: second.revision };
    await refusal(client.post(workflowSchedulePreviewPath, updatedConfig), 400, 'SCHEDULED_PROMPT_VALIDATION_FAILED');
    const updatePreviewRequest = {
      id: promptId, expectedRevision: pausedSnapshot.revision,
      expectedWorkflowRevision: first.revision, config: updatedConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest;
    const updatePreview = await client.post<WorkflowSchedulePreviewResponse>(
      workflowScheduleUpdatePreviewPath, updatePreviewRequest,
    );
    const updated = await putSchedule(client, {
      ...updatePreviewRequest, configDigest: updatePreview.configDigest,
    });
    expect(updated.scheduledPrompt).toMatchObject({
      id: promptId, enabled: false, name,
      createdAt: created.scheduledPrompt.createdAt,
      schedule: { type: 'recurring', intervalMinutes: 60, nextRunAt: anchor, endAt: null },
      target: {
        type: 'published-workflow', definitionId, revision: second.revision, remainingFirings: 2,
      },
    });
    expect(updated.snapshot.revision).toBe(pausedSnapshot.revision + 1);
    expect(updated.snapshot.prompts).toEqual([updated.scheduledPrompt]);
    expect(updated.snapshot.runLog).toEqual(pausedSnapshot.runLog);
    expect(await client.getScheduledPrompts()).toEqual(updated.snapshot);

    await fixture.restartGarcon();
    const restarted = await fixture.client.getScheduledPrompts();
    expect(restarted).toEqual(updated.snapshot);
    expect(restarted.prompts).toMatchObject([{
      id: promptId, enabled: false, name,
      createdAt: created.scheduledPrompt.createdAt,
      schedule: { type: 'recurring', intervalMinutes: 60, nextRunAt: anchor, endAt: null },
      target: {
        type: 'published-workflow', definitionId, revision: second.revision, remainingFirings: 2,
      },
    }]);
  }, { projectRoots: 'separate', serverEnvironment });
}, 165_000);
