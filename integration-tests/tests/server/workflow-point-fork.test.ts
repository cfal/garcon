import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import { mkdir, realpath, symlink, writeFile } from 'node:fs/promises';
import { join, sep } from 'node:path';
import type {
  SidebarAttemptLink, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRetryRequest, WorkflowRunResponse,
} from '../../../contract/workflow-types.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import {
  persistedAgentSessionId, relocatedClaudeProfile,
} from '../../support/claude-relocated-profile.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { saveWorkflowSource, sidebarRun, waitForRunDetail } from '../../support/workflow-runs.js';
import { WORKFLOW_REVIEW_STARTER } from '../../../web/src/lib/workflows/simulation/workflow-presets.js';

const entry = 'review.py';

test.each([
  ['canonical', ''],
  ['alias', ''],
  ['trailing-slash', ''],
  ['canonical', ' through a relocated CLI profile'],
] as const)('each review forks the chosen completion in the approved %s folder%s', async (spelling, variant) => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    const serverEnvironment = { ...env.serverEnvironment };
    const profile = variant ? relocatedClaudeProfile(serverEnvironment) : null;
    await withIntegrationFixture(`workflow-point-fork-${spelling}${variant ? '-relocated-profile' : ''}`, async fixture => {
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
      const topic = 'Synthetic release topic';
      const previewRequest: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: WORKFLOW_REVIEW_STARTER } }),
        inputs: { topic }, budget: { maxLaunches: 3 },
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
        const review = detail.pending.find(p => p.actionId === 'review');
        expect(review?.prompt).toContain(`DRAFT_POINT_${index}`);
        return detail;
      };
      let current = await pendingReview(0);
      const firstRequests = env.model.requests();
      expect(firstRequests).toHaveLength(1);
      expect(claudeModelInputText(firstRequests[0])).toContain(topic);
      const chats = new Set<string>();
      const expectedLinks: SidebarAttemptLink[] = [];
      const forkPoints: string[] = [];
      const expectSidebar = async (status: 'awaiting-decision' | 'completed') => {
        const entry = await sidebarRun(fixture.client, run.runId);
        expect(entry).toMatchObject({
          runId: run.runId,
          status,
          hasUnresolvedAttempts: false,
          linksTruncated: false,
          attention: status === 'completed'
            ? { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 }
            : { running: 0, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
        });
        expect(entry.links).toEqual([...expectedLinks]);
      };
      for (const pass of [0, 1]) {
        const parent = current.trace.find(op => pass === 0 ? op.kind === 'agent' : op.kind === 'fork' && op.occurrence === pass);
        const parentAttempt = parent?.attempts.at(-1);
        const chatId = parentAttempt?.chatId;
        if (!parent || !parentAttempt || !chatId) throw new Error('Missing confirmed draft attempt');
        expect((await fixture.client.getChatSnapshot(chatId)).chat.projectPath).toBe(canonicalProjectPath);
        expect(parent.result).toMatchObject({ text: `DRAFT_POINT_${pass}` });
        chats.add(chatId);
        if (pass === 0) {
          expectedLinks.unshift({ operationId: parent.id, attempt: parentAttempt.number, chatId, attemptCount: 1 });
          await expectSidebar('awaiting-decision');
        }
        env.model.scriptTurn([claudeText(`UNRELATED_REPLY_${pass}`)]);
        const other = await fixture.client.runChat({
          chatId, command: `UNRELATED_INPUT_${pass}`, clientMessageId: crypto.randomUUID(), clientRequestId: crypto.randomUUID(),
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, other.turnId)).type).toBe('agent-run-finished');
        const mark = env.model.requests().length;
        env.model.scriptTurn([claudeText(`DRAFT_POINT_${pass + 1}`)]);
        const answer = { runId: run.runId, operationId: current.pending[0].operationId, choice: 'changes_requested',
          fields: { feedback: `EDITS_FOR_PASS_${pass}` }, requestId: crypto.randomUUID() };
        await post('/runs/decide', answer);
        await post('/runs/decide', answer);
        current = await pendingReview(pass + 1);
        const child = current.trace.find(op => op.kind === 'fork' && op.occurrence === pass + 1);
        expect(child?.forkFrom).toBe(parent.id);
        expect(child?.attempts).toHaveLength(1);
        const childAttempt = child?.attempts[0];
        const childId = childAttempt?.chatId;
        if (!child || !childAttempt || !childId) throw new Error('Missing confirmed point fork');
        expect((await fixture.client.getChatSnapshot(childId)).chat.projectPath).toBe(canonicalProjectPath);
        expect(chats.has(childId)).toBe(false);
        chats.add(childId);
        expectedLinks.unshift({ operationId: child.id, attempt: childAttempt.number, chatId: childId, attemptCount: 1 });
        await expectSidebar('awaiting-decision');
        const requests = env.model.requestsSince(mark);
        expect(requests).toHaveLength(1);
        const input = claudeModelInputText(requests[0]);
        for (let earlier = 0; earlier <= pass; earlier++) {
          expect(input).toContain(`DRAFT_POINT_${earlier}`);
          expect(input).not.toContain(`UNRELATED_INPUT_${earlier}`);
          expect(input).not.toContain(`UNRELATED_REPLY_${earlier}`);
        }
        expect(input).toContain(`EDITS_FOR_PASS_${pass}`);
        if (profile) {
          const parent = await fixture.client.getMessages(chatId);
          expect(userContents(parent.messages)).toContain(`UNRELATED_INPUT_${pass}`);
          expect(assistantContents(parent.messages)).toContain(`UNRELATED_REPLY_${pass}`);
          const parentEntries = await profile.transcript(
            await persistedAgentSessionId(fixture.dirs, chatId));
          const childSessionId = await persistedAgentSessionId(fixture.dirs, childId);
          const childEntries = await profile.transcript(childSessionId);
          const point = parentEntries.find(entry => entry.type === 'assistant'
            && JSON.stringify(entry.message).includes(`DRAFT_POINT_${pass}`))?.uuid;
          if (typeof point !== 'string') throw new Error('Missing native checkpoint reply.');
          forkPoints.push(point);
          expect(childEntries.map(entry => entry.sessionId)).toContain(childSessionId);
          expect(childEntries.every(entry => entry.sessionId === undefined || entry.sessionId === childSessionId)).toBe(true);
          const childHistory = JSON.stringify(childEntries);
          expect(childHistory).toContain(`DRAFT_POINT_${pass}`);
          expect(childHistory).not.toContain(`UNRELATED_INPUT_${pass}`);
          expect(childHistory).not.toContain(`UNRELATED_REPLY_${pass}`);
        }
      }
      await post('/runs/decide', { runId: run.runId, operationId: current.pending[0].operationId,
        choice: 'approved', fields: {}, requestId: crypto.randomUUID() });
      const done = await waitForRunDetail(fixture, run.runId, d => d.run.status === 'completed');
      expect(done.result).toMatchObject({ text: 'DRAFT_POINT_2' });
      expect(chats.size).toBe(3);
      expect(done.budget).toEqual({ launchesUsed: 3, maxLaunches: 3 });
      await expectSidebar('completed');
      expect(expectedLinks.map(link => link.chatId)).toEqual([...chats].reverse());
      if (profile) {
        const chatList = [...chats];
        const sessions = await Promise.all(
          chatList.map(chatId => persistedAgentSessionId(fixture.dirs, chatId)));
        expect(await profile.launches()).toEqual([
          { resume: null, session: sessions[0], at: null, fork: false },
          { resume: sessions[0], session: sessions[1], at: forkPoints[0], fork: true },
          { resume: sessions[1], session: sessions[2], at: forkPoints[1], fork: true },
        ]);
        const [draft, review, revision] = await Promise.all(
          chatList.map(chatId => fixture.client.getMessages(chatId)));
        expect(userContents(draft.messages).filter(text => text === 'UNRELATED_INPUT_0')).toHaveLength(1);
        const draftReplies = assistantContents(draft.messages);
        expect(draftReplies.filter(text => text === 'DRAFT_POINT_0')).toHaveLength(1);
        expect(draftReplies.filter(text => text === 'UNRELATED_REPLY_0')).toHaveLength(1);
        expect(userContents(review.messages)).not.toContain('UNRELATED_INPUT_0');
        expect(userContents(review.messages).filter(text => text === 'UNRELATED_INPUT_1')).toHaveLength(1);
        expect(assistantContents(review.messages)).not.toContain('UNRELATED_REPLY_0');
        for (const later of ['UNRELATED_INPUT_0', 'UNRELATED_INPUT_1']) {
          expect(userContents(revision.messages)).not.toContain(later);
        }
      }
      env.model.assertSettled();
    }, {
      projectRoots: 'separate', serverEnvironment,
      ...(profile ? { prepareWorkspace: (dirs: { home: string }) => profile.install(dirs.home) } : {}),
    });
  } finally {
    env.dispose();
  }
}, 150_000);

test('an explicit retry after a failed fork CLI launch uses a fresh child at the original checkpoint', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    const serverEnvironment = { ...env.serverEnvironment };
    const profile = relocatedClaudeProfile(serverEnvironment, { failForksWithoutMarker: true });
    await withIntegrationFixture('workflow-point-fork-cli-retry', async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const feedback = 'RETRY_DISTINCT_FEEDBACK';
      const previewRequest: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: WORKFLOW_REVIEW_STARTER } }),
        inputs: { topic: 'Synthetic fork retry topic' }, budget: { maxLaunches: 3 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', previewRequest);
      env.model.scriptTurn([claudeText('DRAFT_RETRY_0')]);
      const { run } = await post<WorkflowRunResponse>('/runs', {
        ...previewRequest, previewDigest: preview.previewDigest, confirmBypass: preview.requiresBypassConfirmation,
        requestId: crypto.randomUUID(),
      });
      const firstReview = await waitForRunDetail(fixture, run.runId, d =>
        d.pending.some(p => p.actionId === 'review' && p.occurrence === 1));
      const sourceOperation = firstReview.trace.find(op => op.kind === 'agent');
      const sourceChatId = sourceOperation?.attempts[0]?.chatId;
      if (!sourceOperation || !sourceChatId) throw new Error('Missing draft attempt');
      const sourceSessionId = await persistedAgentSessionId(fixture.dirs, sourceChatId);
      const mark = env.model.requests().length;
      await post('/runs/decide', {
        runId: run.runId, operationId: firstReview.pending[0].operationId,
        choice: 'changes_requested', fields: { feedback }, requestId: crypto.randomUUID(),
      });
      const failed = await waitForRunDetail(fixture, run.runId, d =>
        d.trace.some(op => op.kind === 'fork' && op.attempts.some(a => a.status !== 'pending' && a.status !== 'running')));
      expect(failed.run.status).toBe('needs-attention');
      expect(failed.budget).toEqual({ launchesUsed: 2, maxLaunches: 3 });
      const fork = failed.trace.find(op => op.kind === 'fork');
      if (!fork) throw new Error('Missing fork operation');
      expect(fork).toMatchObject({ status: 'failed', forkFrom: sourceOperation.id });
      expect(fork.attempts).toHaveLength(1);
      const failedAttempt = fork.attempts[0];
      expect(failedAttempt).toMatchObject({ number: 1, status: 'failed', canRetry: true });
      const failedChatId = failedAttempt.chatId;
      if (!failedChatId) throw new Error('Missing failed child chat');
      const failedTurn = await fixture.client.waitForTurnTerminal(failedChatId);
      if (failedTurn.type !== 'agent-run-failed') throw new Error('Expected the forked turn to fail');
      expect(failedAttempt.reason).toBe(`PROVIDER_FAILURE: ${failedTurn.error}`);
      expect(failedChatId).not.toBe(sourceChatId);
      expect(env.model.requestsSince(mark)).toHaveLength(0);
      const failedForkLaunches = (await profile.launches()).filter(l => l.fork);
      expect(failedForkLaunches).toHaveLength(1);
      expect(failedForkLaunches[0]).toMatchObject({ resume: sourceSessionId, at: expect.any(String), fork: true });
      expect(failedForkLaunches[0].session).not.toBe(sourceSessionId);

      await writeFile(profile.forkMarker, 'ready\n');
      env.model.scriptTurn([claudeText('DRAFT_RETRY_1')]);
      const retried = await post<WorkflowRunResponse>('/runs/retry', {
        runId: run.runId, operationId: fork.id, attempt: 1, requestId: crypto.randomUUID(),
      } satisfies WorkflowRetryRequest);
      expect(retried.run.runId).toBe(run.runId);
      const revised = await waitForRunDetail(fixture, run.runId, d =>
        d.pending.some(p => p.actionId === 'review' && p.occurrence === 2)
        || d.trace.some(op => op.id === fork.id && op.attempts.some(a =>
          a.number === 2 && (a.status === 'failed' || a.status === 'unknown'))));
      const retriedFork = revised.trace.find(op => op.id === fork.id);
      const attempts = retriedFork?.attempts ?? [];
      expect(attempts.map(a => [a.number, a.status])).toEqual([[1, 'failed'], [2, 'completed']]);
      expect(attempts[0].canRetry).toBeUndefined();
      expect(attempts[0].chatId).toBe(failedChatId);
      expect(attempts[1].canRetry).toBeUndefined();
      const retriedChatId = attempts[1].chatId;
      if (!retriedChatId) throw new Error('Missing retried child chat');
      expect(retriedChatId).not.toBe(failedChatId);
      expect(retriedChatId).not.toBe(sourceChatId);
      const revisedReview = revised.pending.find(p => p.actionId === 'review' && p.occurrence === 2);
      expect(revisedReview?.prompt).toContain('DRAFT_RETRY_1');
      if (!revisedReview) throw new Error('Missing second review decision');
      expect(revised.budget).toEqual({ launchesUsed: 3, maxLaunches: 3 });

      const forkRequests = env.model.requestsSince(mark);
      expect(forkRequests).toHaveLength(1);
      const input = claudeModelInputText(forkRequests[0]);
      expect(input).toContain('DRAFT_RETRY_0');
      expect(input).toContain(feedback);
      const retriedSessionId = await persistedAgentSessionId(fixture.dirs, retriedChatId);
      const forkLaunches = (await profile.launches()).filter(l => l.fork);
      expect(forkLaunches).toHaveLength(2);
      expect(forkLaunches[1]).toEqual({
        resume: sourceSessionId, session: retriedSessionId, at: failedForkLaunches[0].at, fork: true,
      });
      expect(forkLaunches[1].session).not.toBe(failedForkLaunches[0].session);

      await post('/runs/decide', {
        runId: run.runId, operationId: revisedReview.operationId,
        choice: 'approved', fields: {}, requestId: crypto.randomUUID(),
      });
      const done = await waitForRunDetail(fixture, run.runId, d =>
        d.run.status === 'completed' || d.run.status === 'needs-attention');
      expect(done.run.status).toBe('completed');
      expect(done.result).toMatchObject({ chat_id: retriedChatId, text: 'DRAFT_RETRY_1' });
      expect(done.budget).toEqual({ launchesUsed: 3, maxLaunches: 3 });
      env.model.assertSettled();
    }, {
      projectRoots: 'separate', serverEnvironment,
      prepareWorkspace: dirs => profile.install(dirs.home),
    });
  } finally {
    env.dispose();
  }
}, 150_000);

test('a workflow forks a journaled Haiku checkpoint into Sonnet after later source input and controller restart', async () => {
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
      expect(env.model.requests().at(-1)?.body.model).toContain('haiku');
      const data = `async def run(wf, inputs):
    point = await wf.checkpoint(inputs["source_chat"])
    await wf.ask("Fork the recorded point?", choices=[{"id": "yes"}], name="confirm")
    copied = await wf.fork(point, "Review the captured text.", name="reviewer",
        model=create_model_spec(executor_id="${fixture.client.executorId}", agent_id="claude", model="sonnet"))
    return {"chat_id": copied["chat_id"], "text": copied["text"]}
workflow(name="External checkpoint", inputs={"source_chat": "text"}, run=run)`;
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const intent: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, {
          entry, files: { [entry]: data }, semanticsVersion: WORKFLOW_SEMANTICS,
        }), inputs: { source_chat: sourceChatId }, budget: { maxLaunches: 1 },
        target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'claude' },
      };
      const preview = await post<WorkflowPreviewResponse>('/preview', intent);
      expect(preview.actions.find(a => a.actionId === 'reviewer')).toMatchObject({
        nativePointFork: true, executorId: fixture.client.executorId, agentId: 'claude', model: 'sonnet',
      });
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
      const childAttempt = child?.attempts[0];
      const childChatId = childAttempt?.chatId;
      if (!child || !childAttempt || !childChatId) throw new Error('Missing confirmed fork chat ID');
      expect(childChatId).not.toBe(sourceChatId);
      expect(child?.forkFrom).toBe(captured?.id);
      expect(done.result).toEqual({ chat_id: childChatId, text: 'SYNTHETIC_FORK_REPLY' });
      expect(done.budget.launchesUsed).toBe(1);
      const sidebarEntry = await sidebarRun(fixture.client, run.runId);
      expect(sidebarEntry).toMatchObject({
        runId: run.runId,
        status: 'completed',
        attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
        hasUnresolvedAttempts: false,
        linksTruncated: false,
      });
      expect(sidebarEntry.links).toEqual([{
        operationId: child.id,
        attempt: childAttempt.number,
        chatId: childChatId,
        attemptCount: 1,
      }]);
      expect(sidebarEntry.links.some(link => link.chatId === sourceChatId)).toBe(false);
      expect(sidebarEntry.definitionId).toBe(intent.source.published.definitionId);
      expect(sidebarEntry).toMatchObject({ childChatIds: [childChatId], ownedChatIds: [childChatId] });
      const requests = env.model.requestsSince(mark);
      expect(requests).toHaveLength(1);
      expect((await fixture.client.getChatSnapshot(sourceChatId)).chat.model).toBe('haiku');
      expect((await fixture.client.getChatSnapshot(childChatId)).chat).toMatchObject({ agentId: 'claude', model: 'sonnet' });
      expect(requests[0].body.model).toContain('sonnet');
      const content = claudeModelInputText(requests[0]);
      expect(content).toContain(first);
      expect(content).not.toContain('SYNTHETIC_LATER_INPUT');
      expect(content).not.toContain('SYNTHETIC_LATER_RESPONSE');
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 120_000);

test.each([
  ['reloaded', 'view changed'],
  ['relocated', 'approved executor and project path'],
  ['rerouted', 'approved agent and model route'],
] as const)('a %s source refuses the point fork without a child, a first prompt or a fallback', async (change, reason) => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture(`workflow-point-fork-${change}`, async fixture => {
      const post = <T>(path: string, body: unknown) => fixture.client.post<T>('/api/v1/workflows' + path, body);
      const previewRequest: WorkflowPreviewRequest = {
        source: await saveWorkflowSource(fixture.client, { entry, semanticsVersion: WORKFLOW_SEMANTICS, files: { [entry]: WORKFLOW_REVIEW_STARTER } }),
        inputs: { topic: 'Synthetic release topic' }, budget: { maxLaunches: 3 },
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
        if (change === 'rerouted') {
          const model = beforeChat.model === 'haiku' ? 'sonnet' : 'haiku';
          await fixture.client.patch('/api/v1/chats/model', { chatId: sourceChatId, model });
          expect((await fixture.client.getChatSnapshot(sourceChatId)).chat.model).toBe(model);
        } else {
          const projectPath = join(fixture.executionDirs.project, 'relocated');
          await mkdir(projectPath);
          expect(await fixture.client.updateProjectPath({ chatId: sourceChatId, projectPath }))
            .toMatchObject({ success: true, projectPath });
        }
        const after = await fixture.client.getMessages(sourceChatId);
        expect(after.transcriptViewId).toBe(before.transcriptViewId);
        const afterChat = (await fixture.client.getChatSnapshot(sourceChatId)).chat;
        expect(afterChat.agentOwnershipEpoch).toBe(beforeChat.agentOwnershipEpoch);
      }
      const chatIds = (await fixture.client.listChats()).sessions.map(chat => chat.id).sort();
      const mark = env.model.requests().length;
      await post('/runs/decide', { runId: run.runId, operationId: pending.pending[0].operationId,
        choice: 'changes_requested', fields: { feedback: 'STALE_EDITS' }, requestId: crypto.randomUUID() });
      const refused = await waitForRunDetail(fixture, run.runId, d =>
        d.trace.some(op => op.kind === 'fork' && op.attempts.some(attempt => attempt.status === 'failed')));
      const fork = refused.trace.find(op => op.kind === 'fork');
      expect(fork?.attempts).toHaveLength(1);
      expect(fork?.attempts[0].status).toBe('failed');
      expect(fork?.attempts[0].reason).toContain('The dispatch was refused');
      expect(fork?.attempts[0].reason).toContain(reason);
      expect(fork?.attempts[0].chatId).toBeUndefined();
      expect((await fixture.client.listChats()).sessions.map(chat => chat.id).sort()).toEqual(chatIds);
      expect(env.model.requestsSince(mark)).toHaveLength(0);
      expect(refused.run.status).toBe('needs-attention');
      expect(refused.pending).toEqual([]);
      expect(refused.budget.launchesUsed).toBe(2);
      const sourceOperation = refused.trace.find(op => op.kind === 'agent');
      const sourceAttempt = sourceOperation?.attempts.at(-1);
      if (!sourceOperation || !sourceAttempt) throw new Error('Missing completed draft operation');
      const sidebarEntry = await sidebarRun(fixture.client, run.runId);
      expect(sidebarEntry).toMatchObject({
        runId: run.runId,
        status: 'needs-attention',
        attention: { running: 0, awaitingDecision: 0, failed: 1, unknown: 0, budgetLimited: 0 },
        hasUnresolvedAttempts: false,
        linksTruncated: false,
      });
      expect(sidebarEntry.links).toEqual([{
        operationId: sourceOperation.id,
        attempt: sourceAttempt.number,
        chatId: sourceChatId,
        attemptCount: 1,
      }]);
      env.model.assertSettled();
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 150_000);
