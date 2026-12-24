import { expect, test } from 'bun:test';
import { effectiveExecutorId } from '../../../contract/executors.js';
import type { JsonObject } from '../../../contract/json.js';
import type {
  WorkflowBundle, WorkflowDecideRequest, WorkflowModelSpec, WorkflowPreviewRequest, WorkflowPreviewResponse,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest, WorkflowValidateResponse,
} from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import type { ConfiguredDirectTestAgent } from '../../support/garcon-client.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';

const base = '/api/v1/workflows';
const prompt = 'Review the synthetic change.';
const source = `async def run(wf, inputs):
    await wf.ask("Proceed?", name="gate", choices=[{"id": "yes"}])
    reviewer = inputs["reviewer_1"] if inputs["has_quota"] else inputs["reviewer_2"]
    result = await wf.start_chat_blocking("${prompt}", name="review", model=reviewer, data={"task": inputs["task"]})
    return result["text"]

workflow(name="Conditional review", inputs={"task": "text", "has_quota": "boolean",
    "reviewer_1": "model", "reviewer_2": "model"}, run=run)`;

function route(executorId: string, { agentId, provider }: ConfiguredDirectTestAgent) {
  return {
    kind: 'model', executorId, thinkingMode: null, agentId, model: provider.model, apiProviderId: provider.providerId, modelEndpointId: provider.endpointId,
  } satisfies WorkflowModelSpec;
}

async function review(fixture: IntegrationFixture) {
  const primary = route(fixture.client.executorId, fixture.directAgents.openAi);
  const backup = route(fixture.client.executorId, fixture.directAgents.anthropic);
  const bundle: WorkflowBundle = {
    ...singleFileWorkflowBundle(source),
    runDefaults: { inputDefaults: { reviewer_1: backup, reviewer_2: primary } },
  };
  const saved = await saveWorkflowSource(fixture.client, bundle);
  const modelSpec = route(fixture.client.executorId, fixture.directAgents.openAiResponses);
  const target = { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: modelSpec.agentId, modelSpec };
  const intent = (inputs: JsonObject): WorkflowPreviewRequest => ({ source: saved, target, inputs, budget: {} });
  const preview = (inputs: JsonObject) => fixture.client.post<WorkflowPreviewResponse>(base + '/preview', intent(inputs));
  return { primary, backup, bundle, intent, preview };
}

test('model roles reject missing, malformed and unavailable choices before any branch starts', async () => {
  await withIntegrationFixture('workflow-invalid-model-input', async fixture => {
    const { primary, backup, intent, preview } = await review(fixture);
    const required = { task: 'Synthetic task', has_quota: true, reviewer_1: primary };
    const valid = await preview({ ...required, reviewer_2: backup });
    expect(valid.previewDigest).not.toBe('');
    const invalid: JsonObject[] = [
      required,
      ...[null, 'anthropic:model', [], {}, { model: backup.model }, { ...backup, model: ' ' },
        { ...backup, apiProviderId: null }, { ...backup, thinkingMode: 'unknown' },
        { ...backup, executorId: crypto.randomUUID() }, { ...backup, kind: 'project' }, { ...backup, permissionMode: 'bypassPermissions' },
        { ...backup, scriptPermissions: { mode: 'off' } }, { ...backup, extra: true },
        { ...backup, apiProviderId: crypto.randomUUID() },
      ].map(reviewer_2 => ({ ...required, reviewer_2 })),
    ];
    for (const inputs of invalid) {
      const refused = await preview(inputs);
      expect(refused.previewDigest).toBe('');
      expect(refused.diagnostics.some(item => item.severity === 'error')).toBe(true);
      expect(await rejectionOf(fixture.client.post(base + '/runs', {
        ...intent(inputs), requestId: crypto.randomUUID(), previewDigest: valid.previewDigest, confirmBypass: false,
      } satisfies WorkflowStartRequest))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_PREVIEW_CHANGED' } });
    }
    expect((await fixture.client.get<WorkflowRunsResponse>(base + '/runs')).runs).toEqual([]);
    expect((await fixture.client.listChats()).sessions).toEqual([]);
  });
}, 60_000);

test('both review branches keep their previewed model routes through restart and receipt replay', async () => {
  await withIntegrationFixture('workflow-model-replay', async fixture => {
    const { primary, backup, bundle, intent, preview } = await review(fixture);
    const validated = await fixture.client.post<WorkflowValidateResponse>(base + '/validate', { draftRevision: 1, bundle });
    const agents = validated.program?.actions.filter(action => action.kind === 'agent');
    expect(agents).toMatchObject([{ id: 'review' }]);
    const start = (body: WorkflowStartRequest) => fixture.client.post<WorkflowRunResponse>(base + '/runs', body);
    const task = 'Synthetic review task';
    const inputs = { task, has_quota: true, reviewer_1: primary, reviewer_2: backup };
    const reviewed = await preview(inputs);
    expect(reviewed.previewDigest).not.toBe('');
    expect(reviewed.diagnostics.filter(item => item.severity === 'error')).toEqual([]);
    expect(reviewed.actions).toContainEqual(expect.objectContaining({ actionId: 'review', dynamicModel: true }));
    const changed = { ...inputs, reviewer_2: primary };
    const revised = await preview(changed);
    expect(revised.previewDigest).not.toBe('');
    expect(revised.previewDigest).not.toBe(reviewed.previewDigest);
    expect(await rejectionOf(start({
      ...intent(changed), previewDigest: reviewed.previewDigest, confirmBypass: false, requestId: crypto.randomUUID(),
    }))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_PREVIEW_CHANGED' } });

    for (const hasQuota of [true, false]) {
      const values = { ...inputs, has_quota: hasQuota };
      const plan = hasQuota ? reviewed : await preview(values);
      const request = { ...intent(values), requestId: crypto.randomUUID(), previewDigest: plan.previewDigest, confirmBypass: false };
      const { run: { runId } } = await start(request);
      const pending = await waitForRunDetail(fixture, runId, detail => detail.pending.length === 1);
      expect(pending.inputs).toEqual(values);
      await fixture.restartGarcon();
      expect((await start(request)).run.runId).toBe(runId);
      const chosen = hasQuota ? 'primary' : 'backup';
      const model = hasQuota ? primary.model : backup.model;
      const server = hasQuota ? fixture.fakeProviders.openAi : fixture.fakeProviders.anthropic;
      const held = server.holdNext({ model });
      try {
        await fixture.client.post(base + '/runs/decide', {
          runId, operationId: pending.pending[0]!.operationId, requestId: crypto.randomUUID(), choice: 'yes', fields: {},
        } satisfies WorkflowDecideRequest);
        const sent = await withTimeout<Awaited<typeof held.received>>(
          held.received, 20_000, () => `Missing ${chosen} review request`,
        );
        expect(sent.lastUserText).toContain(prompt);
        expect(sent.lastUserText).toContain(task);
      } finally {
        held.releaseText(chosen);
      }
      const done = await waitForRunDetail(fixture, runId, detail => detail.run.status === 'completed');
      expect(done.inputs).toEqual(values);
      expect(done.trace.map(item => item.actionId)).toEqual(['gate', 'review']);
      expect(done.trace[1]?.resolvedSettings).toMatchObject({ model, agentId: (hasQuota ? primary : backup).agentId });
      expect(done.result).toBe(chosen);
      expect((await start(request)).run.runId).toBe(runId);
    }
    expect(fixture.fakeProviders.openAiResponses.requests().filter(request => request.lastUserText.includes(task))).toEqual([]);
    for (const provider of [fixture.fakeProviders.openAi, fixture.fakeProviders.anthropic]) {
      expect(provider.requests().filter(request => request.lastUserText.includes(task))).toHaveLength(1);
    }
    expect((await fixture.client.get<WorkflowRunsResponse>(base + '/runs')).runs).toHaveLength(2);
  });
}, 120_000);

test('preview validates fixed model routes even in an untaken branch', async () => {
  await withIntegrationFixture('workflow-shared-role', async fixture => {
    const { client, directAgents } = fixture;
    const reviewer = route(client.executorId, directAgents.openAi);
    const preview = async (agent: string, executor: string) => {
      const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    if inputs["use_first"]:
        return await wf.start_chat_blocking("Review", name="first", model=inputs["reviewer"])
    return await wf.start_chat_blocking("Review", name="second",
        model=create_model_spec(executor_id="${executor}", agent_id="${agent}", model="${reviewer.model}",
            provider_id="${reviewer.apiProviderId}", endpoint_id="${reviewer.modelEndpointId}"))
workflow(name="Shared reviewer", inputs={"reviewer": "model", "use_first": "boolean"}, run=run)`);
      return client.post<WorkflowPreviewResponse>(base + '/preview', {
        source: await saveWorkflowSource(client, bundle),
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: reviewer.agentId },
        inputs: { reviewer, use_first: true }, budget: {},
      } satisfies WorkflowPreviewRequest);
    };
    const accepted = await preview(reviewer.agentId, client.executorId);
    expect(accepted.previewDigest).not.toBe('');
    expect(accepted.actions).toContainEqual(expect.objectContaining({
      actionId: 'second', executorId: client.executorId, agentId: reviewer.agentId, model: reviewer.model,
    }));
    for (const refused of [
      await preview(directAgents.anthropic.agentId, client.executorId),
      await preview(reviewer.agentId, crypto.randomUUID()),
    ]) {
      expect(refused.previewDigest).toBe('');
      expect(refused.diagnostics.some(item => item.severity === 'error')).toBe(true);
    }
    expect((await client.get<WorkflowRunsResponse>(base + '/runs')).runs).toEqual([]);
  });
}, 60_000);

for (const executionBackend of remoteBackendsForTrace()) {
  test(`one workflow shares a model across Local and a remote executor (${executionBackend})`, async () => {
    await withIntegrationFixture(`workflow-cross-${executionBackend}`, async fixture => {
      const { client, dirs, executionDirs } = fixture;
      const reviewer = route(fixture.client.executorId, fixture.directAgents.openAi);
      await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${reviewer.apiProviderId}`, {});
      const local = { executorId: 'local', projectPath: dirs.project };
      const remote = { executorId: client.executorId, projectPath: executionDirs.project };
      expect(remote.executorId).not.toBe(local.executorId);
      expect(remote.projectPath).not.toBe(local.projectPath);
      const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    a = await wf.start_chat_blocking("Synthetic local review", name="first",
        model=inputs["local_model"], project=inputs["local_project"])
    answer = await wf.ask("Choose remote reviewer", fields={"reviewer": "model", "project": "project"})
    b = await wf.start_chat_blocking("Synthetic remote review", name="second",
        model=answer["reviewer"], project=answer["project"])
    return [a["text"], b["text"]]
workflow(name="Cross executor review", inputs={"local_model": "model", "local_project": "project"}, run=run)`);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(client, bundle),
        inputs: { local_model: { ...reviewer, executorId: 'local' }, local_project: { kind: 'project', ...local } },
        budget: {}, target: { ...remote, agentId: reviewer.agentId },
      };
      const plan = await client.post<WorkflowPreviewResponse>(base + '/preview', intent);
      expect(plan.diagnostics.filter(item => item.severity === 'error')).toEqual([]);
      expect(plan.previewDigest).not.toBe('');
      const targets = [{ actionId: 'first', ...local }, { actionId: 'second', ...remote }];
      const { run } = await client.post<WorkflowRunResponse>(base + '/runs', {
        ...intent, requestId: crypto.randomUUID(), previewDigest: plan.previewDigest, confirmBypass: false,
      } satisfies WorkflowStartRequest);
      const pending = await waitForRunDetail(fixture, run.runId, detail => detail.pending.length === 1);
      await client.post(base + '/runs/decide', {
        runId: run.runId, requestId: crypto.randomUUID(), operationId: pending.pending[0]!.operationId,
        choice: '', fields: { reviewer, project: { kind: 'project', ...remote } },
      } satisfies WorkflowDecideRequest);
      const done = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
      expect(done.result).toEqual(['echo:Synthetic local review', 'echo:Synthetic remote review']);
      expect(done.run.status).toBe('completed');
      expect(done.budget.launchesUsed).toBe(2);
      for (const { actionId, executorId, projectPath } of targets) {
        const chatId = done.trace.find(item => item.actionId === actionId)?.attempts[0]?.chatId;
        if (!chatId) throw new Error(`Missing chat for ${actionId}`);
        const { chat } = await client.getChatSnapshot(chatId);
        expect(effectiveExecutorId(chat.executorId)).toBe(executorId);
        expect(chat).toMatchObject({ projectPath, model: reviewer.model, agentId: reviewer.agentId });
      }
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);
}

test('three outstanding submissions retain their own answers when they finish out of order', async () => {
  await withIntegrationFixture('workflow-three-reviews', async fixture => {
    const { client } = fixture;
    const modelSpec = route(client.executorId, fixture.directAgents.openAi);
    const source = singleFileWorkflowBundle(`async def run(wf, inputs):
    receipts = []
    for prompt in ["Review A", "Review B", "Review C"]:
        receipts.append(await wf.start_chat(prompt))
    answers = []
    for receipt in receipts:
        result = await wf.get_turn(receipt)
        answers.append(result["text"])
    return answers
workflow(name="Three outstanding reviews", run=run)`);
    const held = ['A', 'B', 'C'].map(label => fixture.fakeProviders.openAi.holdNext({ lastUserText: 'Review ' + label }));
    try {
      const run = await startWorkflowWithoutBypass(client, {
        source: await saveWorkflowSource(client, source), inputs: {}, budget: { maxLaunches: 3 },
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: modelSpec.agentId, modelSpec },
      });
      await withTimeout(Promise.all(held.map(item => item.received)), 20_000, () => 'Reviews did not overlap');
      const active = await waitForRunDetail(fixture, run.runId, d => d.trace.filter(op => op.kind === 'start-agent' && op.receipt).length === 3);
      const receipts = active.trace.flatMap(op => op.kind === 'start-agent' && op.receipt ? [op.receipt] : []);
      expect(new Set(receipts.map(item => item.chatId)).size).toBe(3);
      expect(new Set(receipts.map(item => item.receiptId)).size).toBe(3);
      for (const index of [2, 1, 0]) {
        const receipt = receipts[index]!;
        held[index]!.releaseText('Answer ' + index);
        expect((await client.waitForTurnTerminal(receipt.chatId, receipt.turnId)).type).toBe('agent-run-finished');
      }
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(done.result).toEqual(['Answer 0', 'Answer 1', 'Answer 2']);
      expect(done.budget.launchesUsed).toBe(3);
      const reads = done.trace.filter(op => op.kind === 'get_turn');
      expect(reads.map(op => op.data.receipt)).toEqual(receipts);
      expect(reads.map(op => op.turn)).toMatchObject(
        receipts.map(({ chatId, turnId }, index) => ({ chatId, turnId, status: 'completed', text: 'Answer ' + index })),
      );
    } finally {
      for (const item of held) item.releaseText('Released');
    }
  });
}, 60_000);

for (const executionBackend of remoteBackendsForTrace()) {
  test(`mid-run selections cannot combine a remote model and Local project (${executionBackend})`, async () => {
    await withIntegrationFixture(`workflow-mismatch-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const reviewer = route(client.executorId, fixture.directAgents.openAi);
      const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    answer = await wf.ask("Choose destinations", fields={"reviewer": "model", "project": "project"})
    return await wf.start_chat_blocking("Mismatched review", model=answer["reviewer"], project=answer["project"])
workflow(name="Incompatible destinations", run=run)`);
      const run = await startWorkflowWithoutBypass(client, {
        source: await saveWorkflowSource(client, bundle), inputs: {}, budget: {},
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: reviewer.agentId },
      });
      const waiting = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1);
      await client.post(base + '/runs/decide', {
        runId: run.runId, requestId: crypto.randomUUID(), operationId: waiting.pending[0]!.operationId,
        choice: '', fields: { reviewer, project: { kind: 'project', executorId: 'local', projectPath: fixture.dirs.project } },
      } satisfies WorkflowDecideRequest);
      const refused = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'needs-attention');
      expect(refused.trace[0]?.status).toBe('completed');
      expect(refused.result).toBeUndefined();
      expect((await client.listChats()).sessions).toEqual([]);
      expect(fixture.fakeProviders.openAi.requests().filter(r => r.lastUserText.includes('Mismatched review'))).toEqual([]);
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);
}
