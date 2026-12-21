import { expect, test } from 'bun:test';
import type { JsonValue } from '../../../contract/json.js';
import type {
  WorkflowBundle, WorkflowDecideRequest, WorkflowPreviewRequest, WorkflowPreviewResponse,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowSimulateResponse,
} from '../../../contract/workflow-types.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { saveWorkflowSource, singleFileWorkflowBundle as bundle, waitForRunDetail } from '../../support/workflow-runs.js';

const api = '/api/v1/workflows';

async function savedIntent(fixture: IntegrationFixture, source: WorkflowBundle, inputs: WorkflowPreviewRequest['inputs']): Promise<WorkflowPreviewRequest> {
  return {
    source: await saveWorkflowSource(fixture.client, source), inputs, budget: { maxLaunches: 3 },
    target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
  };
}

test('rejecting a first decision preserves the pending choice and allows correction with the same request ID', async () => {
  await withIntegrationFixture('workflow-invalid-first-decision', async fixture => {
    const source = bundle(`async def run(wf, inputs):
    return await wf.ask("Choose", choices=[{"id": "yes","fields": {"payload": "json","reason": "text"}}], name="choose")
workflow(name="Choice", run=run)`);
    const intent = await savedIntent(fixture, source, {});
    const preview = await fixture.client.post<WorkflowPreviewResponse>(api + '/preview', intent);
    const { run } = await fixture.client.post<WorkflowRunResponse>(api + '/runs', {
      ...intent, requestId: crypto.randomUUID(), previewDigest: preview.previewDigest, confirmBypass: false,
    });
    const pending = await waitForRunDetail(fixture, run.runId, view => view.pending.length === 1);
    const answer: WorkflowDecideRequest = {
      runId: run.runId, operationId: pending.pending[0]!.operationId, requestId: crypto.randomUUID(),
      choice: 'yes', fields: { payload: [false, 0, { nested: null }], reason: 'ready' },
    };
    const decide = (body: WorkflowDecideRequest) => fixture.client.post<WorkflowRunResponse>(api + '/runs/decide', body);
    for (const invalid of [
      { ...answer, choice: 'undeclared' },
      { ...answer, fields: { ...answer.fields, payload: null } },
      { ...answer, fields: { ...answer.fields, reason: 7 } },
      { ...answer, fields: { reason: 'missing payload' } },
      { ...answer, fields: { ...answer.fields, extra: true } },
    ] satisfies WorkflowDecideRequest[]) {
      expect(await rejectionOf(decide(invalid))).toMatchObject({
        status: 400, body: { errorCode: 'WORKFLOW_VALIDATION_FAILED' },
      });
    }
    const untouched = await waitForRunDetail(fixture, run.runId, () => true);
    expect(untouched.run.journalVersion).toBe(pending.run.journalVersion);
    expect(untouched.pending).toEqual(pending.pending);
    await decide(answer);
    const settled = await waitForRunDetail(fixture, run.runId, view => view.run.status === 'completed');
    expect(settled.result).toEqual({ choice: 'yes', ...answer.fields });
    expect((await decide(answer)).run.runId).toBe(run.runId);
    expect((await waitForRunDetail(fixture, run.runId, () => true)).run.journalVersion).toBe(settled.run.journalVersion);
  });
}, 60_000);

test('Preview, Start and simulation agree on JSON inputs without creating runs on rejection', async () => {
  await withIntegrationFixture('workflow-json-input-agreement', async fixture => {
    const source = bundle('async def run(wf, inputs):\n    return inputs["payload"]\nworkflow(name="JSON input", inputs={"payload": "json"}, run=run)');
    const cases: [JsonValue, boolean][] = [
      [null, false], [{ wrapped: [null] }, true], [[{ nested: null }], true], [{ list: [false, 0, {}, []] }, true],
    ];
    for (const [payload, valid] of cases) {
      const requestId = crypto.randomUUID();
      const intent = await savedIntent(fixture, source, { payload });
      const preview = await fixture.client.post<WorkflowPreviewResponse>(api + '/preview', intent);
      const simulated = await fixture.client.post<WorkflowSimulateResponse>(api + '/simulate', {
        draftRevision: 1, bundle: source, inputs: intent.inputs, scenario: [], limits: { maxOperations: 3 },
      });
      const start = () => fixture.client.post<WorkflowRunResponse>(api + '/runs', {
        ...intent, requestId, previewDigest: preview.previewDigest, confirmBypass: false,
      });
      if (valid) {
        expect(preview.diagnostics).toEqual([]);
        expect(simulated.status).toBe('completed');
        expect(simulated.result).toEqual(payload);
        const { run } = await start();
        expect((await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed')).result).toEqual(payload);
      } else {
        expect(preview.diagnostics).toContainEqual(expect.objectContaining({
          code: 'invalid-inputs', severity: 'error', message: expect.stringContaining('"payload" cannot be null'),
        }));
        expect(simulated.status).not.toBe('completed');
        expect(await rejectionOf(start())).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_PREVIEW_CHANGED' } });
        expect((await fixture.client.get<WorkflowRunsResponse>(api + '/runs')).runs).toEqual([]);
      }
    }
  });
}, 60_000);
