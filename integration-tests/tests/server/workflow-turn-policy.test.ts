import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot, DecideScriptApprovalRequest } from '../../../contract/script-permissions.js';
import type {
  WorkflowDecideRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunCommand, WorkflowRunResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { prepareScriptWorkspace, resultFromModelInput, waitForApproval } from '../../support/garcon-script.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';

const base = '/api/v1/workflows';

async function runWithBypass(fixture: IntegrationFixture, source: string, inputs: Record<string, string> = {}) {
  const { client } = fixture;
  const intent: WorkflowPreviewRequest = {
    source: await saveWorkflowSource(client, singleFileWorkflowBundle(source)), inputs, budget: {},
    target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
  };
  const preview = await client.post<WorkflowPreviewResponse>(base + '/preview', intent);
  expect(preview.requiresBypassConfirmation).toBe(true);
  const { run } = await client.post<WorkflowRunResponse>(base + '/runs', {
    ...intent, previewDigest: preview.previewDigest, confirmBypass: true, requestId: crypto.randomUUID(),
  } satisfies WorkflowStartRequest);
  return run.runId;
}

test('manual bypass covers repeated resumes in the original run and refuses a second run on the same target', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const answers = ['Initial answer', 'First follow-up', 'Second follow-up'];
  for (const answer of [...answers, 'Separate answer']) env.model.scriptTurn([claudeText(answer)]);
  try {
    await withIntegrationFixture('workflow-bypass-reuse', async fixture => {
      const runId = await runWithBypass(fixture, `async def run(wf, inputs):
    original = await wf.start_chat_blocking("Begin review.", permission_mode="bypassPermissions")
    chat = original["chat_id"]
    first = await wf.resume_chat_blocking(chat, "Review the tests.")
    receipt = await wf.resume_chat(chat, "Review the documentation.")
    second = await wf.get_turn(receipt)
    return [original["text"], first["text"], second["text"]]
workflow(name="Repeated review", run=run)`);
      const done = await waitForRunDetail(fixture, runId, d =>
        d.run.status === 'completed' || d.run.status === 'needs-attention' || d.pending.length > 0);
      expect(done.pending).toEqual([]);
      expect(done.run.status).toBe('completed');
      expect(done.result).toEqual(answers);
      const receipts = done.trace
        .filter(op => op.kind === 'agent' || op.kind === 'resume_agent')
        .flatMap(op => op.receipt ? [op.receipt] : []);
      expect(receipts).toHaveLength(3);
      const { chatId } = receipts[0]!;
      expect(receipts).toMatchObject(answers.map(() => ({ kind: 'chat', chatId, delivery: 'started' })));
      expect(new Set(receipts.map(item => item.turnId)).size).toBe(3);
      expect(env.model.requests()).toHaveLength(3);
      const before = await fixture.client.getMessages(chatId);
      const otherId = await runWithBypass(fixture, `async def run(wf, inputs):
    await wf.start_chat_blocking("Begin separate review.", permission_mode="bypassPermissions")
    return await wf.resume_chat(inputs["other"], "Contact an unrelated chat.")
workflow(name="Separate review", inputs={"other": "text"}, run=run)`, { other: chatId });
      const denied = await waitForRunDetail(fixture, otherId, d =>
        d.run.status === 'needs-attention' || d.run.status === 'completed' || d.pending.length > 0);
      expect(denied.run.status).toBe('needs-attention');
      expect(denied.pending).toEqual([]);
      const resume = denied.trace.at(-1);
      expect(resume).toMatchObject({ kind: 'resume_agent', status: 'failed' });
      expect(resume?.attempts.at(-1)?.reason).toMatch(/bypass/i);
      expect(resume?.receipt).toBeUndefined();
      expect(await fixture.client.getMessages(chatId)).toEqual(before);
      expect(env.model.requests()).toHaveLength(4);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 120_000);

test('a model edit while wf.ask waits revokes bypass for the run’s own chat', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  env.model.scriptTurn([claudeText('Initial answer')]);
  try {
    await withIntegrationFixture('workflow-edited-model', async fixture => {
      const { client } = fixture;
      const runId = await runWithBypass(fixture, `async def run(wf, inputs):
    original = await wf.start_chat_blocking("Begin review.", permission_mode="bypassPermissions")
    await wf.ask("Continue?", choices=[{"id": "yes"}])
    return await wf.resume_chat(original["chat_id"], "Continue review.")
workflow(name="Edited destination", run=run)`);
      const waiting = await waitForRunDetail(fixture, runId, d => d.pending.length === 1);
      const { chatId } = waiting.trace[0]!.receipt!;
      const current = (await client.listChats()).sessions.find(chat => chat.id === chatId);
      const model = current?.model === 'haiku' ? 'sonnet' : 'haiku';
      await client.patch('/api/v1/chats/model', { chatId, model });
      expect((await client.listChats()).sessions.find(chat => chat.id === chatId)).toMatchObject({
        model, permissionMode: 'bypassPermissions',
      });
      const before = await client.getMessages(chatId);
      await client.post<WorkflowRunResponse>(base + '/runs/decide', {
        runId, requestId: crypto.randomUUID(), operationId: waiting.pending[0]!.operationId, choice: 'yes', fields: {},
      } satisfies WorkflowDecideRequest);
      const denied = await waitForRunDetail(fixture, runId, d =>
        d.run.status === 'needs-attention' || d.run.status === 'completed');
      const resume = denied.trace.at(-1);
      expect(resume).toMatchObject({ kind: 'resume_agent', status: 'failed' });
      expect(resume?.attempts.at(-1)?.reason).toContain('no bypass approval');
      expect(resume?.receipt).toBeUndefined();
      expect(await client.getMessages(chatId)).toEqual(before);
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 90_000);

test('chat Stop gives an unchecked workflow Shell read an interrupted result', async () => {
  await withIntegrationFixture('workflow-chat-stop-shell', async fixture => {
    const { client } = fixture;
    const source = await saveWorkflowSource(client, singleFileWorkflowBundle(`async def run(wf, inputs):
    receipt = await wf.run_shell("sleep 60")
    return await wf.get_turn(receipt, check=False)
workflow(name="Interrupted command", run=run)`));
    const { runId } = await startWorkflowWithoutBypass(client, {
      source, inputs: {}, budget: {},
      target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
    });
    const active = await waitForRunDetail(fixture, runId, d => !!d.trace[0]?.receipt);
    const { chatId, turnId } = active.trace[0]!.receipt!;
    await client.waitForCommittedUserInput(chatId, 'sleep 60');
    expect((await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome).toBe('interrupt-requested');
    const done = await waitForRunDetail(fixture, runId, d => d.run.status === 'completed');
    expect(done.result).toMatchObject({ kind: 'shell', chat_id: chatId, turn_id: turnId, status: 'interrupted' });
    expect(done.outstanding.unknownAttempts).toBe(0);
  }, { projectRoots: 'separate' });
}, 90_000);

test('Interrupt and Send preserves interruption of the original workflow receipt across a successor', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const held = env.model.scriptHeldTurn([claudeText('Delayed answer')]);
  const replacement = env.model.scriptHeldTurn([claudeText('Replacement answer')]);
  try {
    await withIntegrationFixture('workflow-interrupt-send', async fixture => {
      const { client } = fixture;
      const runId = await runWithBypass(fixture, `async def run(wf, inputs):
    receipt = await wf.start_chat("Begin review.", permission_mode="bypassPermissions")
    return await wf.get_turn(receipt, check=False)
workflow(name="Interrupted review", run=run)`);
      await withTimeout(held.requested, 20_000, () => 'The original turn never reached the model.');
      const active = await waitForRunDetail(fixture, runId, d => !!d.trace[0]?.receipt);
      const { chatId, turnId } = active.trace[0]!.receipt!;
      await client.enqueueNew(chatId, 'Run a replacement review.');
      const afterIndex = client.markEvents();
      expect((await client.interruptAndSend({ chatId, clientRequestId: crypto.randomUUID() })).outcome)
        .toBe('interrupt-requested');
      expect(await client.waitForTurnTerminal(chatId, turnId, { afterIndex })).toMatchObject({ outcome: 'interrupted' });
      held.release();
      await withTimeout(replacement.requested, 20_000, () => 'The queued turn never reached the model.');
      const replacementIndex = client.markEvents();
      replacement.release();
      expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: replacementIndex })).type)
        .toBe('agent-run-finished');
      const done = await waitForRunDetail(fixture, runId, d => d.run.status === 'completed');
      expect(done.result).toMatchObject({ kind: 'chat', chat_id: chatId, turn_id: turnId, status: 'interrupted' });
      expect(done.outstanding.unknownAttempts).toBe(0);
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    held.release();
    replacement.release();
    env.dispose();
  }
}, 90_000);

test('Stop interrupts the admitted turn after Python receives its receipt while the model reply is held', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  const held = env.model.scriptHeldTurn([claudeText('Delayed answer')]);
  try {
    await withIntegrationFixture('workflow-stop-admitted', async fixture => {
      const { client } = fixture;
      const runId = await runWithBypass(fixture, `async def run(wf, inputs):
    receipt = await wf.start_chat("Begin delayed review.", permission_mode="bypassPermissions")
    await wf.ask("Collect the answer?", choices=[{"id": "yes"}])
    return await wf.get_turn(receipt)
workflow(name="Delayed review", run=run)`);
      await withTimeout(held.requested, 20_000, () => 'The delayed turn never reached the model.');
      const active = await waitForRunDetail(fixture, runId, d => d.pending.length === 1 && !!d.trace[0]?.receipt);
      const receipt = active.trace[0]!.receipt!;
      expect(receipt).toMatchObject({ kind: 'chat', delivery: 'started' });
      const afterIndex = client.markEvents();
      const { run } = await client.post<WorkflowRunResponse>(base + '/runs/stop', {
        runId, requestId: crypto.randomUUID(),
      } satisfies WorkflowRunCommand);
      expect(run.status).toBe('stopped');
      const terminal = await client.waitForTurnTerminal(receipt.chatId, receipt.turnId, { afterIndex });
      expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });
      await client.waitForProcessing(receipt.chatId, false, { afterIndex });
      held.release();
      const stopped = await waitForRunDetail(fixture, runId, d =>
        d.run.status === 'stopped' && d.outstanding.canArchive);
      expect(stopped.outstanding).toEqual({
        claimedAttempts: 0, unknownAttempts: 0, canArchive: true, canAbandon: false,
      });
      expect(stopped.result).toBeUndefined();
      expect(env.model.requests()).toHaveLength(1);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    held.release();
    env.dispose();
  }
}, 90_000);

test('Stop interrupts the linked Script reply after the original workflow turn finishes', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    env.model.scriptTurn([claudeText('<garcon-script>\nlist_chats(limit=1)\nreturn chat_id()\n</garcon-script>')]);
    const reply = env.model.scriptHeldTurn([claudeText('Delayed Script reply')]);
    await withIntegrationFixture('workflow-stop-script-reply', async fixture => {
      const { client } = fixture;
      try {
        const runId = await runWithBypass(fixture, `async def run(wf, inputs):
    receipt = await wf.start_chat("Return the chat identifier.", permission_mode="bypassPermissions")
    await wf.get_turn(receipt, check=False)
    return await wf.resume_chat(receipt["chat_id"], "Continue after the reply.")
workflow(name="Stop Script reply", run=run)`);
        const active = await waitForRunDetail(fixture, runId, d =>
          !!d.trace[0]?.receipt && d.trace.some(op => op.kind === 'get_turn'));
        const { chatId, turnId } = active.trace[0]!.receipt!;
        expect(active.run.status).toBe('running');
        expect(await client.waitForTurnTerminal(chatId, turnId)).toMatchObject({
          type: 'agent-run-finished', outcome: 'finished',
        });

        const route = '/api/v1/chats/script-permissions';
        const { approvalId } = await waitForApproval(() =>
          client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
        await client.post(`${route}/decision`, {
          chatId, approvalId, decision: 'allow-once',
        } satisfies DecideScriptApprovalRequest);
        const request = await withTimeout(reply.requested, 20_000, () => 'Missing Script reply request');
        expect(resultFromModelInput(claudeModelInputText(request))).toMatchObject({ status: 'ok', value: chatId });

        const afterIndex = client.markEvents();
        const { run } = await client.post<WorkflowRunResponse>(base + '/runs/stop', {
          runId, requestId: crypto.randomUUID(),
        } satisfies WorkflowRunCommand);
        expect(run.status).toBe('stopped');
        const terminal = await client.waitForTurnTerminal(chatId, undefined, { afterIndex });
        expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });
        expect(terminal.turnId).toBeTruthy();
        expect(terminal.turnId).not.toBe(turnId);
        await client.waitForProcessing(chatId, false, { afterIndex });
        reply.release();
        const stopped = await waitForRunDetail(fixture, runId, d =>
          d.run.status === 'stopped' && d.outstanding.canArchive);
        expect(stopped.outstanding).toMatchObject({ claimedAttempts: 0, unknownAttempts: 0 });
        expect(stopped.result).toBeUndefined();
        expect(stopped.trace.some(op => op.kind === 'resume_agent')).toBe(false);
        expect(env.model.requests()).toHaveLength(2);
        env.model.assertSettled();
      } finally {
        reply.release();
      }
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace({ read_chats: 'ask' }) });
  } finally {
    env.dispose();
  }
}, 90_000);
