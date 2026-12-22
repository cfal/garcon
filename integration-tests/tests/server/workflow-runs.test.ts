import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  WorkflowBudgetPreviewRequest, WorkflowDefinition, WorkflowExtendBudgetRequest, WorkflowFixture, WorkflowPreviewRequest, WorkflowPreviewResponse,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowSimulateRequest,
  WorkflowSimulateResponse, WorkflowStartRequest, WorkflowValidateResponse,
} from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { saveWorkflowSource, sidebarRun, singleFileWorkflowBundle as bundle, waitForRunDetail } from '../../support/workflow-runs.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { WORKFLOW_REVIEW_STARTER, WORKFLOW_SCENARIO_PRESETS } from '../../../web/src/lib/workflows/simulation/workflow-presets.js';

const base = '/api/v1/workflows';
const review = bundle(WORKFLOW_REVIEW_STARTER);

const fixtureFor = (actionId: string, occurrence: number, observation: WorkflowFixture['observation']): WorkflowFixture =>
  ({ actionId, occurrence, branchPath: [], observation });

test('workflow authoring requires a browser session before reading the request', async () => {
  await withIntegrationFixture('workflow-browser-authority', async fixture => {
    for (const path of ['/validate', '/simulate', '/preview', '/runs', '/runs/delete', '/definitions/delete']) {
      const refused = await fetch(fixture.client.baseUrl + base + path, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{',
      });
      expect(refused.status).toBe(401);
      expect(refused.headers.get('cache-control')).toBe('no-store');
      expect(await refused.json()).toMatchObject({ errorCode: 'AUTH_SESSION_INVALID' });
    }
    const validated = await fixture.client.post<WorkflowValidateResponse>(base + '/validate', { draftRevision: 1, bundle: review });
    expect(validated.program?.actions).toHaveLength(3);
  });
}, 60_000);

test('an unreadable workflow journal fences live routes and deletion but leaves simulation and chat working', async () => {
  const damaged = 'synthetic invalid workflow store';
  await withIntegrationFixture('workflow-storage-unavailable', async fixture => {
    const unavailable = { status: 503, body: { errorCode: 'WORKFLOW_STORAGE_UNAVAILABLE' } };
    expect(await rejectionOf(fixture.client.get(base + '/runs'))).toMatchObject(unavailable);
    const source = bundle('async def run(wf, inputs):\n    return "isolated"\nworkflow(name="Store isolation", run=run)');
    expect(await rejectionOf(fixture.client.post(base + '/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name: 'Store isolation', bundle: source,
    }))).toMatchObject(unavailable);
    const simulated = await fixture.client.post<WorkflowSimulateResponse>(base + '/simulate', {
      bundle: source, draftRevision: 1, inputs: {}, limits: { maxOperations: 1 }, scenario: [],
    } satisfies WorkflowSimulateRequest);
    expect(simulated).toMatchObject({ status: 'completed', result: 'isolated' });
    const chatId = fixture.newChatId();
    const started = await fixture.client.startChat({
      chatId, agentId: 'shell', model: 'notes', projectPath: fixture.executionDirs.project,
      command: 'Synthetic note', permissionMode: 'default', thinkingMode: 'none', origin: 'interactive',
      agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
    await fixture.client.waitForProcessing(chatId, false);
    expect(await rejectionOf(fixture.client.deleteChat(chatId))).toMatchObject(unavailable);
    const listed = await fixture.client.listChats();
    expect(listed.sessions.some(s => s.id === chatId)).toBe(true);
    expect(listed.workflowRuns).toEqual([]);
    expect(listed.sidebarOrder).toEqual(listed.sessions.map(session => session.id));
    expect(await readFile(join(fixture.dirs.workspace, 'workflows.sqlite'), 'utf8')).toBe(damaged);
  }, { projectRoots: 'separate', prepareControllerWorkspace: async dirs => {
    await seedCurrentWorkspace(dirs.workspace);
    await writeFile(join(dirs.workspace, 'workflows.sqlite'), damaged, { mode: 0o600 });
  } });
}, 60_000);

test('scenario forks use exact prior completions and never create chats or live runs', async () => {
  await withIntegrationFixture('workflow-simulation-isolation', async fixture => {
    const sessions = (await fixture.client.listChats()).sessions;
    const liveBefore = await fixture.client.get<WorkflowRunsResponse>(`${base}/runs`);
    const source = { draftRevision: 9, bundle: review };
    const valid = await fixture.client.post<WorkflowValidateResponse>(`${base}/validate`, source);
    expect(valid.program?.actions.map(a => a.id).sort()).toEqual(['fix', 'review', 'write']);
    const simulate = (r: WorkflowSimulateRequest) => fixture.client.post<WorkflowSimulateResponse>(`${base}/simulate`, r);
    const immediate = WORKFLOW_SCENARIO_PRESETS.find(preset => preset.id === 'approve-immediately');
    const twice = WORKFLOW_SCENARIO_PRESETS.find(preset => preset.id === 'request-changes-twice');
    if (!immediate || !twice) throw new Error('Missing shipped workflow scenario presets');

    const firstTrace = await simulate({
      ...source, inputs: { ...immediate.inputs }, limits: { maxOperations: 16 }, scenario: [...immediate.fixtures],
    });
    expect(firstTrace).toMatchObject({
      kind: 'simulation', bundleDigest: valid.bundleDigest, status: 'completed', pending: [], unusedFixtures: [],
      truncated: false, result: expect.objectContaining({ text: 'Synthetic draft A' }),
    });
    expect(firstTrace.trace.map(op => op.actionId)).toEqual(['write', 'review']);
    expect(firstTrace.trace.every(op => op.forkFrom === undefined)).toBe(true);
    expect(firstTrace.trace.flatMap(op => op.attempts).every(attempt => attempt.chatId === undefined)).toBe(true);
    expect(await simulate({ ...source, inputs: { ...immediate.inputs }, limits: { maxOperations: 16 }, scenario: [...immediate.fixtures] }))
      .toEqual(firstTrace);
    expect(await simulate({
      ...source, inputs: { ...immediate.inputs }, limits: { maxOperations: 16 }, scenario: [...immediate.fixtures.slice(0, 1)],
    })).toMatchObject({ status: 'awaiting-fixture', pending: [{ actionId: 'review', occurrence: 1, branchPath: [] }] });

    const scenario: WorkflowFixture[] = [...twice.fixtures];
    const request: WorkflowSimulateRequest = {
      ...source, inputs: { ...twice.inputs }, limits: { maxOperations: 16 }, scenario,
    };
    const trace = await simulate(request);
    expect(trace).toMatchObject({
      kind: 'simulation', bundleDigest: valid.bundleDigest, status: 'completed', pending: [], unusedFixtures: [],
      truncated: false, result: expect.objectContaining({ text: 'Synthetic draft C' }),
    });
    expect(trace.trace.map(op => op.actionId)).toEqual(['write', 'review', 'fix', 'review', 'fix', 'review']);
    const [draft, , second, , third] = trace.trace;
    expect(second.forkFrom).toBe(draft.id);
    expect(third.forkFrom).toBe(second.id);
    expect(third.id).not.toBe(second.id);
    expect(trace.trace.flatMap(op => op.attempts).every(attempt => attempt.chatId === undefined)).toBe(true);
    expect(await simulate(request)).toEqual(trace);

    const partial = await simulate({ ...request, scenario: scenario.slice(0, -1) });
    expect(partial).toMatchObject({ kind: 'simulation', bundleDigest: valid.bundleDigest, status: 'awaiting-fixture',
      pending: [{ actionId: 'review', occurrence: 3, branchPath: [] }] });
    expect(partial.trace.filter(op => op.status === 'completed')).toHaveLength(5);
    expect((await simulate({ ...request, limits: { maxOperations: 2 } })).status).toBe('budget-limited');

    expect(await rejectionOf(fixture.client.post<WorkflowSimulateResponse>(`${base}/simulate`, {
      ...request,
      scenario: [{ actionId: 'write', occurrence: 1, branchPath: [],
        observation: { agent: { text: 'Synthetic draft A', checkpoint: 'forged-checkpoint' } } }],
    }))).toMatchObject({ status: 400, body: { errorCode: 'WORKFLOW_VALIDATION_FAILED' } });

    const liveAfter = await fixture.client.get<WorkflowRunsResponse>(`${base}/runs`);
    expect(liveAfter.runs).toEqual(liveBefore.runs);
    expect((await fixture.client.listChats()).sessions.map(s => s.id)).toEqual(sessions.map(s => s.id));
  });
}, 60_000);

test('two subscribers see the same keyed occurrences once, before producer completion', async () => {
  await withIntegrationFixture('workflow-keyed-subscriptions', async fixture => {
    const source = bundle(`async def run(wf, inputs):
    async def verify_item(branch, item):
        return (await branch.start_chat_blocking("Verify.", name="verify", data={"item": item["data"]}))["text"]
    async def audit_item(branch, item):
        return (await branch.start_chat_blocking("Audit.", name="audit", data={"item": item["data"]}))["text"]
    return await wf.each("Gather.", name="research", signal="finding", schema={"text": "text"}, subscribers={"verify": verify_item, "audit": audit_item})
workflow(name="Findings", run=run)`);
    const signal = (key: string, text: string) => fixtureFor('research', 1,
      { signal: { signalId: 'finding', key, data: { text } } });
    const scenario = [signal('F-7', 'first'), signal('F-7', 'first'), signal('F-9', 'second')];
    const simulate = (fixtures: WorkflowFixture[]) => fixture.client.post<WorkflowSimulateResponse>(base + '/simulate', {
      bundle: source, draftRevision: 1, inputs: {}, scenario: fixtures, limits: { maxOperations: 12 },
    } satisfies WorkflowSimulateRequest);
    const intake = await simulate(scenario);
    const consumers = intake.trace.filter(op => op.actionId !== 'research');
    expect(consumers).toHaveLength(4);
    const origins = consumers.map(op => {
      const signal = op.causes.find(c => c.kind === 'signal');
      expect(signal?.operationId).toBe(intake.trace.find(p => p.actionId === 'research')?.id);
      return [op.actionId, signal?.itemKey].join(':');
    }).sort();
    expect(origins).toEqual(['audit:F-7', 'audit:F-9', 'verify:F-7', 'verify:F-9']);
    expect(new Set(consumers.map(op => op.id)).size).toBe(4);
    const complete = await simulate([...scenario, ...consumers.toReversed().map(op => ({
      branchPath: op.branchPath, occurrence: op.occurrence, actionId: op.actionId,
      observation: { agent: { text: op.id } },
    })), fixtureFor('research', 1, { agent: { text: 'Done.' } }), fixtureFor('research', 1, { close: { signalId: 'finding' } })]);
    expect(complete.status).toBe('completed');
    expect(complete.trace).toHaveLength(5);
    const conflicting = await simulate([signal('F-7', 'first'), signal('F-7', 'different')]);
    expect(conflicting.diagnostics.length).toBeGreaterThan(0);
    expect(conflicting.status).not.toBe('completed');
  });
}, 60_000);

test('a published run keeps its pending decision across restart, republish and duplicate submissions', async () => {
  await withIntegrationFixture('workflow-pending-restart', async fixture => {
    const source = bundle(`async def run(wf, inputs):
    return (await wf.ask("Continue?", choices=[{"id": "yes"},{"id": "no"}], name="choose"))["choice"]
workflow(name="Synthetic choice", run=run)`);
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>(base + path, body);
    const definitionId = crypto.randomUUID();
    const publish = { requestId: crypto.randomUUID(), definitionId, name: 'Synthetic choice', bundle: source };
    const published = await post<WorkflowDefinition>('/definitions/publish', publish);
    const intent: WorkflowPreviewRequest = {
      source: { published: { definitionId, revision: published.revision } }, inputs: {}, budget: { maxLaunches: 4 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
    };
    const preview = await post<WorkflowPreviewResponse>('/preview', intent);
    const start: WorkflowStartRequest = { ...intent, previewDigest: preview.previewDigest, confirmBypass: false, requestId: crypto.randomUUID() };
    const { run } = await post<WorkflowRunResponse>('/runs', start);
    expect((await post<WorkflowRunResponse>('/runs', start)).run.runId).toBe(run.runId);
    const pending = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1);
    expect(pending.run.status).toBe('awaiting-decision');
    const [choice] = pending.pending;
    const scenario = await post<WorkflowSimulateResponse>('/simulate', {
      draftRevision: 1, bundle: source, inputs: {}, scenario: [], limits: { maxOperations: 4 },
    } satisfies WorkflowSimulateRequest);
    const simulated = scenario.pending[0];
    expect(simulated.operationId).not.toBe(choice.operationId);
    await rejectionOf(post('/runs/decide', { runId: run.runId, operationId: simulated.operationId,
      choice: 'yes', fields: {}, requestId: crypto.randomUUID() }));
    expect((await waitForRunDetail(fixture, run.runId, () => true)).pending).toEqual([choice]);
    const updated = await post<WorkflowDefinition>('/definitions/publish', { ...publish, requestId: crypto.randomUUID(),
      expectedRevision: published.revision, bundle: bundle('async def run(wf, inputs):\n    return "different"\nworkflow(name="Changed", run=run)') });
    expect(updated.bundleDigest).not.toBe(published.bundleDigest);
    await fixture.crashAndRestartGarcon();
    expect((await post<WorkflowRunResponse>('/runs', start)).run.runId).toBe(run.runId);
    expect((await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1)).pending).toEqual([choice]);
    if (fixture.client.executorId !== 'local') {
      expect((await fixture.client.listChats()).sessions).toHaveLength(0);
      expect(await rejectionOf(fixture.client.delete(`/api/v1/executors/${fixture.client.executorId}`))).toMatchObject({
        status: 409, body: { errorCode: 'EXECUTOR_IN_USE' },
      });
    }
    const answer = { requestId: crypto.randomUUID(), runId: run.runId, operationId: choice.operationId, choice: 'yes', fields: {} };
    await post<WorkflowRunResponse>('/runs/decide', answer);
    await post<WorkflowRunResponse>('/runs/decide', answer);
    expect(await rejectionOf(post('/runs/decide', { ...answer, choice: 'no' }))).toMatchObject({ status: 409 });
    const settled = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
    expect(settled).toMatchObject({ result: 'yes', run: { status: 'completed', bundleDigest: published.bundleDigest } });
    expect(settled.trace).toHaveLength(1);
    expect((await fixture.client.get<WorkflowRunsResponse>(`${base}/runs`)).runs).toHaveLength(1);
  }, { projectRoots: 'separate' });
}, 90_000);

test('Run with bypass binds inherited provider permissions to the displayed source and budget', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  environment.model.scriptTurn([claudeText('First synthetic reply')]);
  environment.model.scriptTurn([claudeText('Approved synthetic reply')]);
  try {
    await withIntegrationFixture('workflow-consent', async fixture => {
      const source = bundle(`async def run(wf, inputs):
    first = await wf.start_chat_blocking("Return a synthetic label.", name="write")
    return (await wf.start_chat_blocking("Return a synthetic label.", name="write_again", data={"previous": first["text"]}))["text"]
workflow(name="Synthetic request", run=run)`);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, source), inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await fixture.client.post<WorkflowPreviewResponse>(base + '/preview', intent);
      expect(preview.requiresBypassConfirmation).toBe(true);
      expect(preview.actions).toMatchObject(['write', 'write_again'].map(actionId => ({ actionId, executorId: intent.target.executorId,
        permissionMode: 'bypassPermissions', inherited: expect.arrayContaining(['permissionMode']) })));
      const launch: WorkflowStartRequest = { ...intent, requestId: crypto.randomUUID(), previewDigest: preview.previewDigest, confirmBypass: true };
      const post = (body: WorkflowStartRequest) => fixture.client.post<WorkflowRunResponse>(base + '/runs', body);
      const previous = (await fixture.client.listChats()).sessions;
      expect(await rejectionOf(post({ ...launch, confirmBypass: false }))).toBeDefined();
      expect(await rejectionOf(post({ ...launch, budget: { maxLaunches: 3 } }))).toMatchObject({ status: 409 });
      expect((await fixture.client.listChats()).sessions).toHaveLength(previous.length);
      const { run } = await post(launch);
      const parked = await waitForRunDetail(fixture, run.runId, d => d.trace.some(op => op.status === 'budget-limited'));
      expect(parked.trace.at(-1)).toMatchObject({ status: 'budget-limited', data: { data: { previous: 'First synthetic reply' } }, attempts: [] });
      expect(parked.budget).toEqual({ maxLaunches: 1, launchesUsed: 1 });
      expect(environment.model.requests()).toHaveLength(1);
      const extension: WorkflowBudgetPreviewRequest = { runId: run.runId, journalVersion: parked.run.journalVersion, budget: { maxLaunches: 2 } };
      const enlarged = await fixture.client.post<WorkflowPreviewResponse>(base + '/runs/budget-preview', extension);
      expect(enlarged.requiresBypassConfirmation).toBe(true);
      expect(enlarged.previewDigest).not.toBe(preview.previewDigest);
      const accept: WorkflowExtendBudgetRequest = { ...extension, previewDigest: enlarged.previewDigest,
        confirmBypass: true, requestId: crypto.randomUUID() };
      const extend = (body: WorkflowExtendBudgetRequest) => fixture.client.post<WorkflowRunResponse>(base + '/runs/extend-budget', body);
      await rejectionOf(extend({ ...accept, confirmBypass: false }));
      expect(await rejectionOf(extend({ ...accept, budget: { maxLaunches: 3 } }))).toMatchObject({ status: 409 });
      expect((await extend(accept)).run.runId).toBe(run.runId);
      const settled = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(settled.result).toBe('Approved synthetic reply');
      expect(settled.trace[0].attempts).toMatchObject([{ number: 1, status: 'completed', chatId: expect.any(String) }]);
      expect((await post(launch)).run.runId).toBe(run.runId);
      expect((await extend(accept)).run.runId).toBe(run.runId);
      expect(settled.budget).toEqual({ maxLaunches: 2, launchesUsed: 2 });
      expect((await fixture.client.listChats()).sessions).toHaveLength(previous.length + 2);
      environment.model.assertSettled();
    }, {
      projectRoots: 'separate', serverEnvironment: environment.serverEnvironment,
      prepareControllerWorkspace: async dirs => {
        await seedCurrentWorkspace(dirs.workspace);
        await writeFile(join(dirs.workspace, 'project-settings.json'), JSON.stringify({
          executionDefaults: { global: { permissionMode: 'bypassPermissions', thinkingMode: 'none', agentSettingsById: {} }, byAgent: {} },
        }));
      },
    });
  } finally {
    environment.dispose();
  }
}, 90_000);

test('a literal Shell workflow runs on its selected executor with arguments as data', async () => {
  await withIntegrationFixture('workflow-shell', async fixture => {
    const source = bundle(`async def run(wf, inputs):
    return (await wf.run_shell_blocking(r"""printf '%s' "$GARCON_WORKFLOW_INPUT_JSON" > workflow-output.json""", name="print", data={"label": inputs["label"]}))["exit_code"]
workflow(name="Inspect data", inputs={"label": "text"}, run=run)`);
    const label = 'a $name; b "quoted"';
    const intent: WorkflowPreviewRequest = {
      source: await saveWorkflowSource(fixture.client, source), inputs: { label }, budget: { maxLaunches: 1 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
    };
    const preview = await fixture.client.post<WorkflowPreviewResponse>(base + '/preview', intent);
    expect(preview.actions[0].script).toContain('$GARCON_WORKFLOW_INPUT_JSON');
    const { run } = await fixture.client.post<WorkflowRunResponse>(base + '/runs', {
      ...intent, requestId: crypto.randomUUID(), previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
    });
    const settled = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
    expect(settled.run.status).toBe('completed');
    expect(settled.result).toBe(0);
    const attempt = settled.trace[0]?.attempts[0];
    if (!attempt?.chatId) throw new Error('The completed command has no confirmed chat');
    expect(await rejectionOf(fixture.client.deleteChat(attempt.chatId))).toMatchObject({
      status: 409, body: { errorCode: 'WORKFLOW_CHAT_IN_USE' },
    });
    const ownedChatIds = (await sidebarRun(fixture.client, run.runId)).ownedChatIds;
    expect(ownedChatIds).toEqual([attempt.chatId]);
    const deletion = { runId: run.runId, requestId: crypto.randomUUID(), expectedChildChatIds: ownedChatIds };
    await fixture.client.post(base + '/runs/delete', deletion);
    expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).not.toContain(attempt.chatId);
    expect((await fixture.client.get<WorkflowRunsResponse>(base + '/runs')).runs).toEqual([]);
    await fixture.client.post(base + '/runs/delete', deletion);
    expect((await fixture.client.listChats()).sessions).toEqual([]);
    expect(JSON.parse(await readFile(join(fixture.executionDirs.project, 'workflow-output.json'), 'utf8'))).toEqual({ label });
    if (fixture.executionDirs.project !== fixture.dirs.project) {
      expect(await Bun.file(join(fixture.dirs.project, 'workflow-output.json')).exists()).toBe(false);
    }
  }, { projectRoots: 'separate' });
}, 60_000);
