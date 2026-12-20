import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type {
  WorkflowItemRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunDetail, WorkflowRunResponse,
  WorkflowTraceOperation,
} from '../../../contract/workflow-types.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { TicketActivity, TicketPage, TicketSequencePage } from '../../../contract/tickets.js';
import { withTimeout } from '../../support/deferred.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { resultFromModelInput } from '../../support/garcon-script.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { disableExecutorScripts, saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail, workspaceControllerActions } from '../../support/workflow-runs.js';

const source = `research = agent(name="research",prompt="Return findings.",signals={"finding": {"claim": "text"}})
review = user_decision(name="check",prompt="Check finding.",choices=[{"id": "ok"}])
async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.ask(review, item["data"]))["choice"]
    return await wf.each(research, "finding", {}, {"verify": check, "audit": check})
workflow(name="Two subscribers", run=run)`;

function signalCause(op: WorkflowTraceOperation) {
  const cause = op.causes.find(c => c.kind === 'signal');
  if (!cause) throw new Error('A subscriber has no signal cause');
  return cause;
}

test('a managed producer delivers each distinct live signal to both subscribers', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const emit = (key: string, claim: string) =>
    `emit_signal("finding", "${key}", ${JSON.stringify({claim})})`;
  const seven = emit('F-7', 'first');
  const nine = emit('F-9', 'second');
  env.model.scriptTurn([claudeText(['Completed.', '<garcon-script>', seven, seven, nine, '</garcon-script>'].join('\n'))]);
  try {
    await withIntegrationFixture('workflow-live-fan-out', async fixture => {
      await disableExecutorScripts(fixture);
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const entry = 'main.py';
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: source } }), inputs: {}, budget: { maxLaunches: 1 },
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

test('a trusted workflow reads and sends once with executor Script rules set to Off', async () => {
  await withIntegrationFixture('workflow-trusted-send', async fixture => {
    await disableExecutorScripts(fixture);
    const chatId = fixture.newChatId();
    const initial = 'Prepare the synthetic target.';
    const seeded = fixture.fakeProviders.openAi.holdNext({ lastUserText: initial });
    const started = await fixture.client.startDirectChat({
      chatId, content: initial, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
    });
    await seeded.received;
    seeded.releaseText('Synthetic target ready.');
    expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');

    const data = `proceed = user_decision(name="proceed", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    window = await wf.read_chat(inputs["recipient"], {"limit": 2})
    delivery = await wf.send_message(inputs["recipient"], "Synthetic workflow delivery.")
    await wf.ask(proceed, {})
    return {"chat_id": window["chat_id"], "status": delivery["recipients"][0]["status"]}
workflow(name="Read and send", inputs={"recipient": "text"}, run=run)`;
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
    const intent: WorkflowPreviewRequest = {
      source: await saveWorkflowSource(fixture.client, {
        entry: 'main.py', files: { 'main.py': data }, semanticsVersion: WORKFLOW_SEMANTICS,
      }), inputs: { recipient: chatId }, budget: { maxLaunches: 1 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
    };
    const preview = await post<WorkflowPreviewResponse>('/preview', intent);
    expect(preview.controllerActions).toEqual(workspaceControllerActions);
    const delivery = fixture.fakeProviders.openAi.holdNext({
      matchesLastUserText: text => /Workflow run [0-9]{16}:\s+Synthetic workflow delivery\./u.test(text),
    });
    try {
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: false, requestId: crypto.randomUUID(),
      });
      const awaiting = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1);
      const sent = await withTimeout(delivery.received, 20_000, () => 'No run-attributed workflow delivery reached the synthetic model.');
      const attributed = `Workflow run ${run.runId}:`;
      expect(sent.lastUserText).toContain(attributed);
      delivery.releaseText('Synthetic workflow delivery received.');
      await post('/runs/decide', {
        runId: run.runId, operationId: awaiting.pending[0].operationId, requestId: crypto.randomUUID(), choice: 'yes', fields: {},
      });
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(done.result).toEqual({ chat_id: chatId, status: 'queued' });
      expect(done.budget.launchesUsed).toBe(0);
      await post('/runs/delete', {
        runId: run.runId, requestId: crypto.randomUUID(), deleteChildChats: true, expectedChildChatIds: [],
      });
      expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toContain(chatId);
      const history = await fixture.client.getMessages(chatId);
      expect(messagesOfType(history.messages, 'transcript-notice')).toContainEqual(expect.objectContaining({
        title: `Message from workflow ${run.runId}`, content: 'Synthetic workflow delivery.',
      }));
      expect(fixture.fakeProviders.openAi.requests().filter(r => r.lastUserText.includes(attributed))).toHaveLength(1);
    } finally {
      delivery.releaseText('Synthetic workflow delivery received.');
    }
  });
}, 75_000);

test('a trusted workflow retains one attributed ticket write and replays its read after restart', async () => {
  await withIntegrationFixture('workflow-trusted-ticket', async fixture => {
    await disableExecutorScripts(fixture);
    const data = `proceed = user_decision(name="proceed", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    saved = await wf.tickets.create({"title": "Synthetic workflow ticket", "project": "sample"})
    original = await wf.tickets.read({"ticket_id": saved["ticket_id"]})
    await wf.ask(proceed, {})
    return {"ticket_id": saved["ticket_id"], "original_title": original["ticket"]["title"], "revision": saved["revision"]}
workflow(name="Record sample ticket", run=run)`;
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
    const intent: WorkflowPreviewRequest = {
      source: await saveWorkflowSource(fixture.client, singleFileWorkflowBundle(data)),
      inputs: {}, budget: { maxLaunches: 1 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
    };
    const run = await startWorkflowWithoutBypass(fixture.client, intent);
    const paused = await waitForRunDetail(fixture, run.runId, detail => detail.pending.length === 1);
    const created = await fixture.client.get<TicketPage>('/api/v1/tickets?project=sample');
    expect(created.items).toHaveLength(1);
    const ticket = created.items[0];
    const ticketId = encodeURIComponent(ticket.id);
    const history = await fixture.client.get<TicketSequencePage<TicketActivity>>(`/api/v1/tickets/history?ticketId=${ticketId}`);
    expect(history.items[0]?.actor).toMatchObject({ kind: 'user', workflowRunId: run.runId });
    await fixture.client.post('/api/v1/tickets/mutate', {
      requestId: crypto.randomUUID(), expectedStoreId: created.storeId,
      payload: { action: 'update', ticketId: ticket.id, expectedRevision: ticket.revision, patch: { title: 'Changed later' } },
    });
    await fixture.restartGarcon();
    await post('/runs/decide', {
      runId: run.runId, operationId: paused.pending[0].operationId, requestId: crypto.randomUUID(), choice: 'yes', fields: {},
    });
    const done = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
    expect(done.result).toEqual({ ticket_id: ticket.id, original_title: 'Synthetic workflow ticket', revision: ticket.revision });
    expect(done.budget.launchesUsed).toBe(0);
    expect((await fixture.client.get<TicketPage>('/api/v1/tickets?project=sample')).items.map(item => item.title))
      .toEqual(['Changed later']);
  });
}, 75_000);

test('a trusted workflow charges for one saved prompt and replays its original receipt after restart', async () => {
  await withIntegrationFixture('workflow-trusted-prompt', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const content = 'Prepare the synthetic schedule target.';
    const seeded = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
    const started = await client.startDirectChat({ chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi });
    await withTimeout(seeded.received, 20_000, () => 'The schedule destination never reached the synthetic model.');
    seeded.releaseText('Synthetic schedule target ready.');
    expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
    await disableExecutorScripts(fixture);

    const data = `proceed = user_decision(name="proceed", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    saved = await wf.schedule(inputs["recipient"], {"after": "4h", "busy": "skip", "body": "Read the synthetic update."})
    await wf.ask(proceed, {})
    return saved
workflow(name="Schedule sample", inputs={"recipient": "text"}, run=run)`;
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
    const intent: WorkflowPreviewRequest = {
      source: await saveWorkflowSource(fixture.client, singleFileWorkflowBundle(data)),
      inputs: { recipient: chatId }, budget: { maxLaunches: 1 },
      target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
    };
    const run = await startWorkflowWithoutBypass(client, intent);
    const paused = await waitForRunDetail(fixture, run.runId, detail => detail.pending.length === 1 || detail.run.status === 'needs-attention');
    expect(paused.budget.launchesUsed).toBe(1);
    const operation = paused.trace.find(item => item.actionId === 'workspace:schedule');
    expect(operation?.status).toBe('completed');
    expect(operation?.attempts).toHaveLength(1);
    expect(operation?.attempts[0]?.chatId).toBeUndefined();
    const schedules = await client.getScheduledPrompts();
    expect(schedules.prompts).toHaveLength(1);
    const saved = schedules.prompts[0];
    expect(saved).toMatchObject({
      enabled: true,
      schedule: { type: 'once', nextRunAt: expect.any(String) },
      target: { type: 'existing-chat', chatId, busyBehavior: 'skip' },
    });

    await fixture.restartGarcon();
    await post('/runs/decide', {
      runId: run.runId, operationId: paused.pending[0].operationId, requestId: crypto.randomUUID(), choice: 'yes', fields: {},
    });
    const done = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
    expect(done.result).toEqual({ schedule_id: saved.id, next_run_at: saved.schedule.nextRunAt, busy: 'skip' });
    expect(done.budget.launchesUsed).toBe(1);
    expect((await fixture.client.getScheduledPrompts()).prompts).toEqual([saved]);
    expect(fixture.fakeProviders.openAi.requests().filter(r => r.lastUserText.includes('Read the synthetic update.')))
      .toHaveLength(0);
  });
}, 75_000);

test.each(['executor', 'off'] as const)('an admission-only child resolves %s permissions before model completion with run defaults off', async mode => {
  const env = await startScriptedClaudeTestEnvironment();
  const held = env.model.scriptHeldTurn([claudeText('<garcon-script>return chat_id()</garcon-script>')]);
  if (mode === 'executor') env.model.scriptTurn([claudeText('Synthetic child completed.')]);
  try {
    await withIntegrationFixture(`workflow-native-admission-${mode}`, async fixture => {
      const override = mode === 'executor' ? 'script_permissions={"mode": "executor"}, ' : '';
      const data = `child = agent(name="child", model="haiku", permission_mode="default", ${override}prompt="Complete the synthetic child.")
async def run(wf, inputs):
    admitted = await wf.start_chat(child, {})
    return {"chat_id": admitted["chat_id"], "turn_id": admitted["turn_id"]}
workflow(name="Admission only", run=run)`;
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, {
          runDefaults: { permissionMode: 'bypassPermissions', scriptPermissions: { mode: 'off' } },
          entry: 'main.py', files: { 'main.py': data }, semanticsVersion: WORKFLOW_SEMANTICS,
        }), inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.requiresBypassConfirmation).toBe(false);
      expect(preview.actions).toMatchObject([{ actionId: 'child', permissionMode: 'default', scriptPermissions: { mode } }]);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      const operation = done.trace[0];
      expect(operation?.kind).toBe('start-agent');
      expect(operation?.status).toBe('completed');
      const receipt = done.result as { chat_id: string; turn_id: string };
      const linkedChatId = operation?.attempts[0]?.chatId;
      if (!linkedChatId) throw new Error('Missing confirmed child chat');
      expect(receipt.chat_id).toBe(linkedChatId);
      expect(receipt.turn_id).toEqual(expect.any(String));
      expect(done.budget.launchesUsed).toBe(1);
      const request = await withTimeout(held.requested, 20_000, () => 'The admitted child never reached the synthetic model.');
      const input = JSON.stringify(request.body);
      expect(input).toContain('Complete the synthetic child.');
      const child = (await fixture.client.listChats()).sessions.find(chat => chat.id === receipt.chat_id);
      expect(child).toBeDefined();
      expect(child).not.toHaveProperty('scriptPermissions');
      const cursor = fixture.client.markEvents();
      held.release();
      expect((await fixture.client.waitForTurnTerminal(receipt.chat_id, receipt.turn_id)).type).toBe('agent-run-finished');
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === receipt.chat_id
          && event.messages.some(({ message }) => mode === 'executor'
            ? message.type === 'assistant-message' && message.content === 'Synthetic child completed.'
            : message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null),
        'admitted child Script outcome', { afterIndex: cursor },
      );
      const { messages } = await fixture.client.getMessages(receipt.chat_id);
      const uses = messagesOfType(messages, 'garcon-script-tool-use');
      expect(uses).toMatchObject([{ source: { code: 'return chat_id()' } }]);
      const results = messagesOfType(messages, 'tool-result').filter(message => message.toolId === uses[0].toolId);
      expect(results).toHaveLength(1);
      const result = parseGarconScriptResultContent(results[0].content);
      const requests = env.model.requests();
      if (mode === 'executor') {
        expect(result).toMatchObject({ status: 'ok', returnKind: 'value', effectCount: 0 });
        expect(requests).toHaveLength(2);
        expect(resultFromModelInput(claudeModelInputText(requests[1]))).toMatchObject({
          requestViewId: result?.requestViewId, requestOrdinal: result?.requestOrdinal,
          status: 'ok', value: receipt.chat_id, effects: [],
        });
      } else {
        expect(result).toMatchObject({
          status: 'error', code: 'PERMISSION_DENIED', denialCause: 'rule', returnKind: 'silent', effectCount: 0,
        });
        expect(requests).toHaveLength(1);
      }
      env.model.assertSettled();
    }, { serverEnvironment: env.serverEnvironment });
  } finally {
    held.release();
    env.dispose();
  }
}, 75_000);

const singleSubscriberSource = `research = agent(name = "research", prompt = "Return findings.", signals = { "finding": { "claim": "text" } })
review = user_decision(name = "check", prompt = "Check finding.", choices = [{"id": "ok"}])
async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.ask(review, item["data"]))["choice"]
    checks = await wf.each_signal(research, "finding", {}, check)
    return {"run_id": wf.run_id, "checks": checks}
workflow(name="Single subscriber", run=run)`;

test.each([
  { label: 'commits both emissions before settlement', valid: true, second: '{"claim": "second"}' },
  { label: 'rejects the whole block when the second item breaks the schema', valid: false, second: '{"claim": 42}' },
])('a final emit-only block $label without a follow-up turn', async ({ valid, second }) => {
  const env = await startScriptedClaudeTestEnvironment();
  const block = [
    'Completed.',
    '<garcon-script>',
    'emit_signal("finding", "F-1", {"claim": "first"})',
    `emit_signal("finding", "F-2", ${second})`,
    '</garcon-script>',
  ].join('\n');
  env.model.scriptTurn([claudeText(block)]);
  try {
    await withIntegrationFixture('workflow-final-block', async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, {
          entry: 'main.py', files: { 'main.py': singleSubscriberSource }, semanticsVersion: WORKFLOW_SEMANTICS,
        }),
        inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      await disableExecutorScripts(fixture);
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation, requestId: crypto.randomUUID(),
      });
      const detail = await waitForRunDetail(fixture, run.runId, d =>
        d.trace.some(op => op.actionId === 'research' && op.status === (valid ? 'completed' : 'failed'))
        && (!valid || d.pending.length === 2));
      if (valid) {
        const research = detail.trace.find(op => op.actionId === 'research');
        const chatId = research?.attempts[0]?.chatId;
        if (!chatId) throw new Error('Missing confirmed producer chat ID');
        expect(research?.result).toMatchObject({ chat_id: chatId });
        expect(detail.trace.filter(op => op.actionId === 'check').map(signalCause).map(c => c.itemKey)).toEqual(['F-1', 'F-2']);
        for (const decision of detail.pending.toReversed()) {
          await post('/runs/decide', {
            runId: run.runId, operationId: decision.operationId, requestId: crypto.randomUUID(), choice: 'ok', fields: {},
          });
        }
        const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
        expect(done.result).toEqual({ run_id: run.runId, checks: [{ key: 'F-1', value: 'ok' }, { key: 'F-2', value: 'ok' }] });
      } else {
        expect(detail.pending).toEqual([]);
        expect(detail.trace).toHaveLength(1);
      }
      expect(detail.budget.launchesUsed).toBe(1);
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, {
      projectRoots: 'separate',
      serverEnvironment: env.serverEnvironment,
    });
  } finally {
    env.dispose();
  }
}, 75_000);

test.each([17, 64, 65])('a producer applies the live block bound to %i emissions atomically', async count => {
  const env = await startScriptedClaudeTestEnvironment();
  env.model.scriptTurn([claudeText([
    'Completed.', '<garcon-script>',
    ...Array.from({ length: count }, (_, i) => `emit_signal("finding", "F-${i + 1}", {"claim": "sample-${i + 1}"})`),
    '</garcon-script>',
  ].join('\n'))]);
  try {
    await withIntegrationFixture(`workflow-signal-bound-${count}`, async fixture => {
      const { client } = fixture;
      await disableExecutorScripts(fixture);
      const data = `research = agent(name="research", prompt="Return findings.", signals={"finding": {"claim": "text"}})
async def run(wf, inputs):
    return {"findings": await wf.collect_signals(research, "finding", {})}
workflow(name="Bounded findings", run=run)`;
      const post = <T>(path: string, body: unknown) => client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, {
          entry: 'main.py', files: { 'main.py': data }, semanticsVersion: WORKFLOW_SEMANTICS,
        }), inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const detail = await waitForRunDetail(fixture, run.runId, d =>
        d.run.status === 'completed' || d.run.status === 'needs-attention');
      expect(detail.trace).toHaveLength(1);
      expect(detail.budget.launchesUsed).toBe(1);
      if (count <= 64) {
        expect(detail.run.status).toBe('completed');
        expect(detail.result).toEqual({ findings: Array.from({ length: count }, (_, i) => ({
          key: `F-${i + 1}`, data: { claim: `sample-${i + 1}` },
        })) });
      } else {
        expect(detail.run.status).toBe('needs-attention');
        expect(detail.trace[0]?.status).toBe('failed');
        expect(detail.result).toBeUndefined();
      }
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
  const emitted = '<garcon-script>emit_signal("finding", "F-7", {"claim": "live"})</garcon-script>';
  const held = env.model.scriptHeldTurn([claudeText(['Completed.', emitted].join('\n'))]);
  try {
    await withIntegrationFixture('workflow-manual-intake', async fixture => {
      await disableExecutorScripts(fixture);
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const entry = 'main.py';
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: source } }), inputs: {}, budget: { maxLaunches: 1 },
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
