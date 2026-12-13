import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import { copyFile, mkdtemp, rename, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { controllerLaunch } from '../../support/garcon-process.js';
import type {
  WorkflowAbandonRequest, WorkflowBundle, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunCommand, WorkflowRunResponse, WorkflowValidateResponse,
} from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';

test('a controller crash after dispatch preserves the unknown attempt without spending a second launch', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  const held = environment.model.scriptHeldTurn([claudeText('Late synthetic completion')]);
  try {
    await withIntegrationFixture('workflow-unknown-after-dispatch', async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const entry = 'main.py';
      const bundle: WorkflowBundle = { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: `worker = agent(name="worker", prompt="Generate a label.")
async def run(wf, inputs):
    label = await wf.run(worker, {})
    return await wf.run(worker, {"label": label["text"]})
workflow(name="One reserved turn", run=run)` } };
      const request: WorkflowPreviewRequest = {
        source: {draft: {bundle}}, budget: { maxLaunches: 2 }, inputs: {},
        target: {executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude'},
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', request);
      const start = { ...request, requestId: crypto.randomUUID(), previewDigest: preview.previewDigest,
        confirmBypass: preview.requiresBypassConfirmation };
      const { run } = await post<WorkflowRunResponse>('/runs', start);
      await withTimeout(held.requested, 20_000, () => 'The scripted model did not receive the first workflow turn.');
      const before = await waitForRunDetail(fixture, run.runId, d => d.trace.some(o => o.status === 'running'));
      await fixture.crashAndRestartGarcon();
      const unknown = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'needs-attention');
      const [operation] = unknown.trace;
      expect(unknown.trace).toHaveLength(1);
      expect(operation).toMatchObject({ id: before.trace[0].id, status: 'unknown', attempts: [{number: 1, status: 'unknown'}] });
      expect(unknown.budget.launchesUsed).toBe(1);
      expect((await post<WorkflowRunResponse>('/runs', start)).run.runId).toBe(run.runId);
      const resolution: WorkflowAbandonRequest = {
        runId: run.runId, operationId: operation.id, attempt: 1, requestId: crypto.randomUUID(),
        journalVersion: unknown.run.journalVersion, confirm: true,
      };
      expect(await rejectionOf(post('/runs/retry', { runId: run.runId, operationId: operation.id, attempt: 1,
        requestId: crypto.randomUUID() }))).toMatchObject({ status: 409 });
      expect(await rejectionOf(post('/runs/abandon', { ...resolution, requestId: crypto.randomUUID(),
        journalVersion: before.run.journalVersion }))).toMatchObject({ status: 409 });
      const abandoned = await post<WorkflowRunResponse>('/runs/abandon', resolution);
      expect(abandoned.run.status).toBe('abandoned');
      held.release();
      expect((await post<WorkflowRunResponse>('/runs/abandon', resolution)).run.status).toBe('abandoned');
      const after = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'abandoned');
      expect(after.trace).toHaveLength(1);
      expect(after.trace[0].attempts).toEqual(operation.attempts);
      expect(after.budget.launchesUsed).toBe(1);
      expect(after.result).toBeUndefined();
      expect(environment.model.requests()).toHaveLength(1);
    }, { projectRoots: 'separate', serverEnvironment: { ...environment.serverEnvironment, GARCON_WORKFLOW_LIVE: '1' } });
  } finally {
    held.release();
    environment.dispose();
  }
}, 90_000);

test('controller restart preserves a fired workflow timer and the exact pending timer without launching', async () => {
  await withIntegrationFixture('workflow-timers-after-restart', async fixture => {
    const past = '2025-01-02T00:00:00.000Z';
    const future = '2099-01-02T00:00:00.000Z';
    const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    await wf.sleep_until("${past}")
    await wf.sleep_until("${future}")
    return "woke"
workflow(name="Wait across restart", run=run)`);
    const run = await startWorkflowWithoutBypass(fixture.client, {
      source: { draft: { bundle } }, inputs: {}, budget: { maxLaunches: 1 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
    });
    const before = await waitForRunDetail(fixture, run.runId, detail => detail.trace.length === 2);
    expect(before.trace).toMatchObject([
      { kind: 'timer', status: 'completed', data: { dueAtMs: Date.parse(past) }, result: { dueAtMs: Date.parse(past) }, attempts: [] },
      { kind: 'timer', status: 'pending', data: { dueAtMs: Date.parse(future) }, attempts: [] },
    ]);
    expect(before.budget.launchesUsed).toBe(0);

    await fixture.crashAndRestartGarcon();
    const recovered = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'running');
    expect(recovered.trace).toEqual(before.trace);
    expect(recovered.run.journalVersion).toBe(before.run.journalVersion);
    expect(recovered.budget).toEqual(before.budget);

    await fixture.client.post<WorkflowRunResponse>('/api/v1/workflows/runs/stop', {
      runId: run.runId, requestId: crypto.randomUUID(),
    } satisfies WorkflowRunCommand);
    const stopped = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'stopped');
    expect(stopped.trace).toEqual([before.trace[0], { ...before.trace[1], status: 'stopped' }]);
    expect(stopped.budget.launchesUsed).toBe(0);
    expect(stopped.result).toBeUndefined();
  }, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 90_000);

test('losing the packaged evaluator refuses validation until the worker is restored', async () => {
  const root = await mkdtemp(join(tmpdir(), 'workflow-worker-loss-'));
  try {
    const [binary] = controllerLaunch(fileURLToPath(new URL('../../..', import.meta.url))).command;
    const suffix = process.platform === 'win32' ? '.exe' : '';
    const controllerBinary = join(root, 'garcon-controller' + suffix);
    const worker = join(root, 'garcon-monty-worker' + suffix);
    await copyFile(binary, controllerBinary);
    for (const name of ['garcon-executor', 'garcon-monty-worker']) {
      await copyFile(join(dirname(binary), name + suffix), join(root, name + suffix));
    }
    await withIntegrationFixture('workflow-worker-loss', async ({ client }) => {
      const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    return "ok"
workflow(name="Worker availability", run=run)`);
      const validate = (draftRevision: number) => client.post<WorkflowValidateResponse>(
        '/api/v1/workflows/validate', { bundle, draftRevision },
      );
      const first = await validate(1);
      expect(first.program?.name).toBe('Worker availability');
      await rename(worker, worker + '.offline');
      try {
        expect(await rejectionOf(validate(2))).toMatchObject({ status: 503, body: { errorCode: 'WORKFLOW_EVALUATION_UNAVAILABLE' } });
        await client.ping();
      } finally {
        await rename(worker + '.offline', worker);
      }
      expect((await validate(3)).program).toEqual(first.program);
    }, { controllerBinary });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}, 90_000);

test('a parallel decision advances past its waiting sibling and retains progress across restart', async () => {
  await withIntegrationFixture('workflow-independent-progress', async fixture => {
    const bundle = singleFileWorkflowBundle(`slow = user_decision(name="slow", prompt="Wait?", choices=[{"id": "yes"}])
fast = user_decision(name="fast", prompt="Advance?", choices=[{"id": "yes"}])
next_step = user_decision(name="next_step", prompt="Done?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    async def left(branch):
        return (await branch.ask(slow, {}))["choice"]
    async def right(branch):
        await branch.ask(fast, {})
        return (await branch.ask(next_step, {}))["choice"]
    return await wf.parallel({"left": left, "right": right})
workflow(name="Independent decisions", run=run)`);
    const { runId } = await startWorkflowWithoutBypass(fixture.client, {
      source: { draft: { bundle } }, inputs: {}, budget: { maxLaunches: 1 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
    });
    const decide = (operationId: string) => fixture.client.post('/api/v1/workflows/runs/decide', {
      requestId: crypto.randomUUID(), runId, operationId, choice: 'yes', fields: {},
    });
    const initial = await waitForRunDetail(fixture, runId, d => d.pending.length === 2);
    const slow = initial.pending.find(p => p.actionId === 'slow')!;
    await decide(initial.pending.find(p => p.actionId === 'fast')!.operationId);
    const advanced = await waitForRunDetail(fixture, runId, d => d.pending.some(p => p.actionId === 'next_step'));
    expect(advanced.pending).toContainEqual(slow);
    await fixture.restartGarcon();
    const replayed = await waitForRunDetail(fixture, runId, d => d.pending.length === 2);
    expect(replayed.pending).toEqual(advanced.pending);
    await decide(replayed.pending.find(p => p.actionId === 'next_step')!.operationId);
    await waitForRunDetail(fixture, runId, d => d.pending.length === 1 && d.pending[0].operationId === slow.operationId);
    await decide(slow.operationId);
    const settled = await waitForRunDetail(fixture, runId, d => d.run.status === 'completed');
    expect(settled.result).toEqual({ left: 'yes', right: 'yes' });
    expect(settled.trace).toHaveLength(3);
    expect(settled.budget.launchesUsed).toBe(0);
  }, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 90_000);
