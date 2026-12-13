import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import { mkdir, realpath, symlink } from 'node:fs/promises';
import { join, sep } from 'node:path';
import type {
  WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunResponse,
} from '../../../contract/workflow-types.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const entry = 'review.py';
const source = `write = agent(name="write", prompt="Prepare the first draft.")
fix = agent(name="fix",  prompt="Correct this draft.")
review = user_decision(name="review", prompt="Ready?", choices=[
  {"id": "revise", "fields": {"feedback": "text"}}, {"id": "approve"}
])
async def run(wf, inputs):
    draft = await wf.run(write)
    while True:
        answer = await wf.ask(review, {"text": draft["text"]})
        if answer["choice"] == "approve":
            return draft["text"]
        draft = await wf.fork(fix, draft["checkpoint"], {"feedback": answer["feedback"]})
workflow(name="Point-in-time revision", run=run)`;

test.each(['canonical', 'alias', 'trailing-slash'] as const)('each review forks the chosen completion in the approved %s folder', async (spelling) => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture(`workflow-point-fork-${spelling}`, async fixture => {
      const folder = join(fixture.executionDirs.project, 'drafts');
      await mkdir(folder);
      const canonicalProjectPath = await realpath(folder);
      let projectPath = canonicalProjectPath;
      if (spelling === 'alias') {
        projectPath = join(fixture.executionDirs.project, 'drafts-alias');
        await symlink(folder, projectPath, 'junction');
      } else if (spelling === 'trailing-slash') {
        projectPath += sep;
      }
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const previewRequest: WorkflowPreviewRequest = {
        source: { draft: { bundle: { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: source } } } },
        inputs: {}, budget: { maxLaunches: 3 },
        target: { executorId: fixture.client.executorId, projectPath, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', previewRequest);
      expect(preview.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
      env.model.scriptTurn([claudeText('DRAFT_POINT_0')]);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...previewRequest, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const pendingReview = async (index: number) => {
        const detail = await waitForRunDetail(fixture, run.runId, d =>
          d.run.status === 'needs-attention' || d.pending.some(p => p.actionId === 'review' && p.occurrence === index + 1));
        expect(detail.trace.flatMap(op => op.attempts.filter(attempt => attempt.status === 'failed').map(attempt => attempt.reason))).toEqual([]);
        return detail;
      };
      let current = await pendingReview(0);
      const chats = new Set<string>();
      for (const pass of [0, 1]) {
        const parent = current.trace.find(op => pass === 0 ? op.kind === 'agent' : op.kind === 'fork' && op.occurrence === pass);
        const chatId = parent?.attempts.at(-1)?.chatId;
        if (!parent || !chatId) throw new Error('Missing confirmed draft attempt');
        expect((await fixture.client.getChatSnapshot(chatId)).chat.projectPath).toBe(canonicalProjectPath);
        expect(parent.result).toMatchObject({ text: `DRAFT_POINT_${pass}` });
        chats.add(chatId);
        env.model.scriptTurn([claudeText(`UNRELATED_REPLY_${pass}`)]);
        const other = await fixture.client.runChat({
          chatId, command: `UNRELATED_INPUT_${pass}`, clientMessageId: crypto.randomUUID(), clientRequestId: crypto.randomUUID(),
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, other.turnId)).type).toBe('agent-run-finished');
        const mark = env.model.requests().length;
        env.model.scriptTurn([claudeText(`DRAFT_POINT_${pass + 1}`)]);
        const answer = { runId: run.runId, operationId: current.pending[0].operationId, choice: 'revise',
          fields: { feedback: `EDITS_FOR_PASS_${pass}` }, requestId: crypto.randomUUID() };
        await post('/runs/decide', answer);
        await post('/runs/decide', answer);
        current = await pendingReview(pass + 1);
        const child = current.trace.find(op => op.kind === 'fork' && op.occurrence === pass + 1);
        expect(child?.forkFrom).toBe(parent.id);
        expect(child?.attempts).toHaveLength(1);
        const childId = child?.attempts[0].chatId;
        if (!childId) throw new Error('Missing confirmed point fork');
        expect((await fixture.client.getChatSnapshot(childId)).chat.projectPath).toBe(canonicalProjectPath);
        expect(chats.has(childId)).toBe(false);
        chats.add(childId);
        const requests = env.model.requestsSince(mark);
        expect(requests).toHaveLength(1);
        const input = claudeModelInputText(requests[0]);
        for (let earlier = 0; earlier <= pass; earlier++) {
          expect(input).toContain(`DRAFT_POINT_${earlier}`);
          expect(input).not.toContain(`UNRELATED_INPUT_${earlier}`);
          expect(input).not.toContain(`UNRELATED_REPLY_${earlier}`);
        }
        expect(input).toContain(`EDITS_FOR_PASS_${pass}`);
      }
      await post('/runs/decide', { runId: run.runId, operationId: current.pending[0].operationId,
        choice: 'approve', fields: {}, requestId: crypto.randomUUID() });
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(done.result).toBe('DRAFT_POINT_2');
      expect(chats.size).toBe(3);
      expect(done.budget).toEqual({ launchesUsed: 3, maxLaunches: 3 });
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: { ...env.serverEnvironment, GARCON_WORKFLOW_LIVE: '1' } });
  } finally {
    env.dispose();
  }
}, 150_000);

test('a workflow forks a journaled external checkpoint after later source input and controller restart', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('workflow-external-checkpoint', async fixture => {
      const sourceChatId = fixture.newChatId();
      const first = 'SYNTHETIC_CAPTURED_TEXT';
      env.model.scriptTurn([claudeText(first)]);
      const initial = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId: sourceChatId, projectPath: fixture.executionDirs.project, command: 'Capture this synthetic source.',
        }),
        model: 'haiku',
      });
      expect((await fixture.client.waitForTurnTerminal(sourceChatId, initial.turnId)).type).toBe('agent-run-finished');
      const data = `reviewer = agent(name="reviewer", model="haiku", prompt="Review the captured text.")
confirm = user_decision(name="confirm", prompt="Fork the recorded point?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    point = await wf.checkpoint(inputs["source_chat"])
    await wf.ask(confirm, {})
    copied = await wf.fork(reviewer, point, {})
    return {"chat_id": copied["chat_id"], "text": copied["text"]}
workflow(name="External checkpoint", inputs={"source_chat": "text"}, run=run)`;
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: { draft: { bundle: {
          entry, files: { [entry]: data }, semanticsVersion: WORKFLOW_SEMANTICS,
        } } }, inputs: { source_chat: sourceChatId }, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.actions.find(a => a.actionId === 'reviewer')?.nativePointFork).toBe(true);
      expect(preview.semanticsVersion).toBe(WORKFLOW_SEMANTICS);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...intent, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const paused = await waitForRunDetail(fixture, run.runId, d => d.pending.length === 1 || d.run.status === 'needs-attention');
      const captured = paused.trace.find(op => op.actionId === 'wf:checkpoint');
      expect(captured?.status).toBe('completed');
      expect(paused.budget.launchesUsed).toBe(0);
      env.model.scriptTurn([claudeText('SYNTHETIC_LATER_RESPONSE')]);
      const later = await fixture.client.runChat({
        chatId: sourceChatId, command: 'SYNTHETIC_LATER_INPUT', clientMessageId: crypto.randomUUID(), clientRequestId: crypto.randomUUID(),
      });
      expect((await fixture.client.waitForTurnTerminal(sourceChatId, later.turnId)).type).toBe('agent-run-finished');
      await fixture.restartGarcon();
      env.model.scriptTurn([claudeText('SYNTHETIC_FORK_REPLY')]);
      const mark = env.model.requests().length;
      await post('/runs/decide', { runId: run.runId, operationId: paused.pending[0].operationId,
        choice: 'yes', fields: {}, requestId: crypto.randomUUID() });
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed' || d.run.status === 'needs-attention');
      const child = done.trace.find(op => op.kind === 'fork');
      expect(child?.attempts[0]?.reason).toBeUndefined();
      const childChatId = child?.attempts[0]?.chatId;
      if (!childChatId) throw new Error('Missing confirmed fork chat ID');
      expect(childChatId).not.toBe(sourceChatId);
      expect(child?.forkFrom).toBe(captured?.id);
      expect(done.result).toEqual({ chat_id: childChatId, text: 'SYNTHETIC_FORK_REPLY' });
      expect(done.budget.launchesUsed).toBe(1);
      const requests = env.model.requestsSince(mark);
      expect(requests).toHaveLength(1);
      const content = claudeModelInputText(requests[0]);
      expect(content).toContain(first);
      expect(content).not.toContain('SYNTHETIC_LATER_INPUT');
      expect(content).not.toContain('SYNTHETIC_LATER_RESPONSE');
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: { ...env.serverEnvironment, GARCON_WORKFLOW_LIVE: '1' } });
  } finally {
    env.dispose();
  }
}, 120_000);

test.each(['reloaded', 'relocated'] as const)('a %s source refuses the point fork without a child, a first prompt or a fallback', async (change) => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture(`workflow-point-fork-${change}`, async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const previewRequest: WorkflowPreviewRequest = {
        source: { draft: { bundle: { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: source } } } },
        inputs: {}, budget: { maxLaunches: 3 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', previewRequest);
      env.model.scriptTurn([claudeText('DRAFT_STALE_0')]);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...previewRequest, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const pending = await waitForRunDetail(fixture, run.runId, d =>
        d.pending.some(p => p.actionId === 'review' && p.occurrence === 1));
      const sourceChatId = pending.trace.find(op => op.kind === 'agent')?.attempts.at(-1)?.chatId;
      if (!sourceChatId) throw new Error('Missing confirmed draft attempt');
      const before = await fixture.client.getMessages(sourceChatId);
      if (change === 'reloaded') {
        await fixture.client.reloadChat(sourceChatId);
        const after = await fixture.client.getMessages(sourceChatId);
        expect(after.transcriptViewId).not.toBe(before.transcriptViewId);
      } else {
        const beforeChat = (await fixture.client.getChatSnapshot(sourceChatId)).chat;
        const projectPath = join(fixture.executionDirs.project, 'relocated');
        await mkdir(projectPath);
        expect(await fixture.client.updateProjectPath({ chatId: sourceChatId, projectPath }))
          .toMatchObject({ success: true, projectPath });
        const after = await fixture.client.getMessages(sourceChatId);
        expect(after.transcriptViewId).toBe(before.transcriptViewId);
        const afterChat = (await fixture.client.getChatSnapshot(sourceChatId)).chat;
        expect(afterChat.agentOwnershipEpoch).toBe(beforeChat.agentOwnershipEpoch);
      }
      const chatIds = (await fixture.client.listChats()).sessions.map(chat => chat.id).sort();
      const mark = env.model.requests().length;
      await post('/runs/decide', { runId: run.runId, operationId: pending.pending[0].operationId,
        choice: 'revise', fields: { feedback: 'STALE_EDITS' }, requestId: crypto.randomUUID() });
      const refused = await waitForRunDetail(fixture, run.runId, d =>
        d.trace.some(op => op.kind === 'fork' && op.attempts.some(attempt => attempt.status === 'failed')));
      const fork = refused.trace.find(op => op.kind === 'fork');
      expect(fork?.attempts).toHaveLength(1);
      expect(fork?.attempts[0].status).toBe('failed');
      expect(fork?.attempts[0].reason).toContain('The dispatch was refused');
      expect(fork?.attempts[0].reason).toContain(change === 'reloaded' ? 'view changed' : 'approved executor and project path');
      expect(fork?.attempts[0].chatId).toBeUndefined();
      expect((await fixture.client.listChats()).sessions.map(chat => chat.id).sort()).toEqual(chatIds);
      expect(env.model.requestsSince(mark)).toHaveLength(0);
      expect(refused.run.status).toBe('needs-attention');
      expect(refused.pending).toEqual([]);
      expect(refused.budget.launchesUsed).toBe(2);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: { ...env.serverEnvironment, GARCON_WORKFLOW_LIVE: '1' } });
  } finally {
    env.dispose();
  }
}, 150_000);
