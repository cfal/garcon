import { expect, test } from 'bun:test';
import type {
  WorkflowDecideRequest, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunCommand, WorkflowRunResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { saveWorkflowSource, singleFileWorkflowBundle, waitForRunDetail } from '../../support/workflow-runs.js';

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
