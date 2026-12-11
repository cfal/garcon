import { expect, test } from 'bun:test';
import type {
  WorkflowAbandonRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunResponse,
} from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

test('a controller crash after dispatch preserves the unknown attempt without spending a second launch', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  const held = environment.model.scriptHeldTurn([claudeText('Late synthetic completion')]);
  try {
    await withIntegrationFixture('workflow-unknown-after-dispatch', async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const entry = 'main.lua';
      const bundle = { entry, files: { [entry]: `
local worker = agent{id="worker", prompt="Generate a label."}
return workflow{name="One reserved turn", run=function()
  local label = worker:run {}
  return worker:run {label=label.text}
end}` } };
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
    }, { projectRoots: 'separate', serverEnvironment: environment.serverEnvironment });
  } finally {
    held.release();
    environment.dispose();
  }
}, 90_000);
