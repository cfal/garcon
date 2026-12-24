import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type {
  CreateScheduledPromptResponse, CreateWorkflowScheduleRequest,
  PreviewWorkflowScheduleUpdateRequest, ScheduledPromptRunLogEntry,
  UpdateWorkflowScheduleRequest, WorkflowScheduleConfig, WorkflowSchedulePreviewResponse,
} from '../../../contract/scheduled-prompts.js';
import type {
  WorkflowDecideRequest, WorkflowDefinition, WorkflowPublishRequest, WorkflowRunDetail, WorkflowRunResponse, WorkflowRunsResponse,
} from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

test('a browser-enrolled schedule starts its exact published revision and retains its exhausted row', async () => {
  await withIntegrationFixture('workflow-schedules', async fixture => {
    const { client } = fixture;
    const path = '/api/v1/scheduled-prompts/workflows';
    const definition = await client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic schedule',
      bundle: {
        entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
        files: { 'main.py': 'async def run(wf, inputs):\n    answer = await wf.ask("Approve the scheduled synthetic value?", choices=[{"id": "approved"}], name="confirm")\n    return {"text": inputs["text"], "choice": answer["choice"]}\nworkflow(name="Synthetic schedule", inputs={"text": "text"}, run=run)' },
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
    const { fired, detail } = await waitForStableState('the scheduled workflow start and question', async () => {
      const fired = await client.getScheduledPrompts();
      const runId = fired.runLog.find(isScheduledStart)?.workflowRunId;
      const detail = runId
        ? await client.get<WorkflowRunDetail>(`/api/v1/workflows/runs/detail?${new URLSearchParams({ runId })}`)
        : null;
      return { fired, detail };
    }, value => value.detail?.run.status === 'awaiting-decision', { timeoutMs: 105_000, intervalMs: 750 });
    const starts = fired.runLog.filter(isScheduledStart);
    expect(starts).toHaveLength(1);
    expect(starts[0]).toMatchObject({ chatId: null, workflowRunId: expect.any(String) });
    const runId = detail?.run.runId;
    if (!runId) throw new Error('Missing scheduled workflow run ID');
    expect(detail).toMatchObject({
      run: {
        runId, status: 'awaiting-decision', bundleDigest: definition.bundleDigest,
        published: { definitionId: definition.definitionId, revision: definition.revision },
      },
    });
    expect(detail?.inputs).toEqual(config.inputs);
    expect(detail?.trace).toHaveLength(1);
    expect(detail?.pending).toHaveLength(1);
    const question = detail!.pending[0]!;
    expect(question).toMatchObject({
      actionId: 'confirm', occurrence: 1, branchPath: [],
      prompt: 'Approve the scheduled synthetic value?', choices: [{ id: 'approved', fields: {} }],
    });
    const answer: WorkflowDecideRequest = {
      requestId: crypto.randomUUID(), runId, operationId: question.operationId, choice: 'approved', fields: {},
    };
    const unauthenticated = await fetch(`${client.baseUrl}/api/v1/workflows/runs/decide`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(answer),
    });
    expect(unauthenticated.status).toBe(401);
    expect(await unauthenticated.json()).toMatchObject({ errorCode: 'AUTH_SESSION_INVALID' });
    const stillWaiting = await client.get<WorkflowRunDetail>(`/api/v1/workflows/runs/detail?${new URLSearchParams({ runId })}`);
    expect(stillWaiting.run.status).toBe('awaiting-decision');
    expect(stillWaiting.pending).toEqual([question]);
    expect(stillWaiting.trace).toHaveLength(1);

    await client.post<WorkflowRunResponse>('/api/v1/workflows/runs/decide', answer);
    await client.post<WorkflowRunResponse>('/api/v1/workflows/runs/decide', answer);
    const done = await waitForRunDetail(fixture, runId, value => value.run.status === 'completed');
    expect(done).toMatchObject({
      run: {
        runId, status: 'completed', bundleDigest: definition.bundleDigest,
        published: { definitionId: definition.definitionId, revision: definition.revision },
      },
      result: { text: 'synthetic value', choice: 'approved' }, pending: [],
    });
    expect(done.inputs).toEqual(config.inputs);
    expect(done.trace).toHaveLength(1);
    const exhausted = fired.prompts.find(prompt => prompt.id === scheduledPrompt.id);
    expect(exhausted).toMatchObject({ enabled: false, target: { type: 'published-workflow', remainingFirings: 0 } });
    expect(await rejectionOf(client.put('/api/v1/scheduled-prompts/enabled', {
      id: scheduledPrompt.id, expectedRevision: fired.revision, enabled: true,
    }))).toMatchObject({ status: 400 });
    const runs = await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs?origin=schedule');
    expect(runs.runs).toHaveLength(1);
    expect(runs.runs[0]).toMatchObject({
      runId, bundleDigest: definition.bundleDigest,
      published: { definitionId: definition.definitionId, revision: definition.revision },
      origin: { kind: 'schedule', scheduleId: scheduledPrompt.id, slotUtc },
    });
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
  }, { projectRoots: 'separate' });
}, 160_000);
