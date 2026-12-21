import { expect, test } from 'bun:test';
import { lstat, mkdir, readFile, realpath, rename, symlink } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  WorkflowDecideRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowProjectSpec,
  WorkflowRetryRequest, WorkflowRunResponse, WorkflowStartRequest, WorkflowValidateResponse,
} from '../../../contract/workflow-types.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { saveWorkflowSource, singleFileWorkflowBundle, waitForRunDetail } from '../../support/workflow-runs.js';

const api = '/api/v1/workflows';
const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    base = inputs["base"]
    dest = inputs["dest"]
    await wf.run_shell_blocking(r"""printf '%s' "$GARCON_WORKFLOW_INPUT_JSON" > input.json""",
        name="record", project=base, data={"destination": dest})
    if inputs["create"]:
        await wf.run_shell_blocking("mkdir checkout", name="create", project=base)
    await wf.run_shell_blocking("printf first > first.txt", name="first", project=dest)
    await wf.ask("Continue?", name="gate", choices=[{"id": "yes"}])
    return await wf.run_shell_blocking("printf second > second.txt", name="second", project=dest)

workflow(name="Prospective checkout", inputs={
    "base": "project", "dest": {"type": "project", "allow_new": True}, "create": "boolean"
}, run=run)`);

async function checkout(fixture: IntegrationFixture, inputs: { create: boolean }) {
  const { client, executionDirs } = fixture;
  const project = (projectPath: string): WorkflowProjectSpec => ({
    kind: 'project', executorId: client.executorId, projectPath,
  });
  const base = project(executionDirs.project);
  const dest = project(join(executionDirs.project, 'checkout'));
  const intent: WorkflowPreviewRequest = {
    source: await saveWorkflowSource(client, bundle),
    inputs: { base, dest, ...inputs }, budget: { maxLaunches: 4 },
    target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'shell' },
  };
  const preview = (request: WorkflowPreviewRequest) => client.post<WorkflowPreviewResponse>(api + '/preview', request);
  const start = async () => {
    const plan = await preview(intent);
    expect(plan.diagnostics.filter(item => item.severity === 'error')).toEqual([]);
    expect(plan.previewDigest).not.toBe('');
    expect(await rejectionOf(lstat(dest.projectPath))).toMatchObject({ code: 'ENOENT' });
    const { run } = await client.post<WorkflowRunResponse>(api + '/runs', {
      ...intent, requestId: crypto.randomUUID(), previewDigest: plan.previewDigest, confirmBypass: false,
    } satisfies WorkflowStartRequest);
    return run.runId;
  };
  const continueCheckout = (runId: string, operationId: string) => client.post<WorkflowRunResponse>(api + '/runs/decide', {
    runId, operationId, requestId: crypto.randomUUID(), choice: 'yes', fields: {},
  } satisfies WorkflowDecideRequest);
  return { dest, intent, preview, start, continueCheckout };
}

for (const executionBackend of backendsForTrace(['local', 'remote-controller-dials', 'remote-executor-dials'])) {
  const options = { executionBackend, projectRoots: 'separate' } as const;

  test(`a prospective project is valid data and a refused command succeeds on explicit retry after creation (${executionBackend})`, async () => {
    await withIntegrationFixture(`workflow-missing-project-${executionBackend}`, async fixture => {
      const { client, executionDirs } = fixture;
      const validated = await client.post<WorkflowValidateResponse>(api + '/validate', { draftRevision: 1, bundle });
      expect(validated.program?.inputs).toEqual({
        base: 'project', dest: { type: 'project', allowNew: true }, create: 'boolean',
      });
      const { dest, intent, preview, start, continueCheckout } = await checkout(fixture, { create: false });
      const outside = join(executionDirs.root, 'outside-checkout');
      const invalid = await preview({ ...intent, inputs: { ...intent.inputs, dest: { ...dest, projectPath: outside } } });
      expect(invalid.previewDigest).toBe('');
      expect(invalid.diagnostics).toContainEqual(expect.objectContaining({
        severity: 'error', code: 'workflow-input-invalid', message: expect.stringContaining('outside-base'),
      }));
      expect(await rejectionOf(lstat(outside))).toMatchObject({ code: 'ENOENT' });
      const missing = await preview({ ...intent, inputs: { ...intent.inputs, base: dest } });
      expect(missing.previewDigest).toBe('');
      expect(missing.diagnostics).toContainEqual(expect.objectContaining({
        severity: 'error', message: expect.stringContaining('not-found'),
      }));

      const runId = await start();
      const detail = await waitForRunDetail(fixture, runId, d => d.run.status === 'needs-attention');
      expect(detail.trace).toMatchObject([
        { actionId: 'record', status: 'completed', turn: { exitCode: 0 } },
        { actionId: 'first', status: 'failed', attempts: [{ status: 'failed', reason: expect.stringContaining('not-found') }] },
      ]);
      const refused = detail.trace[1];
      expect(detail.budget).toEqual({ maxLaunches: 4, launchesUsed: 2 });
      expect(refused.receipt).toBeUndefined();
      expect(refused.attempts[0]).toMatchObject({ number: 1, canRetry: true });
      expect(refused.attempts[0].chatId).toBeUndefined();
      expect(await rejectionOf(lstat(dest.projectPath))).toMatchObject({ code: 'ENOENT' });
      expect(JSON.parse(await readFile(join(executionDirs.project, 'input.json'), 'utf8'))).toEqual({
        destination: { kind: 'project', executor_id: client.executorId, project_path: dest.projectPath },
      });

      await mkdir(dest.projectPath);
      await client.post<WorkflowRunResponse>(api + '/runs/retry', {
        runId, operationId: refused.id, attempt: 1, requestId: crypto.randomUUID(),
      } satisfies WorkflowRetryRequest);
      const paused = await waitForRunDetail(fixture, runId, d => d.pending.length === 1
        || d.trace[1]?.attempts[1]?.status === 'failed');
      expect(paused.trace[1]).toMatchObject({
        id: refused.id, status: 'completed', turn: { exitCode: 0 },
        resolvedSettings: { executorId: client.executorId, projectPath: await realpath(dest.projectPath) },
        attempts: [
          { number: 1, status: 'failed', reason: refused.attempts[0].reason },
          { number: 2, status: 'completed', chatId: expect.any(String) },
        ],
      });
      expect(paused.budget).toEqual({ maxLaunches: 4, launchesUsed: 3 });
      expect(await readFile(join(dest.projectPath, 'first.txt'), 'utf8')).toBe('first');
      expect(paused.pending).toMatchObject([{ actionId: 'gate' }]);
      await continueCheckout(runId, paused.pending[0].operationId);
      const done = await waitForRunDetail(fixture, runId, d => d.run.status === 'completed' || d.run.status === 'needs-attention');
      expect(done.run.status).toBe('completed');
      expect(done.budget).toEqual({ maxLaunches: 4, launchesUsed: 4 });
      expect(await readFile(join(dest.projectPath, 'second.txt'), 'utf8')).toBe('second');
    }, options);
  }, 60_000);

  test(`a newly created workflow project stays bound to its first canonical directory (${executionBackend})`, async () => {
    await withIntegrationFixture(`workflow-bound-project-${executionBackend}`, async fixture => {
      const { client, executionDirs } = fixture;
      const { dest, start, continueCheckout } = await checkout(fixture, { create: true });
      const runId = await start();
      const paused = await waitForRunDetail(fixture, runId, d => d.pending.length === 1 || d.run.status === 'needs-attention');
      expect(paused.pending).toMatchObject([{ actionId: 'gate' }]);
      expect(paused.trace.find(op => op.actionId === 'first')).toMatchObject({
        status: 'completed', turn: { exitCode: 0 },
        resolvedSettings: { executorId: client.executorId, projectPath: await realpath(dest.projectPath) },
      });
      expect(await readFile(join(dest.projectPath, 'first.txt'), 'utf8')).toBe('first');
      const original = join(executionDirs.project, 'original');
      const replacement = join(executionDirs.project, 'replacement');
      await mkdir(replacement);
      await rename(dest.projectPath, original);
      await symlink(replacement, dest.projectPath, 'junction');
      expect(await realpath(dest.projectPath)).toBe(await realpath(replacement));
      await continueCheckout(runId, paused.pending[0].operationId);
      const refused = await waitForRunDetail(fixture, runId, d => d.run.status === 'needs-attention' || d.run.status === 'completed');
      expect(refused.run.status).toBe('needs-attention');
      expect(refused.trace.find(op => op.actionId === 'gate')?.status).toBe('completed');
      const second = refused.trace.find(op => op.actionId === 'second');
      expect(second?.receipt).toBeUndefined();
      expect(refused.diagnostic).toMatchObject({
        code: 'workflow-admission-refused', message: expect.stringContaining('changed since'),
      });
      for (const folder of [original, replacement, executionDirs.project]) {
        expect(await rejectionOf(lstat(join(folder, 'second.txt')))).toMatchObject({ code: 'ENOENT' });
      }
    }, options);
  }, 60_000);
}
