import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type {
  SidebarAttemptLink, WorkflowItemRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunDetail, WorkflowRunResponse,
  WorkflowTraceOperation,
} from '../../../contract/workflow-types.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { TicketActivity, TicketPage, TicketSequencePage } from '../../../contract/tickets.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { resultFromModelInput } from '../../support/garcon-script.js';
import { claudeModelInputText, claudeText, claudeToolUse, type RecordedClaudeModelRequest } from '../../support/fake-claude-model.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';
import { disableExecutorScripts, saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail, workspaceControllerActions } from '../../support/workflow-runs.js';

const source = `async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.ask("Check finding.", choices=[{"id": "ok"}], name="check", data=item["data"]))["choice"]
    return await wf.each("Return findings.", name="research", signal="finding", schema={"claim": "text"}, subscribers={"verify": check, "audit": check})
workflow(name="Two subscribers", run=run)`;

function signalCause(op: WorkflowTraceOperation) {
  const cause = op.causes.find(c => c.kind === 'signal');
  if (!cause) throw new Error('A subscriber has no signal cause');
  return cause;
}

async function readWorkflowTrace(fixture: IntegrationFixture, runId: string, firstPage?: WorkflowRunDetail) {
  const first = firstPage ?? await fixture.client.get<WorkflowRunDetail>(
    `/api/v1/workflows/runs/detail?${new URLSearchParams({ runId })}`,
  );
  const trace = [...first.trace];
  let cursor = first.nextCursor;
  while (cursor !== undefined) {
    const page = await fixture.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?${new URLSearchParams({ runId, cursor })}`,
    );
    trace.push(...page.trace);
    cursor = page.nextCursor;
  }
  return trace;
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

test('a 60-signal burst reaches all three subscribers exactly once', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  env.model.scriptTurn([claudeText([
    'Completed.', '<garcon-script>',
    ...Array.from({ length: 60 }, (_, index) =>
      `emit_signal("finding", "F-${index}", ${JSON.stringify({ claim: `sample-${index}` })})`),
    '</garcon-script>',
  ].join('\n'))]);
  try {
    await withIntegrationFixture('workflow-signal-burst', async fixture => {
      await disableExecutorScripts(fixture);
      const data = `async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.ask("Check finding.", choices=[{"id": "ok"}], name="check", data=item["data"]))["choice"]
    return await wf.each("Return findings.", name="research", signal="finding", schema={"claim": "text"}, subscribers={"audit": check, "review": check, "verify": check})
workflow(name="Signal burst", run=run)`;
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, singleFileWorkflowBundle(data)),
        inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const burst = await waitForRunDetail(fixture, run.runId, detail =>
        (detail.run.status === 'awaiting-decision' && detail.pending.length === 100 && detail.pendingTruncated === true)
        || detail.run.status === 'needs-attention');
      expect(burst.run.status).toBe('awaiting-decision');
      const burstTrace = await readWorkflowTrace(fixture, run.runId, burst);
      expect(burstTrace).toHaveLength(181);
      const children = burstTrace.filter(op => op.actionId === 'check');
      expect(children).toHaveLength(180);
      expect(new Set(children.map(op => op.id)).size).toBe(180);
      expect(new Set(children.map(op => signalCause(op).occurrenceId)).size).toBe(60);
      for (let index = 0; index < 60; index += 1) {
        expect(children.filter(op => signalCause(op).itemKey === `F-${index}`)).toHaveLength(3);
      }
      expect(children.every(op => op.status === 'pending')).toBe(true);
      for (const operation of children.toReversed()) {
        await post('/runs/decide', {
          runId: run.runId, operationId: operation.id, requestId: crypto.randomUUID(), choice: 'ok', fields: {},
        });
      }
      const done = await waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed');
      const items = Array.from({ length: 60 }, (_, index) => ({ key: `F-${index}`, value: 'ok' }));
      expect(done.result).toEqual({ audit: items, review: items, verify: items });
      expect(await readWorkflowTrace(fixture, run.runId, done)).toHaveLength(181);
      expect(done.budget.launchesUsed).toBe(1);
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 120_000);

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
    const placementOf = async () => {
      const session = (await fixture.client.listChats()).sessions.find(item => item.id === chatId);
      if (!session) throw new Error('Missing contacted chat');
      return { parentChatId: session.parentChatId, lineage: session.lineage, orderGroup: session.orderGroup };
    };
    const placement = await placementOf();
    expect(placement).toMatchObject({ parentChatId: null, lineage: null, orderGroup: 'normal' });

    const data = `async def run(wf, inputs):
    listing = await wf.list_chats(limit=10)
    window = await wf.read_chat(inputs["recipient"], limit=1)
    delivery = await wf.resume_chat(inputs["recipient"], "Synthetic workflow delivery.")
    await wf.ask("Continue?", choices=[{"id": "yes"}], name="proceed")
    return {"listed": listing["items"][0]["chat_id"], "complete": listing["total"] == len(listing["items"]),
            "chat_id": window["chat_id"], "count": len(window["messages"]), "status": delivery["delivery"]}
workflow(name="Read and send", inputs={"recipient": "text"}, run=run)`;
    const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
    const intent: WorkflowPreviewRequest = {
      source: await saveWorkflowSource(fixture.client, {
        entry: 'main.py', files: { 'main.py': data }, semanticsVersion: WORKFLOW_SEMANTICS,
      }), inputs: { recipient: chatId }, budget: { maxLaunches: 1 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
    };
    const preview = await post<WorkflowPreviewResponse>('/preview', intent);
    expect(preview.controllerActions).toEqual({
      ...workspaceControllerActions, used: ['listChats', 'readChat', 'resumeAgent'],
    });
    const delivery = fixture.fakeProviders.openAi.holdNext({
      lastUserText: 'Synthetic workflow delivery.',
    });
    try {
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: false, requestId: crypto.randomUUID(),
      });
      const contactOf = async () => {
        const { workflowRuns } = await fixture.client.listChats();
        const entry = workflowRuns.find(item => item.runId === run.runId);
        if (!entry) throw new Error('Missing contacting run in the chat list');
        return { entry, links: workflowRuns.flatMap(item => item.links).filter(link => link.chatId === chatId) };
      };
      const unowned = { childChatIds: [], ownedChatIds: [], linksTruncated: false };
      const awaiting = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1);
      const sent = await withTimeout(delivery.received, 20_000, () => 'No run-attributed workflow delivery reached the synthetic model.');
      expect(sent.lastUserText).toBe('Synthetic workflow delivery.');
      const resume = awaiting.trace.find(op => op.kind === 'resume_agent');
      const receipt = resume?.receipt;
      const attempt = resume?.attempts[0];
      expect(receipt).toMatchObject({ kind: 'chat', delivery: 'started', chatId });
      if (!resume || !receipt || !attempt) throw new Error('Missing confirmed workflow resume');
      const settledLink = { operationId: resume.id, attempt: attempt.number, chatId, attemptCount: 1 } satisfies SidebarAttemptLink;
      const activeLink = { ...settledLink, active: true };
      const held = await contactOf();
      expect(held.links).toEqual([activeLink]);
      expect(held.entry).toMatchObject(unowned);
      expect(held.entry.links).toEqual([activeLink]);
      expect(await placementOf()).toEqual(placement);
      delivery.releaseText('Synthetic workflow delivery received.');
      expect((await fixture.client.waitForTurnTerminal(chatId, receipt.turnId)).type).toBe('agent-run-finished');
      await post('/runs/decide', {
        runId: run.runId, operationId: awaiting.pending[0].operationId, requestId: crypto.randomUUID(), choice: 'yes', fields: {},
      });
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(done.result).toEqual({ listed: chatId, complete: true, chat_id: chatId, count: 1, status: 'started' });
      expect(done.budget.launchesUsed).toBe(1);
      const settled = await waitForStableState('the contacted chat link to settle', contactOf,
        contact => contact.links.every(link => link.active !== true),
        { timeoutMs: 30_000, intervalMs: 50 });
      expect(settled.links).toEqual([settledLink]);
      expect(settled.entry).toMatchObject(unowned);
      expect(settled.entry.links).toEqual([settledLink]);
      expect(await placementOf()).toEqual(placement);
      const deletion = { runId: run.runId, requestId: crypto.randomUUID(), expectedChildChatIds: [] };
      expect(await rejectionOf(post('/runs/delete', { ...deletion, expectedChildChatIds: [chatId] })))
        .toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
      await post('/runs/delete', deletion);
      const remaining = (await fixture.client.listChats()).sessions;
      expect(remaining.map(chat => chat.id)).toContain(chatId);
      expect(remaining.find(chat => chat.id === chatId)).toMatchObject(placement);
      expect((await fixture.client.listChats()).workflowRuns).toEqual([]);
      await post('/runs/delete', deletion);
      expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([chatId]);
      expect(fixture.fakeProviders.openAi.requests().filter(r => r.lastUserText === 'Synthetic workflow delivery.')).toHaveLength(1);
    } finally {
      delivery.releaseText('Synthetic workflow delivery received.');
    }
  });
}, 75_000);

test('a trusted workflow retains one attributed ticket write and replays its read after restart', async () => {
  await withIntegrationFixture('workflow-trusted-ticket', async fixture => {
    await disableExecutorScripts(fixture);
    const data = `async def run(wf, inputs):
    saved = await wf.tickets.create({"title": "Synthetic workflow ticket", "project": "sample"})
    original = await wf.tickets.read({"ticket_id": saved["ticket_id"]})
    await wf.ask("Continue?", choices=[{"id": "yes"}], name="proceed")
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

    const data = `async def run(wf, inputs):
    saved = await wf.schedule(inputs["recipient"], {"after": "4h", "busy": "skip", "body": "Read the synthetic update."})
    await wf.ask("Continue?", choices=[{"id": "yes"}], name="proceed")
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

test.each(['privileged', 'off'] as const)('an admission-only child resolves %s permissions before model completion with run defaults off', async mode => {
  const env = await startScriptedClaudeTestEnvironment();
  const held = env.model.scriptHeldTurn([claudeText('<garcon-script>return chat_id()</garcon-script>')]);
  if (mode === 'privileged') env.model.scriptTurn([claudeText('Synthetic child completed.')]);
  try {
    await withIntegrationFixture(`workflow-native-admission-${mode}`, async fixture => {
      const override = mode === 'privileged' ? 'script_permissions="privileged", ' : '';
      const data = `async def run(wf, inputs):
    admitted = await wf.start_chat("Complete the synthetic child.", permission_mode="default", ${override}name="child",
        model=create_model_spec(executor_id="${fixture.client.executorId}", agent_id="claude", model="haiku"))
    return admitted
workflow(name="Admission only", run=run)`;
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, {
          runDefaults: { permissionMode: 'bypassPermissions', scriptPermissions: 'off' },
          entry: 'main.py', files: { 'main.py': data }, semanticsVersion: WORKFLOW_SEMANTICS,
        }), inputs: {}, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.requiresBypassConfirmation).toBe(false);
      expect(preview.actions).toMatchObject([{ actionId: 'child', model: 'haiku', permissionMode: 'default', scriptPermissions: mode }]);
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
      expect(done.result).toMatchObject({ kind: 'chat', delivery: 'started', receipt_id: operation.receipt?.receiptId });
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
          && event.messages.some(({ message }) => mode === 'privileged'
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
      if (mode === 'privileged') {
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

const singleSubscriberSource = `async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.start_chat_blocking("Check finding.", name="check", data=item["data"]))["text"]
    checks = await wf.each_signal("Return findings.", name="research", signal="finding", schema={"claim": "text"}, callback=check)
    return {"run_id": wf.run_id, "checks": checks}
workflow(name="Single subscriber", run=run)`;

const emitOnlyBlock = (second: string) => [
  'Completed.', '<garcon-script>',
  'emit_signal("finding", "F-1", {"claim": "first"})',
  `emit_signal("finding", "F-2", ${second})`,
  '</garcon-script>',
].join('\n');

async function startSingleSubscriber(fixture: IntegrationFixture, maxLaunches: number) {
  await disableExecutorScripts(fixture);
  const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
  const intent: WorkflowPreviewRequest = {
    source: await saveWorkflowSource(fixture.client, {
      entry: 'main.py', files: { 'main.py': singleSubscriberSource }, semanticsVersion: WORKFLOW_SEMANTICS,
    }),
    inputs: {}, budget: { maxLaunches },
    target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
  };
  const preview = await post<WorkflowPreviewResponse>('/preview', intent);
  expect(preview.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
  const { run } = await post<WorkflowRunResponse>('/runs', {
    ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation, requestId: crypto.randomUUID(),
  });
  return run;
}

test('a final emit-only block commits both emissions before settlement', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  env.model.scriptTurn([claudeText(emitOnlyBlock('{"claim": "second"}'))]);
  const firstGate = new Deferred<void>();
  const secondGate = new Deferred<void>();
  const sawFirst = new Deferred<void>();
  const sawSecond = new Deferred<void>();
  const callbackTurn = async (request: RecordedClaudeModelRequest) => {
    const input = request.lastUserText;
    if (input.includes('{"claim":"first"}')) {
      sawFirst.resolve();
      await firstGate.promise;
      return [claudeText('Checked first')];
    }
    if (input.includes('{"claim":"second"}')) {
      sawSecond.resolve();
      await secondGate.promise;
      return [claudeText('Checked second')];
    }
    throw new Error(`Unexpected callback request input: ${input}`);
  };
  env.model.scriptTurn(callbackTurn);
  env.model.scriptTurn(callbackTurn);
  try {
    await withIntegrationFixture('workflow-final-block', async fixture => {
      const { runId } = await startSingleSubscriber(fixture, 3);
      await withTimeout(Promise.all([sawFirst.promise, sawSecond.promise]), 20_000, () =>
        'Both item callback agents did not reach the scripted model.');
      const held = await waitForRunDetail(fixture, runId, d =>
        d.trace.some(op => op.actionId === 'research' && op.status === 'completed')
        && d.trace.filter(op => op.actionId === 'check' && op.status === 'running'
          && op.attempts.some(attempt => attempt.chatId !== undefined)).length === 2);
      expect(held.run.status).toBe('running');
      expect(held.pending).toEqual([]);
      expect(held.trace).toHaveLength(3);
      expect(held.budget).toEqual({ maxLaunches: 3, launchesUsed: 3 });
      const research = held.trace.find(op => op.actionId === 'research');
      const producerChatId = research?.attempts[0]?.chatId;
      if (!research || !producerChatId) throw new Error('Missing confirmed producer chat ID');
      expect(research.result).toMatchObject({ chat_id: producerChatId });
      const callbacks = held.trace.filter(op => op.actionId === 'check');
      expect(callbacks.map(signalCause).map(c => c.itemKey).sort()).toEqual(['F-1', 'F-2']);
      expect(callbacks.every(op => signalCause(op).operationId === research.id && signalCause(op).signalId === 'finding')).toBe(true);
      const chatIds = callbacks.map(op => op.attempts[0]?.chatId);
      expect(chatIds.every((id): id is string => typeof id === 'string')).toBe(true);
      expect(new Set([producerChatId, ...chatIds]).size).toBe(3);

      const requests = env.model.requests();
      expect(requests).toHaveLength(3);
      const itemRequests = requests.filter(request => request.lastUserText.includes('Check finding.'));
      expect(itemRequests).toHaveLength(2);
      const firstRequest = itemRequests.find(request => request.lastUserText.includes('{"claim":"first"}'));
      const secondRequest = itemRequests.find(request => request.lastUserText.includes('{"claim":"second"}'));
      if (!firstRequest || !secondRequest) throw new Error('Missing one isolated model request per item');
      expect(firstRequest.lastUserText).not.toContain('{"claim":"second"}');
      expect(firstRequest.lastUserText).not.toContain('Return findings.');
      expect(secondRequest.lastUserText).not.toContain('{"claim":"first"}');
      expect(secondRequest.lastUserText).not.toContain('Return findings.');
      expect(firstRequest.userTexts).toHaveLength(1);
      expect(secondRequest.userTexts).toHaveLength(1);
      const chatForKey = (key: string) => {
        const chatId = callbacks.find(op => signalCause(op).itemKey === key)?.attempts[0]?.chatId;
        if (!chatId) throw new Error(`Missing callback chat for ${key}`);
        return chatId;
      };
      expect(userContents((await fixture.client.getMessages(chatForKey('F-1'))).messages))
        .toEqual(['Check finding.\n\nWorkflow input (JSON):\n{"claim":"first"}']);
      expect(userContents((await fixture.client.getMessages(chatForKey('F-2'))).messages))
        .toEqual(['Check finding.\n\nWorkflow input (JSON):\n{"claim":"second"}']);

      secondGate.resolve();
      const secondJoined = await waitForRunDetail(fixture, runId, d =>
        d.trace.some(op => op.actionId === 'check' && signalCause(op).itemKey === 'F-2' && op.status === 'completed'));
      expect(secondJoined.run.status).toBe('running');
      expect(secondJoined.result).toBeUndefined();
      expect(secondJoined.trace.find(op => op.actionId === 'check' && signalCause(op).itemKey === 'F-1')?.status)
        .toBe('running');

      firstGate.resolve();
      const done = await waitForRunDetail(fixture, runId, d => d.run.status === 'completed');
      expect(done.result).toEqual({
        run_id: runId,
        checks: [{ key: 'F-1', value: 'Checked first' }, { key: 'F-2', value: 'Checked second' }],
      });
      expect(done.trace).toHaveLength(3);
      expect(done.trace.filter(op => op.actionId === 'check').map(signalCause).map(c => c.itemKey)).toEqual(['F-1', 'F-2']);
      expect(done.budget.launchesUsed).toBe(3);
      expect(done.pending).toEqual([]);
      expect(env.model.requests()).toHaveLength(3);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    firstGate.resolve();
    secondGate.resolve();
    env.dispose();
  }
}, 75_000);

test('a final emit-only block rejects the whole block when the second item breaks the schema', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  env.model.scriptTurn([claudeText(emitOnlyBlock('{"claim": 42}'))]);
  try {
    await withIntegrationFixture('workflow-final-block-invalid', async fixture => {
      const { runId } = await startSingleSubscriber(fixture, 1);
      const detail = await waitForRunDetail(fixture, runId, d =>
        d.trace.some(op => op.actionId === 'research' && op.status === 'failed'));
      expect(detail.pending).toEqual([]);
      expect(detail.trace).toHaveLength(1);
      expect(detail.budget.launchesUsed).toBe(1);
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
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
      const data = `async def run(wf, inputs):
    return {"findings": await wf.collect_signals("Return findings.", name="research", signal="finding", schema={"claim": "text"})}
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
        expect(detail.trace[0]?.attempts[0]?.reason).toBe(
          'A signal block is limited to 64 signals of at most 16384 bytes each, within 262144 bytes.');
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

test('a workflow steer reads the same active turn with its own delivery identity', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const held = env.model.scriptHeldTurn([claudeToolUse('toolu_workflow_steer', 'Bash', { command: 'printf synthetic' })]);
  env.model.scriptTurn([claudeText('Guided answer')]);
  try {
    await withIntegrationFixture('workflow-steered-read', async fixture => {
      const { client } = fixture;
      const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    original = await wf.start_chat("Prepare a synthetic review.", permission_mode="bypassPermissions")
    await wf.ask("Guide now?", choices=[{"id": "yes"}])
    guidance = await wf.resume_chat(original["chat_id"], "Focus on coverage.", allow_steer=True)
    snapshot = await wf.get_turn(guidance, wait=False)
    answer = await wf.get_turn(guidance)
    first = await wf.get_turn(original)
    return [snapshot["status"], answer["delivery"], answer["text"], first["delivery"], first["text"]]
workflow(name="Guided review", run=run)`);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(client, bundle), inputs: {}, budget: { maxLaunches: 2 },
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const base = '/api/v1/workflows';
      const preview = await client.post<WorkflowPreviewResponse>(base + '/preview', intent);
      expect(preview.requiresBypassConfirmation).toBe(true);
      const { run } = await client.post<WorkflowRunResponse>(base + '/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: true, requestId: crypto.randomUUID(),
      });
      await withTimeout(held.requested, 20_000, () => 'Initial review never started');
      const pending = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1);
      await client.post(base + '/runs/decide', {
        runId: run.runId, operationId: pending.pending[0]!.operationId, choice: 'yes', fields: {}, requestId: crypto.randomUUID(),
      });
      const guided = await waitForRunDetail(fixture, run.runId, d => d.trace.some(op => op.kind === 'get_turn' && op.turn?.status === 'running'));
      const original = guided.trace[0]?.receipt;
      const steer = guided.trace.find(op => op.kind === 'resume_agent')?.receipt;
      if (!original || !steer) throw new Error('Missing initial or steering receipt');
      expect(original).toMatchObject({ kind: 'chat', delivery: 'started' });
      expect(steer).toMatchObject({ kind: 'chat', delivery: 'steered', chatId: original.chatId, turnId: original.turnId });
      expect(steer.receiptId).not.toBe(original.receiptId);
      held.release();
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(done.result).toEqual(['running', 'steered', 'Guided answer', 'started', 'Guided answer']);
      const reads = done.trace.filter(op => op.kind === 'get_turn');
      expect(reads.map(op => op.data.receipt)).toEqual([steer, steer, original]);
      expect(reads[0]?.data.wait).toBe(false);
      expect(reads.map(op => op.turn)).toMatchObject([
        { status: 'running', delivery: 'steered', text: null, error: null },
        { status: 'completed', delivery: 'steered', text: 'Guided answer' },
        { status: 'completed', delivery: 'started', text: 'Guided answer' },
      ]);
      expect(done.budget.launchesUsed).toBe(2);
      expect(claudeModelInputText(env.model.requests().at(-1)!)).toContain('Focus on coverage.');
      env.model.assertSettled();
    }, { serverEnvironment: env.serverEnvironment });
  } finally {
    held.release();
    env.dispose();
  }
}, 120_000);

test('a default workflow resume of an active turn is refused without steering or a receipt', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const answer = 'UNSTEERED_ANSWER';
  const held = env.model.scriptHeldTurn([claudeText(answer)]);
  try {
    await withIntegrationFixture('workflow-busy-default-resume', async fixture => {
      const { client } = fixture;
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(client, singleFileWorkflowBundle(`async def run(wf, inputs):
    original = await wf.start_chat("Prepare a synthetic review.")
    return await wf.resume_chat(original["chat_id"], "Focus on coverage.")
workflow(name="Busy review", run=run)`)), inputs: {}, budget: { maxLaunches: 2 },
        target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const base = '/api/v1/workflows';
      const preview = await client.post<WorkflowPreviewResponse>(base + '/preview', intent);
      expect(preview.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
      const { run } = await client.post<WorkflowRunResponse>(base + '/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation, requestId: crypto.randomUUID(),
      });
      const request = await withTimeout(held.requested, 20_000, () => 'Initial review never started');
      const refused = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'needs-attention');
      expect(refused.trace.map(op => op.kind)).toEqual(['start-agent', 'resume_agent']);
      const receipt = refused.trace[0]?.receipt;
      const resume = refused.trace[1];
      if (!receipt) throw new Error('Missing confirmed review receipt');
      expect(resume).toMatchObject({ status: 'failed', attempts: [{ status: 'failed', reason: expect.stringMatching(/busy/u) }] });
      expect(resume?.attempts).toHaveLength(1);
      expect(resume?.receipt).toBeUndefined();
      expect(resume?.turn).toBeUndefined();
      expect(refused.result).toBeUndefined();
      const heldInputs = userContents((await client.getMessages(receipt.chatId)).messages);
      expect(heldInputs).toEqual([expect.stringContaining('Prepare a synthetic review.')]);
      held.release();
      expect((await client.waitForTurnTerminal(receipt.chatId, receipt.turnId)).type).toBe('agent-run-finished');
      const afterSettle = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'needs-attention');
      expect(afterSettle.result).toBeUndefined();
      expect(afterSettle.trace[1]?.status).toBe('failed');
      expect(afterSettle.trace[1]?.receipt).toBeUndefined();
      const { messages } = await client.getMessages(receipt.chatId);
      expect(userContents(messages)).toEqual(heldInputs);
      expect(assistantContents(messages)).toEqual([answer]);
      expect(claudeModelInputText(request)).not.toContain('Focus on coverage.');
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    held.release();
    env.dispose();
  }
}, 120_000);
