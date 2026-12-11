import { expect, test } from 'bun:test';
import type {
  WorkflowItemRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunDetail, WorkflowRunResponse,
  WorkflowTraceOperation,
} from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const source = `
local research=agent{id="research",prompt="Return findings.",signals={finding={claim="text"}}}
local review=user_decision{id="check",prompt="Check finding.",choices={{id="ok"}}}
return workflow{name="Two subscribers",run=function(wf)
  local function check(item) return review:ask({claim=item.data.claim}).choice end
  return wf:each{producer=research,signal="finding",consumers={verify=check,audit=check}}
end}`;

function signalCause(op: WorkflowTraceOperation) {
  const cause = op.causes.find(c => c.kind === 'signal');
  if (!cause) throw new Error('A subscriber has no signal cause');
  return cause;
}

test('a managed producer delivers each distinct live signal to both subscribers', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const emit = (key: string, claim: string) =>
    `<garcon-workflow-signal signal="finding" key="${key}">${JSON.stringify({claim})}</garcon-workflow-signal>`;
  const seven = emit('F-7', 'first');
  const nine = emit('F-9', 'second');
  env.model.scriptTurn([claudeText(['Completed.', seven, seven, nine].join('\n'))]);
  try {
    await withIntegrationFixture('workflow-live-fan-out', async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const entry = 'main.lua';
      const intent: WorkflowPreviewRequest = {
        source: { draft: { bundle: { entry, files: { [entry]: source } } } }, inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation, requestId: crypto.randomUUID(),
      });
      const pending = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 4);
      const producer = pending.trace.find(op => op.actionId === 'research');
      if (!producer) throw new Error('Missing producer operation');
      const children = pending.trace.filter(op => op.actionId === 'check');
      expect(children).toHaveLength(4);
      const causes = children.map(signalCause);
      expect(causes.map(c => c.itemKey).sort()).toEqual(['F-7', 'F-7', 'F-9', 'F-9']);
      expect(new Set(causes.map(c => c.occurrenceId)).size).toBe(2);
      expect(causes.every(c => c.operationId === producer.id && c.signalId === 'finding')).toBe(true);
      expect(new Set(children.map(op => op.id)).size).toBe(4);
      for (const decision of pending.pending.toReversed()) {
        await post('/runs/decide', { runId: run.runId, operationId: decision.operationId, requestId: crypto.randomUUID(),
          choice: 'ok', fields: {} });
      }
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      const items = [{ key: 'F-7', value: 'ok' }, { key: 'F-9', value: 'ok' }];
      expect(done.result).toEqual({verify: items, audit: items});
      expect(done.trace).toHaveLength(5);
      expect(done.budget.launchesUsed).toBe(1);
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 75_000);

function consumersOf(detail: WorkflowRunDetail, key: string) {
  return detail.trace.filter(op => op.actionId === 'check' && signalCause(op).itemKey === key);
}

test('a manual item joins an open intake once, before the held producer settles', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const emitted = `<garcon-workflow-signal signal="finding" key="F-7">${JSON.stringify({ claim: 'live' })}</garcon-workflow-signal>`;
  const held = env.model.scriptHeldTurn([claudeText(['Completed.', emitted].join('\n'))]);
  try {
    await withIntegrationFixture('workflow-manual-intake', async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const entry = 'main.lua';
      const intent: WorkflowPreviewRequest = {
        source: { draft: { bundle: { entry, files: { [entry]: source } } } }, inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation, requestId: crypto.randomUUID(),
      });
      await withTimeout(held.requested, 20_000, () => 'The scripted model did not receive the producer turn.');
      const running = await waitForRunDetail(fixture, run.runId, d =>
        d.trace.some(op => op.actionId === 'research' && op.status === 'running'));
      const producer = running.trace.find(op => op.actionId === 'research');
      if (!producer) throw new Error('Missing producer operation');
      const item = (key: string, data: WorkflowItemRequest['data'], requestId = crypto.randomUUID()) => ({
        runId: run.runId, requestId, producerOperationId: producer.id, signalId: 'finding', key, data,
      } satisfies WorkflowItemRequest);
      const manual = item('M-1', { claim: 'manual' });
      await post('/runs/items', manual);
      await post('/runs/items', manual);
      await post('/runs/items', item('M-1', { claim: 'manual' }));
      expect(await rejectionOf(post('/runs/items', item('M-1', { claim: 'changed' })))).toMatchObject({ status: 409 });
      expect(await rejectionOf(post('/runs/items', item('M-2', { unexpected: true })))).toMatchObject({ status: 400 });
      const intake = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 2);
      const manualConsumers = consumersOf(intake, 'M-1');
      expect(new Set(manualConsumers.map(op => op.id)).size).toBe(2);
      expect(new Set(manualConsumers.map(op => signalCause(op).occurrenceId)).size).toBe(1);
      expect(manualConsumers.every(op => signalCause(op).operationId === producer.id)).toBe(true);
      expect(intake.trace.filter(op => op.actionId === 'check')).toHaveLength(2);
      expect(intake.trace.find(op => op.id === producer.id)?.status).toBe('running');
      expect(env.model.requests()).toHaveLength(1);
      held.release();
      const closed = await waitForRunDetail(fixture, run.runId, d =>
        d.pending.length === 4 && d.trace.find(op => op.id === producer.id)?.status === 'completed');
      expect(consumersOf(closed, 'F-7')).toHaveLength(2);
      expect(await rejectionOf(post('/runs/items', item('M-3', { claim: 'late' })))).toMatchObject({ status: 409 });
      for (const decision of closed.pending) {
        await post('/runs/decide', { runId: run.runId, operationId: decision.operationId, requestId: crypto.randomUUID(),
          choice: 'ok', fields: {} });
      }
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      const items = [{ key: 'M-1', value: 'ok' }, { key: 'F-7', value: 'ok' }];
      expect(done.result).toEqual({ verify: items, audit: items });
      expect(done.trace).toHaveLength(5);
      expect(done.budget.launchesUsed).toBe(1);
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    held.release();
    env.dispose();
  }
}, 75_000);
