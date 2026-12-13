import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type {
  WorkflowBundle, WorkflowDefinition, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowPublishRequest,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const base = '/api/v1/workflows';
const source: WorkflowBundle = {
  entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
  files: {
    'main.py': `async def run(wf, inputs):
    return inputs["alpha"] + inputs["beta"]
workflow(name="Synthetic receipt", inputs={"alpha": "text","beta": "text"}, run=run)`,
  },
};
const idempotencyConflict = { status: 409, body: { errorCode: 'IDEMPOTENCY_CONFLICT' } };

test('a browser start retry matches by canonical JSON and keeps the original folder spelling', async () => {
  await withIntegrationFixture('workflow-start-receipts', async fixture => {
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>(base + path, body);
    const project = fixture.executionDirs.project;
    const spelled = `${project}/`;
    const target = (projectPath: string) => ({ executorId: fixture.client.executorId, projectPath, agentId: 'shell' });
    const intent = (projectPath: string): WorkflowPreviewRequest => ({
      source: { draft: { bundle: source } }, inputs: { alpha: 'one', beta: 'two' },
      budget: { maxLaunches: 2 }, target: target(projectPath),
    });
    const original = await post<WorkflowPreviewResponse>('/preview', intent(spelled));
    const respelled = await post<WorkflowPreviewResponse>('/preview', intent(project));
    expect(respelled.previewDigest).toBe(original.previewDigest);

    const requestId = crypto.randomUUID();
    const sent: WorkflowStartRequest = {
      ...intent(spelled), requestId, previewDigest: original.previewDigest, confirmBypass: false,
    };
    const { run } = await post<WorkflowRunResponse>('/runs', sent);
    const reordered = {
      confirmBypass: false, previewDigest: original.previewDigest, requestId,
      budget: { maxLaunches: 2 }, inputs: { beta: 'two', alpha: 'one' },
      target: { agentId: 'shell', projectPath: spelled, executorId: fixture.client.executorId },
      source: { draft: { bundle: { files: source.files, entry: source.entry, semanticsVersion: WORKFLOW_SEMANTICS } } },
    };
    expect((await post<WorkflowRunResponse>('/runs', reordered)).run.runId).toBe(run.runId);
    expect(await rejectionOf(post('/runs', {
      ...intent(project), requestId, previewDigest: respelled.previewDigest, confirmBypass: false,
    }))).toMatchObject(idempotencyConflict);
    const replayed = await post<WorkflowRunResponse>('/runs', {
      ...intent(project), target: target(spelled), requestId, previewDigest: original.previewDigest, confirmBypass: false,
    } satisfies WorkflowStartRequest);
    expect(replayed.run.runId).toBe(run.runId);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs`)).runs).toHaveLength(1);
  }, { projectRoots: 'separate', serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 60_000);

test('a browser publish retry matches by canonical JSON and conflicts on a changed name', async () => {
  await withIntegrationFixture('workflow-publish-receipts', async fixture => {
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>(base + path, body);
    const request: WorkflowPublishRequest = {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Synthetic receipt', bundle: source,
    };
    const published = await post<WorkflowDefinition>('/definitions/publish', request);
    expect(await post<WorkflowDefinition>('/definitions/publish', {
      bundle: { files: source.files, entry: source.entry, semanticsVersion: WORKFLOW_SEMANTICS }, name: request.name,
      definitionId: request.definitionId, requestId: request.requestId,
    })).toEqual(published);
    expect(await rejectionOf(post('/definitions/publish', { ...request, name: 'Renamed receipt' })))
      .toMatchObject(idempotencyConflict);
  }, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 60_000);
