import { expect, test } from 'bun:test';
import type { JsonValue } from '../../../contract/json.js';
import type {
  WorkflowBundle, WorkflowDecideRequest, WorkflowPreviewRequest, WorkflowPreviewResponse,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowSimulateResponse,
} from '../../../contract/workflow-types.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { singleFileWorkflowBundle as bundle, waitForRunDetail } from '../../support/workflow-runs.js';

const api = '/api/v1/workflows';

function draft(fixture: IntegrationFixture, source: WorkflowBundle, inputs: WorkflowPreviewRequest['inputs']): WorkflowPreviewRequest {
  return {
    source: { draft: { bundle: source } }, inputs, budget: { maxLaunches: 3 },
    target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
  };
}

test('rejecting a first decision preserves the pending choice and allows correction with the same request ID', async () => {
  await withIntegrationFixture('workflow-invalid-first-decision', async fixture => {
    const source = bundle(`q = user_decision(name="choose",prompt="Choose",choices=[{"id": "yes","fields": {"payload": "json","reason": "text"}}])
async def run(wf, inputs):
    return (await wf.ask(q, {}))["choice"]
workflow(name="Choice", run=run)`);
    const intent = draft(fixture, source, {});
    const preview = await fixture.client.post<WorkflowPreviewResponse>(api + '/preview', intent);
    const { run } = await fixture.client.post<WorkflowRunResponse>(api + '/runs', {
      ...intent, requestId: crypto.randomUUID(), previewDigest: preview.previewDigest, confirmBypass: false,
    });
    const pending = await waitForRunDetail(fixture, run.runId, view => view.pending.length === 1);
    const answer: WorkflowDecideRequest = {
      runId: run.runId, operationId: pending.pending[0]!.operationId, requestId: crypto.randomUUID(),
      choice: 'yes', fields: { payload: [false, 0], reason: 'ready' },
    };
    const decide = (body: WorkflowDecideRequest) => fixture.client.post<WorkflowRunResponse>(api + '/runs/decide', body);
    for (const invalid of [
      { ...answer, choice: 'undeclared' },
      { ...answer, fields: { ...answer.fields, payload: { items: [null] } } },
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
    expect(settled.result).toBe('yes');
    expect((await decide(answer)).run.runId).toBe(run.runId);
    expect((await waitForRunDetail(fixture, run.runId, () => true)).run.journalVersion).toBe(settled.run.journalVersion);
  }, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 60_000);

test('Preview, Start and simulation agree on JSON inputs without creating runs on rejection', async () => {
  await withIntegrationFixture('workflow-json-input-agreement', async fixture => {
    const source = bundle('async def run(wf, inputs):\n    return True\nworkflow(name="JSON input", inputs={"payload": "json"}, run=run)');
    const requestId = crypto.randomUUID();
    const cases: [JsonValue, boolean][] = [
      [null, false], [{ wrapped: [null] }, false], [[{ nested: null }], false], [{ list: [false, 0, {}, []] }, true],
    ];
    for (const [payload, valid] of cases) {
      const intent = draft(fixture, source, { payload });
      const preview = await fixture.client.post<WorkflowPreviewResponse>(api + '/preview', intent);
      const simulated = await fixture.client.post<WorkflowSimulateResponse>(api + '/simulate', {
        draftRevision: 1, bundle: source, inputs: intent.inputs, scenario: [], limits: { maxOperations: 3 },
      });
      const start = () => fixture.client.post<WorkflowRunResponse>(api + '/runs', {
        ...intent, requestId, previewDigest: preview.previewDigest, confirmBypass: false,
      });
      if (valid) {
        expect(preview.diagnostics).toEqual([]);
        expect(simulated).toMatchObject({ status: 'completed', result: true });
        const { run } = await start();
        expect((await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed')).result).toBe(true);
      } else {
        expect(preview.diagnostics).toContainEqual(expect.objectContaining({ code: 'workflow-input-invalid' }));
        expect(simulated.status).not.toBe('completed');
        expect(await rejectionOf(start())).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_PREVIEW_CHANGED' } });
        expect((await fixture.client.get<WorkflowRunsResponse>(api + '/runs')).runs).toEqual([]);
      }
    }
  }, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 60_000);
