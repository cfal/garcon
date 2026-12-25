import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { JsonObject } from '../../../contract/json.js';
import type { ModelCatalogResponse } from '../../../contract/model-catalog.js';
import type {
  WorkflowAddOperationRequest, WorkflowDecideRequest, WorkflowDefinition, WorkflowPreviewRequest,
  WorkflowPreviewResponse, WorkflowRetryRequest, WorkflowRun, WorkflowRunCommand, WorkflowRunDetail,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest, WorkflowTraceOperation,
} from '../../../contract/workflow-types.js';
import { GarconApiError } from '../../support/garcon-client.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { disableExecutorScripts, saveWorkflowSource, waitForRunDetail } from '../../support/workflow-runs.js';

const base = '/api/v1/workflows';
const fixtureOptions = { projectRoots: 'separate', serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } } as const;
const QUIET_WINDOW_MS = 1_500;

class Operator {
  constructor(private readonly fixture: IntegrationFixture) {}

  post<T>(path: string, body: unknown): Promise<T> {
    return this.fixture.client.post<T>(base + path, body);
  }

  async publish(name: string, source: string): Promise<WorkflowDefinition> {
    return this.post<WorkflowDefinition>('/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name,
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
    });
  }

  intent(definition: WorkflowDefinition, inputs: JsonObject, maxLaunches: number, agentId = 'shell'): WorkflowPreviewRequest {
    return {
      source: { published: { definitionId: definition.definitionId, revision: definition.revision } },
      inputs, budget: { maxLaunches },
      target: { executorId: this.fixture.client.executorId, projectPath: this.fixture.executionDirs.project, agentId },
    };
  }

  async launch(definition: WorkflowDefinition, inputs: JsonObject, maxLaunches: number): Promise<WorkflowRun> {
    const intent = this.intent(definition, inputs, maxLaunches);
    const preview = await this.post<WorkflowPreviewResponse>('/preview', intent);
    expect(preview.bundleDigest).toBe(definition.bundleDigest);
    for (const action of preview.actions.filter(action => action.kind === 'shell')) {
      expect(action).toMatchObject({ executorId: intent.target.executorId, projectPath: intent.target.projectPath, maxActivations: maxLaunches });
    }
    const start: WorkflowStartRequest = { ...intent, requestId: crypto.randomUUID(),
      previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation };
    const { run } = await this.post<WorkflowRunResponse>('/runs', start);
    expect(run.bundleDigest).toBe(definition.bundleDigest);
    return run;
  }

  detail(runId: string, accept: (detail: WorkflowRunDetail) => boolean): Promise<WorkflowRunDetail> {
    return waitForRunDetail(this.fixture, runId, accept);
  }

  async runs(archived: boolean): Promise<WorkflowRun[]> {
    return (await this.fixture.client.get<WorkflowRunsResponse>(`${base}/runs${archived ? '?archived=true' : ''}`)).runs;
  }

  async effects(file: string): Promise<JsonObject[]> {
    const path = join(this.fixture.executionDirs.project, file);
    if (!await Bun.file(path).exists()) return [];
    return (await readFile(path, 'utf8')).split('\n').filter(Boolean).map(line => JSON.parse(line) as JsonObject);
  }

  async expectQuiet(runId: string, file: string): Promise<WorkflowRunDetail> {
    const before = await this.detail(runId, () => true);
    const recorded = await this.effects(file);
    const deadline = performance.now() + QUIET_WINDOW_MS;
    while (performance.now() < deadline) {
      await Bun.sleep(100);
      const now = await this.detail(runId, () => true);
      expect(attemptsOf(now)).toEqual(attemptsOf(before));
      expect(now.budget).toEqual(before.budget);
      expect(await this.effects(file)).toEqual(recorded);
    }
    return before;
  }
}

function attemptsOf(detail: WorkflowRunDetail) {
  return detail.trace.map(op => [op.id, op.status, op.attempts.map(a => [a.number, a.status, a.chatId])]);
}

function only(detail: WorkflowRunDetail, actionId: string): WorkflowTraceOperation[] {
  return detail.trace.filter(op => op.actionId === actionId);
}

async function refused(promise: Promise<unknown>, status?: number): Promise<GarconApiError> {
  const error = await rejectionOf(promise);
  expect(error).toBeInstanceOf(GarconApiError);
  const refusal = error as GarconApiError;
  if (status === undefined) {
    expect(refusal.status).toBeGreaterThanOrEqual(400);
    expect(refusal.status).toBeLessThan(500);
  } else {
    expect(refusal.status).toBe(status);
  }
  return refusal;
}

const command = (requestId: string, runId: string): WorkflowRunCommand => ({ requestId, runId });
const retainedLongOutput = `${'b'.repeat(63)}\n`.repeat(1024);

function longOutputCommand(channel: 'stdout' | 'stderr' = 'stdout'): string {
  const script = `i=0
while [ "$i" -lt 576 ]; do printf '${'a'.repeat(63)}\\n'; i=$((i + 1)); done
i=0
while [ "$i" -lt 1024 ]; do printf '${'b'.repeat(63)}\\n'; i=$((i + 1)); done`;
  return channel === 'stderr' ? `{\n${script}\n} >&2` : script;
}

const escapedOutputCommand = `i=0
while [ "$i" -lt 1600 ]; do printf '${'\\033'.repeat(63)}'; i=$((i + 1)); done`;
const retainedEscapedOutput = '\u001b'.repeat(32_767);

test('Only explicit Shell calls execute literal commands', async () => {
  await withIntegrationFixture('workflow-run-shell-action-kind', async fixture => {
    const operator = new Operator(fixture);
    const executorId = encodeURIComponent(fixture.client.executorId);
    const { catalog } = await fixture.client.get<ModelCatalogResponse>(`/api/v1/models?agent=shell&executorId=${executorId}`);
    expect(catalog.agents.find(agent => agent.id === 'shell')).toMatchObject({ defaultModel: 'sh' });

    const definition = await operator.publish('Inherited Shell', `async def run(wf, inputs):
    return (await wf.start_chat_blocking("Summarize the test case.", name="prompt"))["text"]
workflow(name="Inherited Shell", run=run)`);
    const intent = operator.intent(definition, {}, 1);
    const preview = await operator.post<WorkflowPreviewResponse>('/preview', intent);
    expect(preview.bundleDigest).toBe(definition.bundleDigest);
    expect(preview.diagnostics).toContainEqual(expect.objectContaining({
      severity: 'error', code: 'workflow-agent-command-mode',
    }));

    const start: WorkflowStartRequest = { ...intent, requestId: crypto.randomUUID(),
      previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation };
    const refusal = await refused(operator.post('/runs', start), 409);
    expect(refusal.body).toMatchObject({ errorCode: 'WORKFLOW_PREVIEW_CHANGED' });
    expect((await fixture.client.listChats()).sessions).toEqual([]);
    expect(await operator.runs(false)).toEqual([]);
    expect(await operator.runs(true)).toEqual([]);
    expect(await readdir(fixture.executionDirs.project)).toEqual([]);
    expect(await readdir(fixture.dirs.project)).toEqual([]);

    const declared = await operator.publish('Declared Shell', `async def run(wf, inputs):
    return (await wf.run_shell_blocking(r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> effects.log; printf recorded""", name="record", data={ "step": "declared" }))["output"]
workflow(name="Declared Shell", run=run)`);
    const run = await operator.launch(declared, {}, 1);
    const settled = await operator.detail(run.runId, detail => detail.run.status === 'completed');
    expect(settled.result).toBe('recorded');
    expect(settled.trace).toMatchObject([{ actionId: 'record', kind: 'shell', status: 'completed' }]);
    expect(settled.budget).toEqual({ maxLaunches: 1, launchesUsed: 1 });
    expect(await operator.effects('effects.log')).toEqual([{ step: 'declared' }]);
    expect((await fixture.client.listChats()).sessions).toHaveLength(1);
    expect((await operator.runs(false)).map(({ runId }) => runId)).toEqual([run.runId]);
  }, fixtureOptions);
}, 90_000);

test('command-mode chats refuse conversational workflow calls and fence Stop to the requested turn', async () => {
  await withIntegrationFixture('workflow-refuses-existing-command-mode', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const first = await client.startChat({
      chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
      permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: 'true',
    });
    expect((await client.waitForTurnTerminal(chatId, first.turnId)).type).toBe('agent-run-finished');
    await client.waitForProcessing(chatId, false);
    await disableExecutorScripts(fixture);
    const beforeMessages = await client.getMessages(chatId);
    const beforeQueue = await client.getExecutionControl(chatId);
    const beforeSchedules = await client.getScheduledPrompts();
    const operator = new Operator(fixture);
    const marker = 'unexpected-workflow-command';
    const prompt = `printf synthetic > ${marker}`;
    const launch = async (call: string) => {
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, {
          entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
          files: { 'main.py': `async def run(wf, inputs):
    return await wf.${call}
workflow(name="Existing target", inputs={"chat": "text", "prompt": "text"}, run=run)` },
        }),
        inputs: { chat: chatId, prompt }, budget: { maxLaunches: 1 },
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
      };
      const preview = await operator.post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.diagnostics.filter(item => item.severity === 'error')).toEqual([]);
      const { run } = await operator.post<WorkflowRunResponse>('/runs', {
        ...intent, requestId: crypto.randomUUID(), previewDigest: preview.previewDigest, confirmBypass: false,
      });
      return operator.detail(run.runId, detail => detail.run.status === 'completed' || detail.run.status === 'needs-attention');
    };

    for (const call of [
      'resume_chat(inputs["chat"], inputs["prompt"])',
      'resume_chat_blocking(inputs["chat"], inputs["prompt"], allow_steer=True)',
      'resume_chat_blocking(inputs["chat"], inputs["prompt"], check=False)',
      'schedule(inputs["chat"], {"after": "4h", "busy": "skip", "body": inputs["prompt"]})',
    ]) {
      const detail = await launch(call);
      expect(detail.run.status).toBe('needs-attention');
      expect(detail.trace).toMatchObject([{ status: 'failed', attempts: [{ status: 'failed' }] }]);
      expect(detail.trace[0]?.receipt).toBeUndefined();
      expect(detail.trace[0]?.turn).toBeUndefined();
      expect(detail.trace[0]?.attempts[0]?.reason).toContain(
        call.startsWith('schedule') ? 'not a literal command mode' : 'A conversational model is required',
      );
    }
    expect(await client.getMessages(chatId)).toEqual(beforeMessages);
    expect(await client.getExecutionControl(chatId)).toEqual(beforeQueue);
    expect(await client.getScheduledPrompts()).toEqual(beforeSchedules);
    expect(await Bun.file(join(fixture.executionDirs.project, marker)).exists()).toBe(false);

    const idle = await launch('stop_chat(inputs["chat"])');
    expect(idle.result).toEqual({ chat_id: chatId, outcome: 'already-idle' });

    const afterIndex = client.markEvents();
    const replacement = await client.runChat({
      chatId, model: 'sh', command: 'while [ ! -f release-turn ]; do sleep 0.05; done',
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    try {
      await client.waitForProcessing(chatId, true, { afterIndex });
      const stopped = await launch(`stop_chat(inputs["chat"], ${JSON.stringify(first.turnId)})`);
      expect(stopped.result).toEqual({ chat_id: chatId, turn_id: first.turnId, outcome: 'not-current' });
    } finally {
      await Bun.write(join(fixture.executionDirs.project, 'release-turn'), 'released');
    }
    const terminal = await client.waitForTurnTerminal(chatId, replacement.turnId, { afterIndex });
    expect(terminal.type).toBe('agent-run-finished');
    await client.waitForProcessing(chatId, false, { afterIndex });

    await client.patch('/api/v1/chats/model', { chatId, model: 'notes' });
    const afterCommand = await client.getMessages(chatId);
    const note = await launch('resume_chat(inputs["chat"], inputs["prompt"])');
    expect(note.run.status).toBe('needs-attention');
    expect(note.result).toBeUndefined();
    expect(await client.getMessages(chatId)).toEqual(afterCommand);
    expect(await Bun.file(join(fixture.executionDirs.project, marker)).exists()).toBe(false);
  }, fixtureOptions);
}, 90_000);

test('a successful Shell command with truncated output completes and the next step runs', async () => {
  await withIntegrationFixture('workflow-run-truncated-output', async fixture => {
    const operator = new Operator(fixture);
    for (const channel of ['stdout', 'stderr'] as const) {
      const definition = await operator.publish(`Truncated ${channel}`, `async def run(wf, inputs):
    first = await wf.run_shell_blocking(r"""${longOutputCommand(channel)}""", name="long_output")
    second = await wf.run_shell_blocking("printf second", name="second")
    return { "complete": first["complete"], "second": second["output"] }
workflow(name="Truncated ${channel}", run=run)`);
      const run = await operator.launch(definition, {}, 2);
      const settled = await operator.detail(run.runId, detail => detail.run.status === 'completed');
      expect(settled.result).toEqual({ complete: false, second: 'second' });
      const [first] = only(settled, 'long_output');
      expect(first).toMatchObject({
        status: 'completed',
        turn: { kind: 'shell', status: 'completed', exitCode: 0, complete: false },
        attempts: [{ number: 1, status: 'completed' }],
      });
      expect(first.turn?.kind === 'shell' ? first.turn.output : null)
        .toBe(channel === 'stdout' ? retainedLongOutput : '');
      expect(only(settled, 'second')).toMatchObject([
        { status: 'completed', turn: { kind: 'shell', status: 'completed', exitCode: 0, output: 'second', complete: true } },
      ]);
      expect(settled.budget).toEqual({ maxLaunches: 2, launchesUsed: 2 });
    }
  }, fixtureOptions);
}, 120_000);

test('a successful Shell command with output that is expensive to encode completes and replays', async () => {
  await withIntegrationFixture('workflow-run-escaped-output', async fixture => {
    const operator = new Operator(fixture);
    const definition = await operator.publish('Escaped output', `async def run(wf, inputs):
    first = await wf.run_shell_blocking(r"""${escapedOutputCommand}""", name="long_output")
    second = await wf.run_shell_blocking("printf second", name="second")
    return { "complete": first["complete"], "second": second["output"] }
workflow(name="Escaped output", run=run)`);
    const run = await operator.launch(definition, {}, 2);
    const settled = await operator.detail(run.runId, detail => detail.run.status === 'completed');
    expect(settled.result).toEqual({ complete: false, second: 'second' });
    const [first] = only(settled, 'long_output');
    expect(first).toMatchObject({
      status: 'completed',
      turn: { kind: 'shell', status: 'completed', exitCode: 0, complete: false },
      attempts: [{ number: 1, status: 'completed' }],
    });
    expect(first.turn?.kind === 'shell' ? first.turn.output : null).toBe(retainedEscapedOutput);

    await fixture.crashAndRestartGarcon();
    const replayed = await operator.detail(run.runId, detail => detail.run.status === 'completed');
    expect(replayed.result).toEqual(settled.result);
    expect(replayed.budget).toEqual(settled.budget);
    expect(attemptsOf(replayed)).toEqual(attemptsOf(settled));
    const [replayedFirst] = only(replayed, 'long_output');
    expect(replayedFirst?.turn).toEqual(first.turn);
    expect(only(replayed, 'second').map(op => op.turn)).toEqual(only(settled, 'second').map(op => op.turn));
  }, fixtureOptions);
}, 120_000);

test('an explicit retry repeats only a definitely failed Shell command and charges each attempt', async () => {
  await withIntegrationFixture('workflow-run-retry', async fixture => {
    const operator = new Operator(fixture);
    const definition = await operator.publish('Retry a command', `async def run(wf, inputs):
    return (await wf.run_shell_blocking(r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> attempts.log
if [ -e first-attempt ]; then printf recovered; else : > first-attempt
${longOutputCommand()}
exit 7
fi""", name="flaky", data={ "step": "flaky" }))["output"]
workflow(name="Retry a command", run=run)`);
    const run = await operator.launch(definition, {}, 2);
    const failed = await operator.detail(run.runId, d => d.trace[0]?.status === 'failed');
    expect(failed.run.status).toBe('needs-attention');
    expect(failed.trace).toHaveLength(1);
    const [operation] = failed.trace;
    expect(operation).toMatchObject({ actionId: 'flaky', kind: 'shell', attempts: [{ number: 1, status: 'failed' }] });
    expect(failed.budget).toEqual({ maxLaunches: 2, launchesUsed: 1 });
    expect(operation.turn).toMatchObject({ kind: 'shell', status: 'failed', exitCode: 7, complete: false });
    expect(operation.turn?.kind === 'shell' ? operation.turn.output : null).toBe(retainedLongOutput);
    expect(failed.result).toBeUndefined();
    expect(await operator.effects('attempts.log')).toEqual([{ step: 'flaky' }]);

    await operator.expectQuiet(run.runId, 'attempts.log');
    await fixture.crashAndRestartGarcon();
    const recovered = await operator.detail(run.runId, d => d.run.status === 'needs-attention');
    expect(attemptsOf(recovered)).toEqual(attemptsOf(failed));
    await operator.expectQuiet(run.runId, 'attempts.log');

    const retry = (requestId: string, attempt: number, operationId = operation.id) =>
      operator.post<WorkflowRunResponse>('/runs/retry',
        { ...command(requestId, run.runId), operationId, attempt } satisfies WorkflowRetryRequest);
    await refused(retry(crypto.randomUUID(), 2), 409);
    await refused(retry(crypto.randomUUID(), 1, `${operation.id}-missing`));
    expect(await operator.effects('attempts.log')).toHaveLength(1);

    const receipt = crypto.randomUUID();
    const [first, repeated] = await Promise.all([retry(receipt, 1), retry(receipt, 1)]);
    expect(first.run.runId).toBe(run.runId);
    expect(repeated.run.runId).toBe(run.runId);
    await refused(retry(crypto.randomUUID(), 1), 409);

    const settled = await operator.detail(run.runId, d => d.run.status === 'completed');
    expect(settled.result).toBe('recovered');
    expect(settled.trace).toHaveLength(1);
    expect(settled.trace[0]).toMatchObject({ id: operation.id, status: 'completed',
      turn: { kind: 'shell', exitCode: 0, output: 'recovered', complete: true } });
    const attempts = settled.trace[0].attempts;
    expect(attempts.map(({ number, status }) => ({ number, status })))
      .toEqual([{ number: 1, status: 'failed' }, { number: 2, status: 'completed' }]);
    expect(new Set(attempts.map(attempt => attempt.chatId)).size).toBe(2);
    const chats = new Set((await fixture.client.listChats()).sessions.map(session => session.id));
    for (const attempt of attempts) expect(chats.has(attempt.chatId!)).toBe(true);
    expect(settled.budget).toEqual({ maxLaunches: 2, launchesUsed: 2 });
    expect(await operator.effects('attempts.log')).toEqual([{ step: 'flaky' }, { step: 'flaky' }]);

    expect((await retry(receipt, 1)).run.runId).toBe(run.runId);
    await refused(retry(crypto.randomUUID(), 2), 409);
    expect(await operator.effects('attempts.log')).toHaveLength(2);
    expect((await operator.detail(run.runId, () => true)).budget.launchesUsed).toBe(2);
  }, fixtureOptions);
}, 120_000);

test('a run-only Shell operation follows one completed cause once, within the same active run', async () => {
  await withIntegrationFixture('workflow-run-add-operation', async fixture => {
    const operator = new Operator(fixture);
    const definition = await operator.publish('Run-only additions', `async def run(wf, inputs):
    first = await wf.run_shell_blocking(r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> effects.log; printf recorded""", name="record", data={ "label": inputs["label"] })
    await wf.ask("Finish?", choices = [ { "id": "finish" } ], name="gate", data={ "output": first["output"] })
    return first["output"]
workflow(name="Run-only additions", inputs={ "label": "text" }, run=run)`);
    const active = await operator.launch(definition, { label: 'active' }, 3);
    const other = await operator.launch(definition, { label: 'other' }, 3);
    const awaiting = (d: WorkflowRunDetail) => d.run.status === 'awaiting-decision' && d.pending.length === 1;
    const activeDetail = await operator.detail(active.runId, awaiting);
    const otherDetail = await operator.detail(other.runId, awaiting);
    const [cause] = only(activeDetail, 'record');
    const [otherCause] = only(otherDetail, 'record');
    expect(cause).toMatchObject({ status: 'completed', turn: { kind: 'shell', exitCode: 0, output: 'recorded', complete: true } });
    expect(otherCause.status).toBe('completed');
    const scripted = [{ label: 'active' }, { label: 'other' }];
    const effects = async () => (await operator.effects('effects.log'))
      .toSorted((a, b) => String(a.label).localeCompare(String(b.label)));
    expect(await effects()).toEqual(scripted);

    const add = (request: Partial<WorkflowAddOperationRequest>) => operator.post<WorkflowRunResponse>('/runs/operations', {
      requestId: crypto.randomUUID(), runId: active.runId, causeOperationId: cause.id, actionId: 'record',
      data: { label: 'added' }, ...request,
    } satisfies WorkflowAddOperationRequest);
    await refused(add({ causeOperationId: activeDetail.pending[0].operationId }), 409);
    await refused(add({ actionId: 'undeclared' }));
    await refused(add({ causeOperationId: otherCause.id }));
    expect((await operator.detail(active.runId, () => true)).trace).toHaveLength(activeDetail.trace.length);

    const receipt = crypto.randomUUID();
    const [first, repeated] = await Promise.all([add({ requestId: receipt }), add({ requestId: receipt })]);
    expect(first.run.runId).toBe(active.runId);
    expect(repeated.run.runId).toBe(active.runId);
    const extended = await operator.detail(active.runId, d => only(d, 'record').length === 2
      && only(d, 'record').every(op => op.status === 'completed'));
    const added = only(extended, 'record').find(op => op.id !== cause.id)!;
    expect(added).toMatchObject({ kind: 'shell', data: { label: 'added' },
      turn: { kind: 'shell', exitCode: 0, output: 'recorded', complete: true }, attempts: [{ number: 1, status: 'completed' }] });
    expect(added.causes).toContainEqual({ kind: 'completion', operationId: cause.id });
    expect(extended.run.status).toBe('awaiting-decision');
    expect(extended.budget).toEqual({ maxLaunches: 3, launchesUsed: 2 });
    expect((await add({ requestId: receipt })).run.runId).toBe(active.runId);
    expect(await effects()).toEqual([{ label: 'active' }, { label: 'added' }, { label: 'other' }]);

    const decide = (runId: string, operationId: string) => operator.post<WorkflowRunResponse>('/runs/decide',
      { ...command(crypto.randomUUID(), runId), operationId, choice: 'finish', fields: {} } satisfies WorkflowDecideRequest);
    await decide(other.runId, otherDetail.pending[0].operationId);
    const otherSettled = await operator.detail(other.runId, d => d.run.status === 'completed');
    await refused(add({ runId: other.runId, causeOperationId: otherCause.id }), 409);
    expect((await operator.detail(other.runId, () => true)).trace).toHaveLength(otherSettled.trace.length);
    expect(otherSettled.budget.launchesUsed).toBe(1);

    await decide(active.runId, activeDetail.pending[0].operationId);
    const settled = await operator.detail(active.runId, d => d.run.status === 'completed');
    expect(settled.result).toBe('recorded');
    expect(only(settled, 'record')).toHaveLength(2);
    expect(await effects()).toEqual([{ label: 'active' }, { label: 'added' }, { label: 'other' }]);
  }, fixtureOptions);
}, 120_000);

test('run detail pages account for UTF-8 bytes without skipping or duplicating operations', async () => {
  await withIntegrationFixture('workflow-run-detail-utf8', async fixture => {
    const operator = new Operator(fixture);
    const { agentId, provider } = fixture.directAgents.openAi;
    const definition = await operator.publish('UTF-8 run detail', `async def run(wf, inputs):
    if False:
        await wf.start_chat_blocking("Summarize the synthetic record.", name="annotate",
            model=create_model_spec(executor_id="${fixture.client.executorId}", agent_id=${JSON.stringify(agentId)},
                model=${JSON.stringify(provider.model)}, provider_id=${JSON.stringify(provider.providerId)},
                endpoint_id=${JSON.stringify(provider.endpointId)}))
    await wf.run_shell_blocking(r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> effects.log; printf recorded""", name="record", data={ "label": "initial" })
    await wf.ask("Finish?", choices = [ { "id": "finish" } ], name="gate")
workflow(name="UTF-8 run detail", run=run)`);
    const { runId } = await operator.launch(definition, {}, 1);
    const initial = await operator.detail(runId, d => d.run.status === 'awaiting-decision' && d.pending.length === 1);
    const [record] = only(initial, 'record');
    expect(record.status).toBe('completed');

    const additional = 36;
    const payload = '\u754c'.repeat(80_000);
    const modelRequests = fixture.fakeProviders.openAi.requests().length;
    const oversizedShell = await refused(operator.post('/runs/operations', {
      ...command(crypto.randomUUID(), runId), causeOperationId: record.id, actionId: 'record',
      data: { payload },
    } satisfies WorkflowAddOperationRequest), 409);
    expect(oversizedShell.body).toMatchObject({
      errorCode: 'WORKFLOW_LIMIT_REACHED',
      error: 'Shell input exceeds 16384 UTF-8 bytes of JSON.',
    });
    const afterRefusal = await fixture.client.get<WorkflowRunDetail>(`${base}/runs/detail?${new URLSearchParams({ runId })}`);
    expect(afterRefusal.run.journalVersion).toBe(initial.run.journalVersion);
    expect(afterRefusal.budget).toEqual(initial.budget);
    expect(afterRefusal.trace).toEqual(initial.trace);
    for (let index = 0; index < additional; index++) {
      const { run } = await operator.post<WorkflowRunResponse>('/runs/operations', {
        ...command(crypto.randomUUID(), runId), causeOperationId: record.id, actionId: 'annotate',
        data: { index, payload },
      } satisfies WorkflowAddOperationRequest);
      expect(run.runId).toBe(runId);
    }
    const { run: stopped } = await operator.post<WorkflowRunResponse>('/runs/stop', command(crypto.randomUUID(), runId));
    expect(stopped.status).toBe('stopped');

    const seen = new Set<string>();
    const trace: WorkflowTraceOperation[] = [];
    const expectedCount = initial.trace.length + additional;
    let cursor: string | undefined;
    let pages = 0;
    do {
      expect(++pages).toBeLessThanOrEqual(expectedCount);
      const query = new URLSearchParams({ runId });
      if (cursor !== undefined) query.set('cursor', cursor);
      const page = await fixture.client.get<WorkflowRunDetail>(`${base}/runs/detail?${query}`);
      expect(page.run).toMatchObject({ runId, status: 'stopped', journalVersion: stopped.journalVersion });
      expect(page.budget).toEqual({ maxLaunches: 1, launchesUsed: 1 });
      expect(page.trace.length).toBeGreaterThan(0);
      for (const operation of page.trace) {
        expect(seen.has(operation.id)).toBe(false);
        seen.add(operation.id);
        trace.push(operation);
      }
      cursor = page.nextCursor;
    } while (cursor !== undefined);

    expect(pages).toBeGreaterThan(1);
    expect(trace).toHaveLength(expectedCount);
    expect(trace.slice(0, initial.trace.length).map(op => op.id)).toEqual(initial.trace.map(op => op.id));
    for (const [index, operation] of trace.slice(initial.trace.length).entries()) {
      expect(operation).toMatchObject({ actionId: 'annotate', kind: 'agent', attempts: [] });
      expect(operation.data.index).toBe(index);
      expect(operation.data.payload === payload).toBe(true);
    }
    expect(await operator.effects('effects.log')).toEqual([{ label: 'initial' }]);
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(modelRequests);
  }, fixtureOptions);
}, 120_000);

test('Stop at a pending decision fences further work and Archive moves only that run out of the default list', async () => {
  await withIntegrationFixture('workflow-run-stop-archive', async fixture => {
    const operator = new Operator(fixture);
    const definition = await operator.publish('Stop at a decision', `async def run(wf, inputs):
    first = await wf.run_shell_blocking(r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> effects.log""", name="record", data={ "label": inputs["label"], "step": "before" })
    await wf.ask("Continue?", choices = [ { "id": "continue" } ], name="gate")
    await wf.run_shell_blocking(r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> effects.log""", name="record_after", data={ "label": inputs["label"], "step": "after" })
    return first["exit_code"]
workflow(name="Stop at a decision", inputs={ "label": "text" }, run=run)`);
    const stopped = await operator.launch(definition, { label: 'stopped' }, 2);
    const completed = await operator.launch(definition, { label: 'completed' }, 2);
    const awaiting = (d: WorkflowRunDetail) => d.run.status === 'awaiting-decision' && d.pending.length === 1;
    const parked = await operator.detail(stopped.runId, awaiting);
    const [decision] = parked.pending;
    const [cause] = only(parked, 'record');

    await refused(operator.post('/runs/archive', command(crypto.randomUUID(), stopped.runId)), 409);
    const stopReceipt = crypto.randomUUID();
    const stop = await operator.post<WorkflowRunResponse>('/runs/stop', command(stopReceipt, stopped.runId));
    expect(stop.run).toMatchObject({ runId: stopped.runId, status: 'stopped', archived: false });
    expect((await operator.post<WorkflowRunResponse>('/runs/stop', command(stopReceipt, stopped.runId))).run.status).toBe('stopped');
    expect((await operator.post<WorkflowRunResponse>('/runs/stop', command(crypto.randomUUID(), stopped.runId))).run.status).toBe('stopped');

    await refused(operator.post('/runs/decide', { ...command(crypto.randomUUID(), stopped.runId),
      operationId: decision.operationId, choice: 'continue', fields: {} } satisfies WorkflowDecideRequest), 409);
    await refused(operator.post('/runs/operations', { ...command(crypto.randomUUID(), stopped.runId),
      causeOperationId: cause.id, actionId: 'record', data: { label: 'stopped', step: 'added' } } satisfies WorkflowAddOperationRequest), 409);
    const fenced = await operator.expectQuiet(stopped.runId, 'effects.log');
    expect(fenced.run.status).toBe('stopped');
    expect(fenced.pending).toEqual([]);
    expect(fenced.trace.find(op => op.id === decision.operationId)?.status).toBe('stopped');
    expect(only(fenced, 'record')).toHaveLength(1);
    expect(fenced.budget.launchesUsed).toBe(1);
    expect(fenced.result).toBeUndefined();

    const control = await operator.detail(completed.runId, awaiting);
    await operator.post<WorkflowRunResponse>('/runs/decide', { ...command(crypto.randomUUID(), completed.runId),
      operationId: control.pending[0].operationId, choice: 'continue', fields: {} } satisfies WorkflowDecideRequest);
    const finished = await operator.detail(completed.runId, d => d.run.status === 'completed');
    expect(finished.result).toBe(0);
    expect(finished.budget.launchesUsed).toBe(2);
    const effects = await operator.effects('effects.log');
    expect(effects.filter(effect => effect.label === 'stopped')).toEqual([{ label: 'stopped', step: 'before' }]);
    expect(effects.filter(effect => effect.label === 'completed'))
      .toEqual([{ label: 'completed', step: 'before' }, { label: 'completed', step: 'after' }]);

    const ids = (runs: WorkflowRun[]) => runs.map(run => run.runId).sort();
    expect(ids(await operator.runs(false))).toEqual([stopped.runId, completed.runId].sort());
    expect(await operator.runs(true)).toEqual([]);
    const archiveReceipt = crypto.randomUUID();
    const archived = await operator.post<WorkflowRunResponse>('/runs/archive', command(archiveReceipt, stopped.runId));
    expect(archived.run).toMatchObject({ runId: stopped.runId, status: 'stopped', archived: true });
    expect((await operator.post<WorkflowRunResponse>('/runs/archive', command(archiveReceipt, stopped.runId))).run.archived).toBe(true);
    await refused(operator.post('/runs/archive', command(crypto.randomUUID(), stopped.runId)), 409);
    await refused(operator.post('/runs/stop', command(crypto.randomUUID(), stopped.runId)), 409);

    expect(ids(await operator.runs(false))).toEqual([completed.runId]);
    const archivedRuns = await operator.runs(true);
    expect(archivedRuns).toHaveLength(1);
    expect(archivedRuns[0]).toMatchObject({ runId: stopped.runId, status: 'stopped', archived: true });
    const retained = await operator.detail(stopped.runId, () => true);
    expect(retained.run.archived).toBe(true);
    expect(attemptsOf(retained)).toEqual(attemptsOf(fenced));
    expect(await operator.effects('effects.log')).toEqual(effects);
  }, fixtureOptions);
}, 120_000);

test('an unchecked failed Shell read preserves the accepted turn and its exit evidence', async () => {
  await withIntegrationFixture('workflow-unchecked-shell', async fixture => {
    const operator = new Operator(fixture);
    const definition = await operator.publish('Inspect failure', `async def run(wf, inputs):
    receipt = await wf.start_chat("printf failed; exit 7", agent_id="shell")
    return await wf.get_turn(receipt, check=False)
workflow(name="Inspect failure", run=run)`);
    const run = await operator.launch(definition, {}, 1);
    const done = await operator.detail(run.runId, d => d.run.status === 'completed');
    const receipt = done.trace[0]?.receipt;
    expect(receipt).toMatchObject({ kind: 'shell', delivery: 'started', receiptId: expect.any(String) });
    expect(done.result).toMatchObject({
      kind: 'shell', delivery: 'started', chat_id: receipt?.chatId, turn_id: receipt?.turnId,
      status: 'failed', exit_code: 7, output: 'failed', complete: true,
    });
    expect(done.budget.launchesUsed).toBe(1);
    expect(done.trace).toHaveLength(2);
    expect(done.trace[1]).toMatchObject({
      kind: 'get_turn', status: 'completed', data: { receipt, check: false },
      turn: { kind: 'shell', status: 'failed', exitCode: 7, output: 'failed', complete: true },
    });
  }, fixtureOptions);
}, 60_000);

test('unchecked blocking Shell failure cannot be retried while Python awaits a decision', async () => {
  await withIntegrationFixture('workflow-unchecked-blocking-shell', async fixture => {
    const operator = new Operator(fixture);
    const definition = await operator.publish('Handle failure', `async def run(wf, inputs):
    result = await wf.run_shell_blocking("printf failed; exit 7", name="probe", check=False)
    await wf.ask("Finish?", name="gate", choices=[{"id":"finish"}], data={"exit": result["exit_code"]})
    return result
workflow(name="Handle failure", run=run)`);
    const run = await operator.launch(definition, {}, 2);
    const waiting = await operator.detail(run.runId, d => d.run.status === 'awaiting-decision' && d.pending.length === 1);
    const [probe] = only(waiting, 'probe');
    expect(probe).toMatchObject({
      kind: 'shell', status: 'completed', attempts: [{ number: 1, status: 'completed' }],
      receipt: { kind: 'shell', delivery: 'started', chatId: expect.any(String), turnId: expect.any(String) },
      turn: { kind: 'shell', status: 'failed', exitCode: 7, output: 'failed', complete: true },
    });
    expect(probe.attempts[0].canRetry).toBeFalsy();
    expect(waiting.budget).toEqual({ maxLaunches: 2, launchesUsed: 1 });
    await refused(operator.post('/runs/retry', {
      ...command(crypto.randomUUID(), run.runId), operationId: probe.id, attempt: 1,
    } satisfies WorkflowRetryRequest), 409);
    const after = await operator.detail(run.runId, () => true);
    expect(after.pending).toEqual(waiting.pending);
    expect(attemptsOf(after)).toEqual(attemptsOf(waiting));
    await operator.post('/runs/decide', {
      ...command(crypto.randomUUID(), run.runId), operationId: waiting.pending[0].operationId, choice: 'finish', fields: {},
    } satisfies WorkflowDecideRequest);
    const done = await operator.detail(run.runId, d => d.run.status === 'completed');
    if (!probe.receipt) throw new Error('Expected an accepted Shell turn');
    expect(done.result).toEqual({
      kind: 'shell', delivery: 'started', chat_id: probe.receipt.chatId, turn_id: probe.receipt.turnId,
      status: 'failed', error: expect.any(String), exit_code: 7, output: 'failed', complete: true,
    });
    expect(done.budget).toEqual(waiting.budget);
    expect(only(done, 'probe')).toHaveLength(1);
  }, fixtureOptions);
}, 60_000);
