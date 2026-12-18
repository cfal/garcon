import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  WorkflowDefinition, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRetryRequest,
  WorkflowRun, WorkflowRunResponse, WorkflowRunsResponse, WorkflowSidebarResponse,
  WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import type { WorkflowsInvalidatedMessage } from '../../../contract/ws-revision-invalidations.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { singleFileWorkflowBundle as bundle, waitForRunDetail } from '../../support/workflow-runs.js';

const base = '/api/v1/workflows';
const sidebarPath = `${base}/runs/sidebar`;
const fixtureOptions = {
  projectRoots: 'separate',
  serverEnvironment: { GARCON_WORKFLOW_LIVE: '1', GARCON_TERMINAL_SHELL: '/bin/sh' },
} as const;

const decisionSource = `check = user_decision(name="choose", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    return (await wf.ask(check, {}))["choice"]
workflow(name="Sidebar decision", run=run)`;

const shellSource = `command = shell(name="print", script=r"""if [ -e first-attempt ]; then printf recovered; else : > first-attempt; while [ ! -f release-sidebar ]; do sleep 0.05; done; exit 7; fi""")
async def run(wf, inputs):
    return (await wf.run(command, {}))["output"]
workflow(name="Sidebar shell retry", run=run)`;

async function publish(
  fixture: IntegrationFixture,
  name: string,
  source: string,
): Promise<WorkflowDefinition> {
  return fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, {
    requestId: crypto.randomUUID(),
    definitionId: crypto.randomUUID(),
    name,
    bundle: bundle(source),
  });
}

async function launch(
  fixture: IntegrationFixture,
  definition: WorkflowDefinition,
  maxLaunches: number,
): Promise<WorkflowRun> {
  const intent: WorkflowPreviewRequest = {
    source: { published: { definitionId: definition.definitionId, revision: definition.revision } },
    inputs: {},
    budget: { maxLaunches },
    target: {
      executorId: fixture.client.executorId,
      projectPath: fixture.executionDirs.project,
      agentId: 'shell',
    },
  };
  const preview = await fixture.client.post<WorkflowPreviewResponse>(`${base}/preview`, intent);
  const { run } = await fixture.client.post<WorkflowRunResponse>(`${base}/runs`, {
    ...intent,
    requestId: crypto.randomUUID(),
    previewDigest: preview.previewDigest,
    confirmBypass: preview.requiresBypassConfirmation,
  } satisfies WorkflowStartRequest);
  return run;
}

function sidebar(fixture: IntegrationFixture): Promise<WorkflowSidebarResponse> {
  return fixture.client.get<WorkflowSidebarResponse>(sidebarPath);
}

function invalidationsSince(client: GarconTestClient, afterIndex: number): WorkflowsInvalidatedMessage[] {
  return client.eventsSince(afterIndex).filter(
    (event): event is WorkflowsInvalidatedMessage => event.type === 'workflows-invalidated',
  );
}

function expectInvalidated(
  client: GarconTestClient,
  revision: number,
  afterIndex: number,
): Promise<WorkflowsInvalidatedMessage> {
  return client.waitForEvent(
    (event): event is WorkflowsInvalidatedMessage =>
      event.type === 'workflows-invalidated' && event.revision === revision,
    `workflow invalidation revision ${revision}`,
    { afterIndex },
  );
}

test('sidebar starts empty, tracks a waiting decision, and removes only archived runs', async () => {
  await withIntegrationFixture('workflow-sidebar-decision', async fixture => {
    const observer = await fixture.connectObserver('sidebar-decision-observer');
    const cursor = observer.markEvents();
    const empty = await sidebar(fixture);
    expect(empty).toEqual({ revision: 0, runs: [], hasMoreTerminal: false });
    expect(await sidebar(fixture)).toEqual(empty);

    const unauthorizedHeaders: Array<Record<string, string>> = [
      {},
      { Authorization: 'Bearer synthetic-invalid-token' },
    ];
    for (const headers of unauthorizedHeaders) {
      const refused = await fetch(fixture.client.baseUrl + sidebarPath, { headers });
      expect(refused.status).toBe(401);
      expect(refused.headers.get('cache-control')).toBe('no-store');
      expect(await refused.json()).toMatchObject({ errorCode: 'AUTH_SESSION_INVALID' });
    }
    for (const query of ['?origin=manual', '?archived=true', '?cursor=1', '?executorId=local', '?owner=someone']) {
      expect(await rejectionOf(fixture.client.get(sidebarPath + query))).toMatchObject({
        status: 400,
        body: { errorCode: 'WORKFLOW_VALIDATION_FAILED', retryable: false },
      });
    }
    const posted = await fixture.client.fetch(sidebarPath, { method: 'POST' });
    expect(posted.status).toBe(404);
    expect(await posted.text()).toBe('Not found');
    expect(await sidebar(fixture)).toEqual(empty);

    const definition = await publish(fixture, 'Sidebar decision', decisionSource);
    await expectInvalidated(observer, 1, cursor);
    expect(invalidationsSince(observer, cursor).map(event => event.revision)).toEqual([1]);
    expect(await sidebar(fixture)).toEqual({ revision: 1, runs: [], hasMoreTerminal: false });

    const run = await launch(fixture, definition, 1);
    const pending = await waitForRunDetail(fixture, run.runId, detail =>
      detail.run.status === 'awaiting-decision' && detail.pending.length === 1);
    const awaiting = await sidebar(fixture);
    expect(awaiting.revision).toBeGreaterThan(1);
    expect(awaiting.hasMoreTerminal).toBe(false);
    expect(awaiting.runs).toHaveLength(1);
    const [entry] = awaiting.runs;
    expect(entry).toMatchObject({
      runId: run.runId,
      name: 'Sidebar decision',
      status: 'awaiting-decision',
      origin: { kind: 'manual' },
      definitionId: definition.definitionId,
      updatedAt: pending.run.updatedAt,
      journalVersion: pending.run.journalVersion,
      attention: { running: 0, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      links: [],
      linksTruncated: false,
    });
    expect(new Date(entry!.updatedAt).toISOString()).toBe(entry!.updatedAt);
    await expectInvalidated(observer, awaiting.revision, cursor);

    const refusalCursor = observer.markEvents();
    expect(await rejectionOf(fixture.client.post(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    }))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
    expect((await sidebar(fixture)).revision).toBe(awaiting.revision);

    await fixture.client.post<WorkflowRunResponse>(`${base}/runs/stop`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    });
    const stoppedDetail = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'stopped');
    const stopped = await sidebar(fixture);
    expect(stopped.revision).toBeGreaterThan(awaiting.revision);
    expect(stopped.runs).toEqual([expect.objectContaining({
      runId: run.runId,
      status: 'stopped',
      updatedAt: stoppedDetail.run.updatedAt,
      journalVersion: stoppedDetail.run.journalVersion,
      attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      links: [],
      linksTruncated: false,
    })]);
    await expectInvalidated(observer, stopped.revision, refusalCursor);
    const stopEvents = invalidationsSince(observer, refusalCursor).map(event => event.revision);
    expect(stopEvents.length).toBeGreaterThan(0);
    expect(stopEvents.every(revision => revision > awaiting.revision && revision <= stopped.revision)).toBe(true);
    expect(stopEvents.at(-1)).toBe(stopped.revision);

    const archiveCursor = observer.markEvents();
    const archived = await fixture.client.post<WorkflowRunResponse>(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    });
    expect(archived.run).toMatchObject({ runId: run.runId, archived: true, status: 'stopped' });
    const afterArchive = await sidebar(fixture);
    expect(afterArchive.revision).toBeGreaterThan(stopped.revision);
    expect(afterArchive).toEqual({ revision: afterArchive.revision, runs: [], hasMoreTerminal: false });
    await expectInvalidated(observer, afterArchive.revision, archiveCursor);
    expect(invalidationsSince(observer, archiveCursor).map(event => event.revision)).toEqual([afterArchive.revision]);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs`)).runs).toEqual([]);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true`)).runs)
      .toMatchObject([{ runId: run.runId, archived: true, status: 'stopped' }]);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true&origin=manual`)).runs
      .map(item => item.runId)).toEqual([run.runId]);
  }, fixtureOptions);
}, 90_000);

test('confirmed shell attempts expose failed and retried links while archive releases their chats intact', async () => {
  await withIntegrationFixture('workflow-sidebar-shell-links', async fixture => {
    const definition = await publish(fixture, 'Sidebar shell retry', shellSource);
    const run = await launch(fixture, definition, 2);
    const running = await waitForRunDetail(fixture, run.runId, detail => {
      const attempt = detail.trace[0]?.attempts[0];
      return attempt?.status === 'running' && attempt.chatId !== undefined;
    });
    const shellOperation = running.trace[0];
    const runningAttempt = shellOperation?.attempts[0];
    if (!shellOperation || !runningAttempt?.chatId) throw new Error('Missing running shell attempt');
    const runningSidebar = await sidebar(fixture);
    const runningEntry = runningSidebar.runs.find(item => item.runId === run.runId);
    expect(runningEntry).toMatchObject({
      runId: run.runId,
      name: 'Sidebar shell retry',
      status: 'running',
      origin: { kind: 'manual' },
      definitionId: definition.definitionId,
      updatedAt: running.run.updatedAt,
      journalVersion: running.run.journalVersion,
      attention: { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: true,
      linksTruncated: false,
    });
    expect(runningEntry?.links).toEqual([{
      operationId: shellOperation.id,
      attempt: runningAttempt.number,
      chatId: runningAttempt.chatId,
      attemptCount: 1,
    }]);
    const runningRevision = runningSidebar.revision;

    expect(await rejectionOf(fixture.client.post(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    }))).toMatchObject({
      status: 409,
      body: { errorCode: 'WORKFLOW_CONFLICT', error: 'Stop the run before archiving it.' },
    });
    const afterRefusal = await sidebar(fixture);
    expect(afterRefusal.revision).toBe(runningRevision);
    expect(afterRefusal.runs.find(item => item.runId === run.runId)?.attention.running).toBe(1);

    await writeFile(join(fixture.executionDirs.project, 'release-sidebar'), 'released');
    const failedDetail = await waitForRunDetail(fixture, run.runId, detail => detail.trace[0]?.status === 'failed');
    const failedAttempt = failedDetail.trace[0]?.attempts[0];
    if (!failedAttempt?.chatId) throw new Error('Missing failed shell attempt chat');
    expect(failedAttempt).toMatchObject({ number: 1, status: 'failed', chatId: runningAttempt.chatId });
    const failedSidebar = await sidebar(fixture);
    expect(failedSidebar.revision).toBeGreaterThan(runningRevision);
    const failedEntry = failedSidebar.runs.find(item => item.runId === run.runId);
    expect(failedEntry).toMatchObject({
      status: 'needs-attention',
      attention: { running: 0, awaitingDecision: 0, failed: 1, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      linksTruncated: false,
    });
    expect(failedEntry?.links).toEqual([{
      operationId: shellOperation.id,
      attempt: failedAttempt.number,
      chatId: failedAttempt.chatId,
      attemptCount: 1,
    }]);

    await fixture.client.post<WorkflowRunResponse>(`${base}/runs/retry`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
      operationId: shellOperation.id,
      attempt: failedAttempt.number,
    } satisfies WorkflowRetryRequest);
    const completed = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
    const completedOperation = completed.trace[0];
    const attempts = completedOperation?.attempts ?? [];
    expect(attempts.map(attempt => ({ number: attempt.number, status: attempt.status })))
      .toEqual([{ number: 1, status: 'failed' }, { number: 2, status: 'completed' }]);
    const retryAttempt = attempts[1];
    if (!completedOperation || !retryAttempt?.chatId) throw new Error('Missing retried shell attempt');
    expect(retryAttempt.chatId).not.toBe(failedAttempt.chatId);
    const completedSidebar = await sidebar(fixture);
    expect(completedSidebar.revision).toBeGreaterThan(failedSidebar.revision);
    const completedEntry = completedSidebar.runs.find(item => item.runId === run.runId);
    expect(completedEntry).toMatchObject({
      status: 'completed',
      updatedAt: completed.run.updatedAt,
      journalVersion: completed.run.journalVersion,
      attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      linksTruncated: false,
    });
    expect(completedEntry?.links).toEqual([
      { operationId: completedOperation.id, attempt: retryAttempt.number, chatId: retryAttempt.chatId, attemptCount: 1 },
      { operationId: completedOperation.id, attempt: failedAttempt.number, chatId: failedAttempt.chatId, attemptCount: 1 },
    ]);

    const chatIds = [failedAttempt.chatId, retryAttempt.chatId];
    const chatMessages = await Promise.all(chatIds.map(chatId => fixture.client.getMessages(chatId)));
    expect((await fixture.client.listChats()).sessions.map(session => session.id))
      .toEqual(expect.arrayContaining(chatIds));
    const archiveCursor = fixture.client.markEvents();
    const archived = await fixture.client.post<WorkflowRunResponse>(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    });
    expect(archived.run).toMatchObject({ runId: run.runId, archived: true, status: 'completed' });
    const afterArchive = await sidebar(fixture);
    expect(afterArchive.revision).toBeGreaterThan(completedSidebar.revision);
    expect(afterArchive.runs.some(item => item.runId === run.runId)).toBe(false);
    await expectInvalidated(fixture.client, afterArchive.revision, archiveCursor);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true`)).runs.map(item => item.runId))
      .toEqual([run.runId]);
    const remaining = (await fixture.client.listChats()).sessions.map(session => session.id);
    for (const chatId of chatIds) expect(remaining).toContain(chatId);
    for (const [index, chatId] of chatIds.entries()) {
      expect(await fixture.client.getMessages(chatId)).toEqual(chatMessages[index]);
    }
    for (const chatId of chatIds) expect(await fixture.client.deleteChat(chatId)).toEqual({ success: true });
    expect((await fixture.client.listChats()).sessions.map(session => session.id)).toEqual([]);
  }, fixtureOptions);
}, 120_000);

test('committed revisions invalidate coalesced clients and reconnect catches up by snapshot', async () => {
  await withIntegrationFixture('workflow-sidebar-invalidation', async fixture => {
    const observer = await fixture.connectObserver('sidebar-invalidation-observer');
    const cursor = observer.markEvents();
    const publishRequest = {
      requestId: crypto.randomUUID(),
      definitionId: crypto.randomUUID(),
      name: 'First',
      bundle: bundle('async def run(wf, inputs):\n    return "first"\nworkflow(name="First", run=run)'),
    };
    const first = await fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, publishRequest);
    await expectInvalidated(observer, 1, cursor);
    expect(invalidationsSince(observer, cursor).map(event => event.revision)).toEqual([1]);
    expect((await sidebar(fixture)).revision).toBe(1);

    const quietCursor = observer.markEvents();
    expect((await sidebar(fixture)).revision).toBe(1);
    expect(await fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, publishRequest)).toEqual(first);
    expect(await rejectionOf(fixture.client.post(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: 'run-00000000000000000000000000000000',
    }))).toMatchObject({ status: 404, body: { errorCode: 'WORKFLOW_NOT_FOUND' } });

    const burst = await Promise.all(['Burst one', 'Burst two', 'Burst three', 'Burst four'].map(name =>
      publish(
        fixture,
        name,
        `async def run(wf, inputs):\n    return ${JSON.stringify(name)}\nworkflow(name=${JSON.stringify(name)}, run=run)`,
      )));
    expect(burst).toHaveLength(4);
    const settled = await sidebar(fixture);
    expect(settled).toEqual({ revision: 5, runs: [], hasMoreTerminal: false });
    await expectInvalidated(observer, 5, quietCursor);
    const burstRevisions = invalidationsSince(observer, quietCursor).map(event => event.revision);
    expect(burstRevisions.length).toBeGreaterThan(0);
    expect(burstRevisions.length).toBeLessThanOrEqual(4);
    expect(burstRevisions.every(revision => revision >= 2 && revision <= 5)).toBe(true);
    expect(burstRevisions.every((revision, index) => index === 0 || revision > burstRevisions[index - 1]!)).toBe(true);
    expect(burstRevisions.at(-1)).toBe(5);

    const primaryCursor = fixture.client.markEvents();
    await observer.disconnect();
    await publish(
      fixture,
      'While disconnected',
      'async def run(wf, inputs):\n    return "missed"\nworkflow(name="While disconnected", run=run)',
    );
    await expectInvalidated(fixture.client, 6, primaryCursor);
    expect(invalidationsSince(observer, quietCursor).map(event => event.revision)).toEqual(burstRevisions);

    await observer.reconnect();
    await observer.ping();
    expect(await sidebar(fixture)).toEqual({ revision: 6, runs: [], hasMoreTerminal: false });
    expect(invalidationsSince(observer, quietCursor).map(event => event.revision)).toEqual(burstRevisions);

    const late = await fixture.connectObserver('sidebar-late-observer');
    expect(invalidationsSince(late, 0)).toEqual([]);
    expect((await late.get<WorkflowSidebarResponse>(sidebarPath)).revision).toBe(6);

    const reconnectCursor = observer.markEvents();
    const lateCursor = late.markEvents();
    await publish(
      fixture,
      'After reconnect',
      'async def run(wf, inputs):\n    return "after"\nworkflow(name="After reconnect", run=run)',
    );
    await expectInvalidated(observer, 7, reconnectCursor);
    await expectInvalidated(late, 7, lateCursor);
    expect(invalidationsSince(observer, reconnectCursor).map(event => event.revision)).toEqual([7]);
    expect(invalidationsSince(late, lateCursor).map(event => event.revision)).toEqual([7]);
    expect((await sidebar(fixture)).revision).toBe(7);
  }, fixtureOptions);
}, 90_000);

test('an unreadable workflow journal reports the checked sidebar error without changing storage', async () => {
  const damaged = 'synthetic invalid workflow store';
  await withIntegrationFixture('workflow-sidebar-unavailable', async fixture => {
    expect(await rejectionOf(fixture.client.get(sidebarPath))).toMatchObject({
      status: 503,
      body: { errorCode: 'WORKFLOW_STORAGE_UNAVAILABLE', retryable: true },
    });
    expect(await rejectionOf(fixture.client.get(`${sidebarPath}?origin=manual`))).toMatchObject({
      status: 400,
      body: { errorCode: 'WORKFLOW_VALIDATION_FAILED', retryable: false },
    });
    const unauthorized = await fetch(fixture.client.baseUrl + sidebarPath);
    expect(unauthorized.status).toBe(401);
    expect(unauthorized.headers.get('cache-control')).toBe('no-store');
    expect(await unauthorized.json()).toMatchObject({ errorCode: 'AUTH_SESSION_INVALID' });
    expect(await readFile(join(fixture.dirs.workspace, 'workflow-journal.sqlite'), 'utf8')).toBe(damaged);
  }, {
    projectRoots: 'separate',
    prepareControllerWorkspace: async dirs => {
      await seedCurrentWorkspace(dirs.workspace);
      await writeFile(join(dirs.workspace, 'workflow-journal.sqlite'), damaged, { mode: 0o600 });
    },
  });
}, 60_000);
