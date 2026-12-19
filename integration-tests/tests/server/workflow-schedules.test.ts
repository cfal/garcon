import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type {
  CreateScheduledPromptResponse, CreateWorkflowScheduleRequest,
  PreviewWorkflowScheduleUpdateRequest, ScheduledPromptRunLogEntry,
  UpdateWorkflowScheduleRequest, WorkflowScheduleConfig, WorkflowSchedulePreviewResponse,
} from '../../../contract/scheduled-prompts.js';
import type {
  WorkflowDefinition, WorkflowPublishRequest, WorkflowRunDetail, WorkflowRunsResponse,
} from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';

test('a browser-enrolled schedule starts its exact published revision and retains its exhausted row', async () => {
  await withIntegrationFixture('workflow-schedules', async fixture => {
    const { client } = fixture;
    const path = '/api/v1/scheduled-prompts/workflows';
    const definition = await client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic schedule',
      bundle: {
        entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
        files: { 'main.py': 'async def run(wf, inputs):\n    return inputs["text"]\nworkflow(name="Synthetic schedule", inputs={"text": "text"}, run=run)' },
      },
    } satisfies WorkflowPublishRequest);
    const slotUtc = new Date(Math.floor((Date.now() + 90_000) / 60_000) * 60_000).toISOString();
    const config: WorkflowScheduleConfig = {
      definitionId: definition.definitionId, revision: definition.revision,
      target: { executorId: client.executorId, agentId: 'shell', projectPath: fixture.executionDirs.project },
      inputs: { text: 'synthetic value' }, budget: { maxLaunches: 1 },
      schedule: { type: 'once', runAtUtc: slotUtc }, maxFirings: 1,
    };
    const initial = await client.getScheduledPrompts();
    const { configDigest } = await client.post<WorkflowSchedulePreviewResponse>(`${path}/preview`, config);
    expect(await client.getScheduledPrompts()).toEqual(initial);
    const request = { config, configDigest, expectedRevision: initial.revision } satisfies CreateWorkflowScheduleRequest;
    expect(await rejectionOf(client.post(path, { ...request, config: { ...config, inputs: { text: 'changed' } } })))
      .toMatchObject({ status: 400 });
    const { scheduledPrompt } = await client.post<CreateScheduledPromptResponse>(path, request);
    const replacement = await client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: definition.definitionId,
      expectedRevision: definition.revision, name: 'Synthetic schedule',
      bundle: {
        entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
        files: { 'main.py': 'async def run(wf, inputs):\n    return "synthetic replacement"\nworkflow(name="Synthetic schedule", inputs={"text": "text"}, run=run)' },
      },
    } satisfies WorkflowPublishRequest);
    expect(replacement).toMatchObject({ definitionId: definition.definitionId, revision: definition.revision + 1 });
    expect(replacement.bundleDigest).not.toBe(definition.bundleDigest);
    expect(Date.now()).toBeLessThan(Date.parse(slotUtc));
    expect(await rejectionOf(client.post('/api/v1/scheduled-prompts', {
      expectedRevision: initial.revision + 1,
      scheduledPrompt: { schedule: config.schedule, target: scheduledPrompt.target, prompt: 'Synthetic generic grant' },
    }))).toMatchObject({ status: 400 });
    const isScheduledStart = (entry: ScheduledPromptRunLogEntry) =>
      entry.scheduledPromptId === scheduledPrompt.id && entry.outcome === 'started-workflow';
    const { fired, detail } = await waitForStableState('the scheduled workflow start and outcome', async () => {
      const fired = await client.getScheduledPrompts();
      const runId = fired.runLog.find(isScheduledStart)?.workflowRunId;
      const detail = runId
        ? await client.get<WorkflowRunDetail>(`/api/v1/workflows/runs/detail?${new URLSearchParams({ runId })}`)
        : null;
      return { fired, detail };
    }, value => value.detail !== null && value.detail.run.status !== 'running', { timeoutMs: 105_000, intervalMs: 750 });
    const starts = fired.runLog.filter(isScheduledStart);
    expect(starts).toHaveLength(1);
    expect(starts[0]).toMatchObject({ chatId: null, workflowRunId: expect.any(String) });
    expect(detail).toMatchObject({
      run: {
        runId: starts[0]?.workflowRunId, status: 'completed', bundleDigest: definition.bundleDigest,
        published: { definitionId: definition.definitionId, revision: definition.revision },
      },
      result: 'synthetic value',
    });
    expect(detail?.inputs).toEqual(config.inputs);
    const exhausted = fired.prompts.find(prompt => prompt.id === scheduledPrompt.id);
    expect(exhausted).toMatchObject({ enabled: false, target: { type: 'published-workflow', remainingFirings: 0 } });
    expect(await rejectionOf(client.put('/api/v1/scheduled-prompts/enabled', {
      id: scheduledPrompt.id, expectedRevision: fired.revision, enabled: true,
    }))).toMatchObject({ status: 400 });
    const runs = await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs?origin=schedule');
    expect(runs.runs).toHaveLength(1);
    expect(runs.runs[0]).toMatchObject({ runId: starts[0]?.workflowRunId, origin: { kind: 'schedule', scheduleId: scheduledPrompt.id, slotUtc } });
    const settled = await client.getScheduledPrompts();
    const exhaustedConfig: WorkflowScheduleConfig = {
      ...config, revision: replacement.revision, maxFirings: 1,
    };
    expect(await rejectionOf(client.post(`${path}/update-preview`, {
      id: scheduledPrompt.id, expectedRevision: settled.revision,
      expectedWorkflowRevision: definition.revision, config: exhaustedConfig,
    } satisfies PreviewWorkflowScheduleUpdateRequest))).toMatchObject({
      status: 400, body: { errorCode: 'SCHEDULED_PROMPT_VALIDATION_FAILED' },
    });
    expect(await rejectionOf(client.put(path, {
      id: scheduledPrompt.id, expectedRevision: settled.revision,
      expectedWorkflowRevision: definition.revision, config: exhaustedConfig, configDigest,
    } satisfies UpdateWorkflowScheduleRequest))).toMatchObject({
      status: 400, body: { errorCode: 'SCHEDULED_PROMPT_VALIDATION_FAILED' },
    });
    expect(await client.getScheduledPrompts()).toEqual(settled);
    expect(settled.runLog.filter(isScheduledStart)).toHaveLength(1);
    await fixture.restartGarcon();
    const restarted = await fixture.client.getScheduledPrompts();
    expect(restarted.revision).toBe(settled.revision);
    expect(restarted.prompts).toEqual(settled.prompts);
    expect(restarted.runLog).toEqual([]);
    expect(restarted.prompts).toContainEqual(expect.objectContaining({
      id: scheduledPrompt.id, enabled: false, createdAt: scheduledPrompt.createdAt,
      target: expect.objectContaining({ type: 'published-workflow', remainingFirings: 0 }),
    }));
    const restartedRuns = await fixture.client.get<WorkflowRunsResponse>('/api/v1/workflows/runs?origin=schedule');
    expect(restartedRuns.runs).toHaveLength(1);
    expect(restartedRuns.runs[0]).toMatchObject({ runId: starts[0]?.workflowRunId, origin: { kind: 'schedule', scheduleId: scheduledPrompt.id, slotUtc } });
  }, { projectRoots: 'separate', serverEnvironment: { GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1' } });
}, 160_000);
