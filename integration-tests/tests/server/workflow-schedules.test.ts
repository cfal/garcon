import { expect, test } from 'bun:test';
import type {
  CreateScheduledPromptResponse, CreateWorkflowScheduleRequest, WorkflowScheduleConfig, WorkflowSchedulePreviewResponse,
} from '../../../contract/scheduled-prompts.js';
import type { WorkflowDefinition, WorkflowPublishRequest, WorkflowRunsResponse } from '../../../contract/workflow-types.js';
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
        entry: 'main.lua',
        files: { 'main.lua': 'return workflow{name="Synthetic schedule",inputs={text="text"},run=function(_, inputs) return inputs.text end}' },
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
    expect(await rejectionOf(client.post('/api/v1/scheduled-prompts', {
      expectedRevision: initial.revision + 1,
      scheduledPrompt: { schedule: config.schedule, target: scheduledPrompt.target, prompt: 'Synthetic generic grant' },
    }))).toMatchObject({ status: 400 });
    const fired = await waitForStableState('the scheduled workflow start', () => client.getScheduledPrompts(), snapshot =>
      snapshot.runLog.some(entry => entry.scheduledPromptId === scheduledPrompt.id && entry.outcome === 'started-workflow'),
    { timeoutMs: 105_000, intervalMs: 750 });
    const starts = fired.runLog.filter(entry => entry.scheduledPromptId === scheduledPrompt.id && entry.outcome === 'started-workflow');
    expect(starts).toHaveLength(1);
    expect(starts[0]).toMatchObject({ chatId: null, workflowRunId: expect.any(String) });
    const exhausted = fired.prompts.find(prompt => prompt.id === scheduledPrompt.id);
    expect(exhausted).toMatchObject({ enabled: false, target: { type: 'published-workflow', remainingFirings: 0 } });
    expect(await rejectionOf(client.put('/api/v1/scheduled-prompts/enabled', {
      id: scheduledPrompt.id, expectedRevision: fired.revision, enabled: true,
    }))).toMatchObject({ status: 400 });
    const runs = await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs?origin=schedule');
    expect(runs.runs).toHaveLength(1);
    expect(runs.runs[0]).toMatchObject({ runId: starts[0]?.workflowRunId, origin: { kind: 'schedule', scheduleId: scheduledPrompt.id, slotUtc } });
  }, { projectRoots: 'separate' });
}, 135_000);
