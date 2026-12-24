import { saveWorkflowSource, workspaceControllerActions } from '../../support/workflow-runs.js';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type {
  WorkflowBundle, WorkflowDefinition, WorkflowDefinitionsResponse, WorkflowDeleteDefinitionRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowPublishRequest,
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
    const saved = await saveWorkflowSource(fixture.client, source);
    const intent = (projectPath: string): WorkflowPreviewRequest => ({
      source: saved, inputs: { alpha: 'one', beta: 'two' },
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
      source: { published: { revision: saved.published.revision, definitionId: saved.published.definitionId } },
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
  }, { projectRoots: 'separate' });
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
  });
}, 60_000);

test('deleting a saved workflow checks the reviewed revision and replays only the same request', async () => {
  await withIntegrationFixture('workflow-definition-delete', async fixture => {
    const definitionId = crypto.randomUUID();
    const publish = (name: string, expectedRevision?: number) =>
      fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, {
        definitionId, name, bundle: source, requestId: crypto.randomUUID(), expectedRevision,
      } satisfies WorkflowPublishRequest);
    const definitions = async () => (await fixture.client.get<WorkflowDefinitionsResponse>(`${base}/definitions`)).definitions;
    const remove = (request: WorkflowDeleteDefinitionRequest) => fixture.client.post(`${base}/definitions/delete`, request);
    const first = await publish('First save');
    const stale = { definitionId, expectedHead: first.revision, requestId: crypto.randomUUID() };
    const next = await publish('Second save', first.revision);
    expect(next.revision).toBeGreaterThan(first.revision);
    expect(await rejectionOf(remove(stale))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
    expect(await definitions()).toEqual([next]);
    const reviewed = { definitionId, expectedHead: next.revision, requestId: crypto.randomUUID() };
    await remove(reviewed);
    expect(await definitions()).toEqual([]);
    await fixture.restartGarcon();
    await remove(reviewed);
    expect(await rejectionOf(remove({ ...reviewed, expectedHead: first.revision }))).toMatchObject(idempotencyConflict);
    expect(await definitions()).toEqual([]);
  });
}, 60_000);

test('manual runs require a saved revision and accept an optional launch limit', async () => {
  await withIntegrationFixture('workflow-manual-admission', async fixture => {
    const { client } = fixture;
    const intent: WorkflowPreviewRequest = {
      source: await saveWorkflowSource(client, source),
      inputs: { alpha: 'first', beta: 'second' },
      target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
      budget: {},
    };
    const preview = (body: WorkflowPreviewRequest) => client.post<WorkflowPreviewResponse>(base + '/preview', body);
    const start = (body: WorkflowStartRequest) => client.post<WorkflowRunResponse>(base + '/runs', body);
    const initial = await preview(intent);
    expect(initial.previewDigest).not.toBe('');
    expect(initial.actions).toEqual([]);
    expect(initial.controllerActions).toEqual(workspaceControllerActions);
    const request: WorkflowStartRequest = {
      ...intent, requestId: crypto.randomUUID(), previewDigest: initial.previewDigest, confirmBypass: false,
    };
    const unsaved = { draft: { bundle: source } };
    expect(await rejectionOf(client.post(base + '/preview', { ...intent, source: unsaved }))).toMatchObject({ status: 400 });
    expect(await rejectionOf(client.post(base + '/runs', { ...request, source: unsaved }))).toMatchObject({ status: 400 });
    expect(await rejectionOf(preview({ ...intent, budget: { maxLaunches: 0 } }))).toMatchObject({ status: 400 });
    const limited = { ...intent, budget: { maxLaunches: 21 } };
    const capped = await preview(limited);
    expect(capped.previewDigest).not.toBe('');
    expect(capped.previewDigest).not.toBe(initial.previewDigest);
    expect((await client.get<WorkflowRunsResponse>(base + '/runs')).runs).toEqual([]);
    const settings = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    expect(settings.features).not.toHaveProperty('automation');
    const [first, duplicate, second] = await Promise.all([
      start(request), start(request),
      start({ ...request, ...limited, requestId: crypto.randomUUID(), previewDigest: capped.previewDigest }),
    ]);
    expect(duplicate.run.runId).toBe(first.run.runId);
    expect(second.run.runId).not.toBe(first.run.runId);
    const ids = [first.run.runId, second.run.runId];
    for (const id of ids) expect(id).toMatch(/^[0-9]{16}$/u);
    const runs = (await client.get<WorkflowRunsResponse>(base + '/runs')).runs;
    expect(runs.map(run => run.runId).sort()).toEqual(ids.sort());
    for (const run of runs) expect(run.published).toEqual(intent.source.published);
  });
}, 60_000);
