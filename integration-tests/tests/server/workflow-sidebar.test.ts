import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatListResponse } from '../../../contract/chat-list.js';
import type {
  WorkflowDefinition, WorkflowDeleteDefinitionRequest, WorkflowPreviewRequest, WorkflowPreviewResponse,
  WorkflowRun, WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import type { SetChatArchivedRequest, SetChatPinnedRequest } from '../../../contract/chat-order-contracts.js';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import type { WorkflowsInvalidatedMessage } from '../../../contract/ws-revision-invalidations.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { singleFileWorkflowBundle as bundle, sidebarRun, waitForRunDetail } from '../../support/workflow-runs.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';

const base = '/api/v1/workflows';
const chatListPath = '/api/v1/chats';
const removedSidebarPath = `${base}/runs/sidebar`;
const CHAT_LIST_FIELDS = ['lastSelectedChatId', 'sessions', 'sidebarOrder', 'total', 'workflowRuns'];
const RUNS_PAST_THE_FORMER_FIRST_PAGE = 257;
const fixtureOptions = {
  projectRoots: 'separate',
  serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' },
} as const;

const decisionSource = `async def run(wf, inputs):
    return (await wf.ask("Continue?", choices=[{"id": "yes"}], name="choose"))["choice"]
workflow(name="Sidebar decision", run=run)`;

const shellSource = `async def run(wf, inputs):
    return (await wf.run_shell_blocking(r"""if [ -e first-attempt ]; then printf recovered; else : > first-attempt; while [ ! -f release-sidebar ]; do sleep 0.05; done; exit 7; fi""", name="print"))["output"]
workflow(name="Sidebar shell retry", run=run)`;

function settledSource(name: string): string {
  return `async def run(wf, inputs):
    return "settled"
workflow(name=${JSON.stringify(name)}, run=run)`;
}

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

function intentFor(
  fixture: IntegrationFixture,
  definition: WorkflowDefinition,
): WorkflowPreviewRequest {
  return {
    source: { published: { definitionId: definition.definitionId, revision: definition.revision } },
    inputs: {},
    budget: { maxLaunches: 1 },
    target: {
      executorId: fixture.client.executorId,
      projectPath: fixture.executionDirs.project,
      agentId: 'shell',
    },
  };
}

async function launch(
  fixture: IntegrationFixture,
  definition: WorkflowDefinition,
  maxLaunches: number,
): Promise<WorkflowRun> {
  const intent = { ...intentFor(fixture, definition), budget: { maxLaunches } };
  const preview = await fixture.client.post<WorkflowPreviewResponse>(`${base}/preview`, intent);
  const { run } = await fixture.client.post<WorkflowRunResponse>(`${base}/runs`, {
    ...intent,
    requestId: crypto.randomUUID(),
    previewDigest: preview.previewDigest,
    confirmBypass: preview.requiresBypassConfirmation,
  } satisfies WorkflowStartRequest);
  return run;
}

async function launchSettled(fixture: IntegrationFixture, name: string): Promise<string> {
  const run = await launch(fixture, await publish(fixture, name, settledSource(name)), 1);
  await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
  return run.runId;
}

function chatList(fixture: IntegrationFixture): Promise<ChatListResponse> {
  return fixture.client.listChats();
}

type ListGroup = ChatListResponse['sessions'][number]['orderGroup'];
type RunGroup = Exclude<ListGroup, 'orphan'>;
const GROUP_RANK: Record<ListGroup, number> = { pinned: 0, orphan: 1, normal: 1, archived: 2 };

function groupsOf(list: ChatListResponse): Record<string, ListGroup> {
  return Object.fromEntries([
    ...list.sessions.map(session => [session.id, session.orderGroup] as const),
    ...list.workflowRuns.map(run => [
      run.runId,
      run.isPinned ? 'pinned' : run.isArchived ? 'archived' : 'normal',
    ] as const),
  ]);
}

function expectUnifiedList(list: ChatListResponse): void {
  const chatIds = list.sessions.map(session => session.id);
  const runIds = list.workflowRuns.map(run => run.runId);
  expect(Object.keys(list).sort()).toEqual(CHAT_LIST_FIELDS);
  expect(list.total).toBe(chatIds.length);
  expect(new Set([...chatIds, ...runIds]).size).toBe(chatIds.length + runIds.length);
  expect(new Set(list.sidebarOrder).size).toBe(list.sidebarOrder.length);
  expect([...list.sidebarOrder].sort()).toEqual([...chatIds, ...runIds].sort());
  expect(list.sidebarOrder.filter(id => chatIds.includes(id))).toEqual(chatIds);
  const groups = groupsOf(list);
  const ranks = list.sidebarOrder.map(id => GROUP_RANK[groups[id]]);
  expect(ranks).toEqual([...ranks].sort((left, right) => left - right));
}

function runOrder(list: ChatListResponse, runIds: readonly string[]): Record<RunGroup, string[]> {
  const groups = groupsOf(list);
  const order = list.sidebarOrder.filter(id => runIds.includes(id));
  const only = (group: RunGroup) => order.filter(id => groups[id] === group);
  return { pinned: only('pinned'), normal: only('normal'), archived: only('archived') };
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

function nextInvalidation(client: GarconTestClient, afterIndex: number): Promise<WorkflowsInvalidatedMessage> {
  return client.waitForEvent(
    (event): event is WorkflowsInvalidatedMessage => event.type === 'workflows-invalidated',
    'the next workflow invalidation',
    { afterIndex },
  );
}

async function expectRemovedSidebarRoute(fixture: IntegrationFixture): Promise<void> {
  const headerSets: Array<Record<string, string>> = [{}, { Authorization: 'Bearer synthetic-invalid-token' }];
  for (const headers of headerSets) {
    const refused = await fetch(fixture.client.baseUrl + removedSidebarPath, { headers });
    expect({ status: refused.status, body: await refused.text() }).toEqual({ status: 404, body: 'Not found' });
  }
  const queries = [
    '', '?origin=manual', '?archived=true', '?cursor=1', '?offset=-1', '?offset=1&offset=2',
    `?executorId=${fixture.client.executorId}`, '?owner=someone',
  ];
  for (const method of ['GET', 'POST']) {
    for (const query of queries) {
      const reply = await fixture.client.fetch(removedSidebarPath + query, { method });
      expect({ method, query, status: reply.status, body: await reply.text() })
        .toEqual({ method, query, status: 404, body: 'Not found' });
    }
  }
}

test('the workflow sidebar route is removed and the chat list is the only sidebar read', async () => {
  await withIntegrationFixture('workflow-sidebar-route', async fixture => {
    const empty = await chatList(fixture);
    expect(empty).toEqual({ sessions: [], total: 0, lastSelectedChatId: null, workflowRuns: [], sidebarOrder: [] });
    expect(await chatList(fixture)).toEqual(empty);
    await expectRemovedSidebarRoute(fixture);
  }, fixtureOptions);
}, 60_000);

test('the chat list starts without runs, tracks a waiting decision, and retains archived history', async () => {
  await withIntegrationFixture('workflow-sidebar-decision', async fixture => {
    const observer = await fixture.connectObserver('sidebar-decision-observer');
    const cursor = observer.markEvents();
    const empty = await chatList(fixture);
    expect(empty).toMatchObject({ sessions: [], total: 0, workflowRuns: [], sidebarOrder: [] });
    expect(await chatList(fixture)).toEqual(empty);

    const definition = await publish(fixture, 'Sidebar decision', decisionSource);
    await expectInvalidated(observer, 1, cursor);
    expect(invalidationsSince(observer, cursor).map(event => event.revision)).toEqual([1]);
    expect(await chatList(fixture)).toEqual(empty);

    const launchCursor = observer.markEvents();
    const run = await launch(fixture, definition, 1);
    const pending = await waitForRunDetail(fixture, run.runId, detail =>
      detail.run.status === 'awaiting-decision' && detail.pending.length === 1);
    const awaiting = await chatList(fixture);
    expectUnifiedList(awaiting);
    expect(awaiting.workflowRuns.map(item => item.runId)).toEqual([run.runId]);
    expect(awaiting.sidebarOrder).toEqual([run.runId]);
    const [entry] = awaiting.workflowRuns;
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
    await nextInvalidation(observer, launchCursor);

    expect(run.runId).toMatch(/^[0-9]{16}$/u);
    expect(entry).toMatchObject({
      isArchived: false, executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project,
      childChatIds: [], ownedChatIds: [],
    });
    const deleteRun = (body: object) => fixture.client.post(`${base}/runs/delete`, body);
    expect(await rejectionOf(deleteRun({
      requestId: crypto.randomUUID(), runId: run.runId, deleteChildChats: true,
    }))).toMatchObject({ status: 400, body: { errorCode: 'WORKFLOW_VALIDATION_FAILED' } });
    expect(await rejectionOf(deleteRun({
      requestId: crypto.randomUUID(), runId: run.runId, deleteChildChats: true, expectedChildChatIds: [],
    }))).toMatchObject({ status: 409 });
    expect(await rejectionOf(fixture.client.post(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    }))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
    expect(await chatList(fixture)).toEqual(awaiting);

    const stopCursor = observer.markEvents();
    await fixture.client.post<WorkflowRunResponse>(`${base}/runs/stop`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    });
    const stoppedDetail = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'stopped');
    const stopped = await chatList(fixture);
    expect(stopped.workflowRuns).toEqual([expect.objectContaining({
      runId: run.runId,
      status: 'stopped',
      updatedAt: stoppedDetail.run.updatedAt,
      journalVersion: stoppedDetail.run.journalVersion,
      attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      links: [],
      linksTruncated: false,
    })]);
    await nextInvalidation(observer, stopCursor);

    const archiveCursor = observer.markEvents();
    const archived = await fixture.client.post<WorkflowRunResponse>(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    });
    expect(archived.run).toMatchObject({ runId: run.runId, archived: true, status: 'stopped' });
    const afterArchive = await chatList(fixture);
    expectUnifiedList(afterArchive);
    expect(afterArchive.workflowRuns).toMatchObject([{ runId: run.runId, isArchived: true, definitionId: definition.definitionId }]);
    expect(afterArchive.sidebarOrder).toEqual([run.runId]);
    await nextInvalidation(observer, archiveCursor);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs`)).runs).toEqual([]);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true`)).runs)
      .toMatchObject([{ runId: run.runId, archived: true, status: 'stopped' }]);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true&origin=manual`)).runs
      .map(item => item.runId)).toEqual([run.runId]);
  }, fixtureOptions);
}, 90_000);

test('confirmed shell attempts expose failed and retried links and deleting archived history preserves their chats', async () => {
  await withIntegrationFixture('workflow-sidebar-shell-links', async fixture => {
    const definition = await publish(fixture, 'Sidebar shell retry', shellSource);
    const run = await launch(fixture, definition, 2);
    const running = await waitForRunDetail(fixture, run.runId, detail => {
      const operation = detail.trace[0];
      const attempt = operation?.attempts[0];
      return attempt?.status === 'running' && attempt.chatId !== undefined
        && operation?.receipt?.chatId === attempt.chatId;
    });
    const shellOperation = running.trace[0];
    const runningAttempt = shellOperation?.attempts[0];
    if (!shellOperation || !runningAttempt?.chatId) throw new Error('Missing running shell attempt');
    const runningLink = {
      operationId: shellOperation.id,
      attempt: runningAttempt.number,
      chatId: runningAttempt.chatId,
      attemptCount: 1,
    };
    const runningAttention = { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 };
    const runningEntry = await sidebarRun(fixture.client, run.runId);
    expect(runningEntry).toMatchObject({
      runId: run.runId,
      name: 'Sidebar shell retry',
      status: 'running',
      origin: { kind: 'manual' },
      definitionId: definition.definitionId,
      updatedAt: running.run.updatedAt,
      journalVersion: running.run.journalVersion,
      attention: runningAttention,
      hasUnresolvedAttempts: true,
      linksTruncated: false,
    });
    expect(runningEntry.links).toEqual([{ ...runningLink, active: true }]);

    expect(await rejectionOf(fixture.client.post(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    }))).toMatchObject({
      status: 409,
      body: { errorCode: 'WORKFLOW_CONFLICT', error: 'Finish the run and resolve all outstanding effects first.' },
    });
    expect(await sidebarRun(fixture.client, run.runId)).toMatchObject({
      status: 'running',
      attention: runningAttention,
      links: [{ ...runningLink, active: true }],
    });

    await writeFile(join(fixture.executionDirs.project, 'release-sidebar'), 'released');
    const failedDetail = await waitForRunDetail(fixture, run.runId, detail => detail.trace[0]?.status === 'failed');
    const failedAttempt = failedDetail.trace[0]?.attempts[0];
    if (!failedAttempt?.chatId) throw new Error('Missing failed shell attempt chat');
    expect(failedAttempt).toMatchObject({ number: 1, status: 'failed', chatId: runningAttempt.chatId });
    const failedEntry = await sidebarRun(fixture.client, run.runId);
    expect(failedEntry).toMatchObject({
      status: 'needs-attention',
      attention: { running: 0, awaitingDecision: 0, failed: 1, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      linksTruncated: false,
    });
    expect(failedEntry.links).toEqual([runningLink]);

    await fixture.client.post<WorkflowRunResponse>(`${base}/runs/retry`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
      operationId: shellOperation.id,
      attempt: failedAttempt.number,
    });
    const completed = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
    const completedOperation = completed.trace[0];
    const attempts = completedOperation?.attempts ?? [];
    expect(attempts.map(attempt => ({ number: attempt.number, status: attempt.status })))
      .toEqual([{ number: 1, status: 'failed' }, { number: 2, status: 'completed' }]);
    const retryAttempt = attempts[1];
    if (!completedOperation || !retryAttempt?.chatId) throw new Error('Missing retried shell attempt');
    expect(retryAttempt.chatId).not.toBe(failedAttempt.chatId);
    const completedEntry = await sidebarRun(fixture.client, run.runId);
    expect(completedEntry).toMatchObject({
      status: 'completed',
      updatedAt: completed.run.updatedAt,
      journalVersion: completed.run.journalVersion,
      attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      linksTruncated: false,
    });
    expect(completedEntry.links).toEqual([
      { operationId: completedOperation.id, attempt: retryAttempt.number, chatId: retryAttempt.chatId, attemptCount: 1 },
      runningLink,
    ]);

    const chatIds = [failedAttempt.chatId, retryAttempt.chatId];
    expect(new Set([run.runId, ...chatIds]).size).toBe(3);
    for (const id of [run.runId, ...chatIds]) expect(id).toMatch(/^[0-9]{16}$/u);
    expect(completedEntry).toMatchObject({
      childChatIds: expect.arrayContaining(chatIds), ownedChatIds: expect.arrayContaining(chatIds),
    });
    const chatMessages = await Promise.all(chatIds.map(chatId => fixture.client.getMessages(chatId)));
    expect((await chatList(fixture)).sessions.map(session => session.id))
      .toEqual(expect.arrayContaining(chatIds));
    const archiveCursor = fixture.client.markEvents();
    const archived = await fixture.client.post<WorkflowRunResponse>(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: run.runId,
    });
    expect(archived.run).toMatchObject({ runId: run.runId, archived: true, status: 'completed' });
    const afterArchive = await chatList(fixture);
    expectUnifiedList(afterArchive);
    expect(groupsOf(afterArchive)).toEqual({
      [run.runId]: 'archived', [chatIds[0]]: 'archived', [chatIds[1]]: 'archived',
    });
    expect([...afterArchive.sidebarOrder].sort()).toEqual([run.runId, ...chatIds].sort());
    await nextInvalidation(fixture.client, archiveCursor);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true`)).runs.map(item => item.runId))
      .toEqual([run.runId]);
    const settings = await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    expect(settings.features).not.toHaveProperty('archivedWorkflowRetentionDays');
    const retired = await fixture.client.fetch(`${base}/runs/retention-preview?days=1`);
    expect(retired.status).toBe(404);
    await fixture.client.post(`${base}/definitions/delete`, {
      definitionId: definition.definitionId, expectedHead: definition.revision, requestId: crypto.randomUUID(),
    } satisfies WorkflowDeleteDefinitionRequest);
    await fixture.restartGarcon();
    const restored = await chatList(fixture);
    expectUnifiedList(restored);
    expect(restored.sidebarOrder).toEqual(afterArchive.sidebarOrder);
    expect(restored.workflowRuns).toMatchObject([{
      runId: run.runId, definitionId: definition.definitionId, isArchived: true,
      childChatIds: expect.arrayContaining(chatIds), ownedChatIds: expect.arrayContaining(chatIds),
    }]);
    expect(await rejectionOf(fixture.client.post(`${base}/runs/delete`, {
      runId: run.runId, requestId: crypto.randomUUID(), deleteChildChats: true, expectedChildChatIds: [],
    }))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
    expect(restored.sessions.map(session => session.id)).toEqual(expect.arrayContaining(chatIds));
    await fixture.client.post(`${base}/runs/delete`, {
      runId: run.runId, requestId: crypto.randomUUID(), deleteChildChats: false,
    });
    const detached = await chatList(fixture);
    expectUnifiedList(detached);
    expect(detached.workflowRuns).toEqual([]);
    expect(detached.sidebarOrder).toEqual(expect.arrayContaining(chatIds));
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs?archived=true`)).runs).toEqual([]);
    const remaining = detached.sessions.map(session => session.id);
    for (const chatId of chatIds) expect(remaining).toContain(chatId);
    for (const [index, chatId] of chatIds.entries()) {
      expect(await fixture.client.getMessages(chatId)).toEqual(chatMessages[index]);
    }
    for (const chatId of chatIds) expect(await fixture.client.deleteChat(chatId)).toEqual({ success: true });
    expect(await chatList(fixture)).toEqual({ sessions: [], total: 0, lastSelectedChatId: null, workflowRuns: [], sidebarOrder: [] });
  }, fixtureOptions);
}, 120_000);

test('chat order routes refuse run IDs and run pins with manual order survive a restart', async () => {
  await withIntegrationFixture('workflow-sidebar-run-order', async fixture => {
    const { client } = fixture;
    const oldest = await launchSettled(fixture, 'Sidebar oldest');
    const lower = await launchSettled(fixture, 'Sidebar lower');
    const upper = await launchSettled(fixture, 'Sidebar upper');
    const pinned = await launchSettled(fixture, 'Sidebar pinned');
    const archived = await launchSettled(fixture, 'Sidebar archived');
    const runIds = [oldest, lower, upper, pinned, archived];
    expect(runOrder(await chatList(fixture), runIds))
      .toEqual({ pinned: [], normal: [archived, pinned, upper, lower, oldest], archived: [] });
    expect(await client.togglePinned(pinned)).toEqual({ success: true, isPinned: true });
    expect(await client.reorderChat({ chatId: oldest, placement: { kind: 'relative', referenceChatId: upper, position: 'before' } }))
      .toEqual({ success: true, chatId: oldest, orderGroup: 'normal', changed: true });
    await client.post<WorkflowRunResponse>(`${base}/runs/archive`, { requestId: crypto.randomUUID(), runId: archived });
    const before = await chatList(fixture);
    const expectedGroups: Record<string, RunGroup> = {
      [pinned]: 'pinned', [oldest]: 'normal', [lower]: 'normal', [upper]: 'normal', [archived]: 'archived',
    };
    expectUnifiedList(before);
    expect(runOrder(before, runIds)).toEqual({ pinned: [pinned], normal: [oldest, upper, lower], archived: [archived] });
    expect(before.sidebarOrder).toEqual([pinned, oldest, upper, lower, archived]);
    expect(groupsOf(before)).toEqual(expectedGroups);

    type Refusal = { status: number; body: { errorCode: string; error: string } };
    const notFound = (error: string): Refusal => ({ status: 404, body: { errorCode: 'SESSION_NOT_FOUND', error } });
    const refused: Array<[() => Promise<unknown>, Refusal]> = [
      [() => client.toggleArchive(archived), notFound('Session not found')],
      [() => client.toggleArchive(oldest), notFound('Session not found')],
      [() => client.put('/api/v1/chats/archive', { chatId: archived, isArchived: false } satisfies SetChatArchivedRequest), notFound('Chat not found')],
      [() => client.put('/api/v1/chats/archive', { chatId: oldest, isArchived: true } satisfies SetChatArchivedRequest), notFound('Chat not found')],
      [() => client.togglePinned(archived), { status: 400, body: { errorCode: 'VALIDATION_FAILED', error: 'Archived runs cannot be pinned' } }],
      [() => client.put('/api/v1/chats/pin', { chatId: archived, isPinned: true } satisfies SetChatPinnedRequest), notFound('Chat not found')],
    ];
    for (const [request, expected] of refused) {
      expect(await rejectionOf(request())).toMatchObject(expected);
    }
    expect(await chatList(fixture)).toEqual(before);

    await fixture.restartGarcon();
    const after = await chatList(fixture);
    expectUnifiedList(after);
    expect(after.sidebarOrder).toEqual(before.sidebarOrder);
    expect(groupsOf(after)).toEqual(expectedGroups);
  }, fixtureOptions);
}, 120_000);

test('the chat list interleaves chats and runs in one order across pins, reorders and archives', async () => {
  await withIntegrationFixture('workflow-sidebar-mixed-order', async fixture => {
    const { client } = fixture;
    const seedChat = async (content: string): Promise<string> => {
      const chatId = fixture.newChatId();
      const started = await client.startDirectChat({
        chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
      });
      await client.waitForTurnTerminal(chatId, started.turnId);
      return chatId;
    };
    const order = async () => (await chatList(fixture)).sidebarOrder;
    const olderChat = await seedChat('Synthetic older chat');
    const olderRun = await launchSettled(fixture, 'Synthetic older run');
    const newerChat = await seedChat('Synthetic newer chat');
    const newerRun = await launchSettled(fixture, 'Synthetic newer run');

    const created = await chatList(fixture);
    expectUnifiedList(created);
    expect(created.sessions.map(session => session.id)).toEqual([newerChat, olderChat]);
    expect(created.sidebarOrder).toEqual([newerRun, newerChat, olderRun, olderChat]);

    expect(await client.reorderChat({ chatId: olderChat, placement: { kind: 'relative', referenceChatId: newerRun, position: 'after' } }))
      .toEqual({ success: true, chatId: olderChat, orderGroup: 'normal', changed: true });
    expect(await order()).toEqual([newerRun, olderChat, newerChat, olderRun]);
    expect(await client.reorderChat({ chatId: olderRun, placement: { kind: 'relative', referenceChatId: newerChat, position: 'before' } }))
      .toEqual({ success: true, chatId: olderRun, orderGroup: 'normal', changed: true });
    expect(await order()).toEqual([newerRun, olderChat, olderRun, newerChat]);

    expect(await client.togglePinned(olderRun)).toEqual({ success: true, isPinned: true });
    expect(await client.togglePinned(newerChat)).toEqual({ success: true, isPinned: true });
    expect(await client.reorderChat({ chatId: olderRun, placement: { kind: 'boundary', boundary: 'top' } }))
      .toMatchObject({ success: true, chatId: olderRun, orderGroup: 'pinned' });
    expect(await order()).toEqual([olderRun, newerChat, newerRun, olderChat]);

    await client.post<WorkflowRunResponse>(`${base}/runs/archive`, { requestId: crypto.randomUUID(), runId: newerRun });
    expect(await client.toggleArchive(olderChat)).toEqual({ success: true, isArchived: true });
    const arranged = await chatList(fixture);
    const expectedGroups: Record<string, RunGroup> = {
      [olderRun]: 'pinned', [newerChat]: 'pinned', [olderChat]: 'archived', [newerRun]: 'archived',
    };
    expectUnifiedList(arranged);
    expect(arranged.sidebarOrder).toEqual([olderRun, newerChat, olderChat, newerRun]);
    expect(groupsOf(arranged)).toEqual(expectedGroups);

    await fixture.restartGarcon();
    const after = await chatList(fixture);
    expectUnifiedList(after);
    expect(after.sidebarOrder).toEqual(arranged.sidebarOrder);
    expect(groupsOf(after)).toEqual(expectedGroups);
  }, fixtureOptions);
}, 120_000);

test('the chat list carries the run history past the former first sidebar page', async () => {
  await withIntegrationFixture('workflow-sidebar-history', async fixture => {
    const definition = await publish(fixture, 'Sidebar history', settledSource('Sidebar history'));
    const intent = intentFor(fixture, definition);
    const preview = await fixture.client.post<WorkflowPreviewResponse>(`${base}/preview`, intent);
    const start = {
      ...intent,
      previewDigest: preview.previewDigest,
      confirmBypass: preview.requiresBypassConfirmation,
    };
    const runIds: string[] = [];
    for (let index = 0; index < RUNS_PAST_THE_FORMER_FIRST_PAGE; index += 1) {
      const { run } = await fixture.client.post<WorkflowRunResponse>(`${base}/runs`, {
        ...start, requestId: crypto.randomUUID(),
      } satisfies WorkflowStartRequest);
      runIds.push(run.runId);
    }
    expect(new Set(runIds).size).toBe(RUNS_PAST_THE_FORMER_FIRST_PAGE);
    const settled = await waitForStableState('the run history to settle', () => chatList(fixture),
      list => list.workflowRuns.length === runIds.length && list.workflowRuns.every(run => run.status === 'completed'),
      { timeoutMs: 60_000, intervalMs: 100 });
    expectUnifiedList(settled);
    expect(settled.workflowRuns.every(run => run.definitionId === definition.definitionId)).toBe(true);
    expect([...settled.sidebarOrder].sort()).toEqual([...runIds].sort());
  }, fixtureOptions);
}, 120_000);

test('committed revisions invalidate coalesced clients and a reconnect reads the current list', async () => {
  await withIntegrationFixture('workflow-sidebar-invalidation', async fixture => {
    const observer = await fixture.connectObserver('sidebar-invalidation-observer');
    const cursor = observer.markEvents();
    const publishRequest = {
      requestId: crypto.randomUUID(),
      definitionId: crypto.randomUUID(),
      name: 'First',
      bundle: bundle(settledSource('First')),
    };
    const first = await fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, publishRequest);
    await expectInvalidated(observer, 1, cursor);
    expect(invalidationsSince(observer, cursor).map(event => event.revision)).toEqual([1]);
    expect((await chatList(fixture)).workflowRuns).toEqual([]);

    const quietCursor = observer.markEvents();
    expect((await chatList(fixture)).workflowRuns).toEqual([]);
    expect(await fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, publishRequest)).toEqual(first);
    expect(await rejectionOf(fixture.client.post(`${base}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: '1000000000000000',
    }))).toMatchObject({ status: 404, body: { errorCode: 'WORKFLOW_NOT_FOUND' } });
    expect(invalidationsSince(observer, quietCursor)).toEqual([]);

    const burst = await Promise.all(['Burst one', 'Burst two', 'Burst three', 'Burst four'].map(name =>
      publish(fixture, name, settledSource(name))));
    expect(burst).toHaveLength(4);
    expect((await chatList(fixture)).workflowRuns).toEqual([]);
    await expectInvalidated(observer, 5, quietCursor);
    const burstRevisions = invalidationsSince(observer, quietCursor).map(event => event.revision);
    expect(burstRevisions.length).toBeGreaterThan(0);
    expect(burstRevisions.length).toBeLessThanOrEqual(4);
    expect(burstRevisions.every(revision => revision >= 2 && revision <= 5)).toBe(true);
    expect(burstRevisions.every((revision, index) => index === 0 || revision > burstRevisions[index - 1]!)).toBe(true);
    expect(burstRevisions.at(-1)).toBe(5);

    const late = await fixture.connectObserver('sidebar-late-observer');
    expect(invalidationsSince(late, 0)).toEqual([]);
    expect(await late.listChats()).toEqual(await fixture.client.listChats());

    const reconnectCursor = observer.markEvents();
    const lateCursor = late.markEvents();
    const primaryCursor = fixture.client.markEvents();
    await publish(fixture, 'After reconnect', settledSource('After reconnect'));
    await expectInvalidated(observer, 6, reconnectCursor);
    await expectInvalidated(late, 6, lateCursor);
    await expectInvalidated(fixture.client, 6, primaryCursor);
    expect(invalidationsSince(observer, reconnectCursor).map(event => event.revision)).toEqual([6]);
    expect(invalidationsSince(late, lateCursor).map(event => event.revision)).toEqual([6]);
    expect(invalidationsSince(fixture.client, primaryCursor).map(event => event.revision)).toEqual([6]);
    expect((await chatList(fixture)).workflowRuns).toEqual([]);

    const missedCursor = observer.markEvents();
    const missedPrimaryCursor = fixture.client.markEvents();
    await observer.disconnect();
    const missedRun = await launchSettled(fixture, 'While disconnected');
    await nextInvalidation(fixture.client, missedPrimaryCursor);
    expect(invalidationsSince(observer, missedCursor)).toEqual([]);

    await observer.reconnect();
    await observer.ping();
    const caughtUp = await observer.listChats();
    expectUnifiedList(caughtUp);
    expect(caughtUp.sidebarOrder).toEqual([missedRun]);
    expect(caughtUp).toEqual(await fixture.client.listChats());
    expect(invalidationsSince(observer, missedCursor)).toEqual([]);
  }, fixtureOptions);
}, 120_000);

test('an unreadable workflow journal fails the chat list once a run is registered without changing storage', async () => {
  const damaged = 'synthetic invalid workflow store';
  await withIntegrationFixture('workflow-sidebar-unavailable', async fixture => {
    const runId = await launchSettled(fixture, 'Sidebar unreadable');
    const before = await chatList(fixture);
    expectUnifiedList(before);
    expect(before.sidebarOrder).toEqual([runId]);
    await fixture.restartGarcon({
      beforeStart: async () => {
        await writeFile(join(fixture.dirs.workspace, 'workflows.sqlite'), damaged, { mode: 0o600 });
      },
    });
    expect(await rejectionOf(chatList(fixture))).toMatchObject({
      status: 503,
      body: { errorCode: 'WORKFLOW_STORAGE_UNAVAILABLE', retryable: true },
    });
    const unauthenticated = await fetch(fixture.client.baseUrl + chatListPath);
    expect(unauthenticated.status).toBe(401);
    await expectRemovedSidebarRoute(fixture);
    expect(await readFile(join(fixture.dirs.workspace, 'workflows.sqlite'), 'utf8')).toBe(damaged);
  }, fixtureOptions);
}, 90_000);
