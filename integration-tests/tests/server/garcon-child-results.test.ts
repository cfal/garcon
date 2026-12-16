import { admission, childResult, enableAgentScripts } from '../../support/agent-scripts.js';
import { describe, expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { ChatRegistrySnapshot } from '../../support/persisted-chat.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

async function acknowledgmentFinished(fixture: IntegrationFixture, chatId: string, content: string, afterIndex: number): Promise<void> {
  await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === content),
    'acknowledgment reply', { afterIndex },
  );
  await fixture.client.waitForEventCount(
    (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished' && event.chatId === chatId,
    2, 'acknowledgment turn finished', { afterIndex },
  );
}

describe('delegated snapshot turns and results', () => {
  const delegationRules = { start_chat: 'allow', change_target: 'allow', copy_history: 'allow', resume_chat: 'allow' } as const;

  for (const interruption of ['user-stop', 'chat-deleted'] as const) test(`reports ${interruption} for the exact delegated child turn`, async () => {
    await withIntegrationFixture(`child-result-${interruption}`, async (fixture) => {
      await enableAgentScripts(fixture, delegationRules);
      const agent = fixture.directAgents.openAiResponses;
      const model = fixture.fakeProviders.openAiResponses;
      const parent = fixture.newChatId();
      const initial = model.holdNext({ lastUserText: 'Delegate the synthetic interruptible task.' });
      const child = model.holdNext({ lastUserText: 'Keep the synthetic child active.' });
      const ack = model.holdNext({ lastUserTextIncludes: '<garcon-script-result>' });
      const terminal = model.holdNext({ lastUserTextIncludes: '<garcon-child-result>' });
      const cursor = fixture.client.markEvents();
      await fixture.client.startDirectChat({ chatId: parent, projectPath: fixture.dirs.project, content: 'Delegate the synthetic interruptible task.', agent });
      await initial.received;
      initial.releaseText(`<garcon-script>return start_chat("Keep the synthetic child active.", ref="interruption", agent_id="${agent.agentId}", provider_id="${agent.provider.providerId}", model="${agent.provider.model}", notify=True)</garcon-script>`);
      const admitted = admission((await ack.received).lastUserText, 'interruption');
      await child.received;
      await ack.received;
      ack.releaseText('Synthetic interruption admission observed.');
      await acknowledgmentFinished(fixture, parent, 'Synthetic interruption admission observed.', cursor);
      await Promise.all([
        child.expectAbort(),
        interruption === 'chat-deleted'
          ? fixture.client.deleteChat(admitted.chatId)
          : fixture.client.stopChat({ chatId: admitted.chatId, clientRequestId: 'synthetic-stop' }),
      ]);
      const interrupted = childResult((await terminal.received).lastUserText);
      expect(interrupted).toMatchObject({ ...admitted, status: 'interrupted', reason: interruption, output: { availability: 'unavailable', reason: 'no-final-response' } });
      terminal.releaseText('Synthetic interruption observed.');
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Synthetic interruption observed.'),
        'child interruption result consumed', { afterIndex: cursor },
      );
      expect(userContents((await fixture.client.getMessages(parent)).messages)).toEqual(['Delegate the synthetic interruptible task.']);
      expect((await fixture.client.listChats()).sessions.some((chat) => chat.id === admitted.chatId)).toBe(interruption === 'user-stop');
    });
  }, 60_000);

  test('restart preserves the child but loses its pending callback without replaying either turn', async () => {
    await withIntegrationFixture('child-pending-result-restart', async (fixture) => {
      await enableAgentScripts(fixture, delegationRules);
      const agent = fixture.directAgents.openAiResponses;
      const model = fixture.fakeProviders.openAiResponses;
      const parent = fixture.newChatId();
      const initial = model.holdNext({ lastUserText: 'Start the synthetic pending task.' });
      const child = model.holdNext({ lastUserText: 'Keep the synthetic child pending.' });
      const ack = model.holdNext({ lastUserTextIncludes: '<garcon-script-result>' });
      const cursor = fixture.client.markEvents();
      await fixture.client.startDirectChat({ chatId: parent, projectPath: fixture.dirs.project, content: 'Start the synthetic pending task.', agent });
      await initial.received;
      initial.releaseText(`<garcon-script>return start_chat("Keep the synthetic child pending.", ref="pending", title="Synthetic pending child", agent_id="${agent.agentId}", provider_id="${agent.provider.providerId}", model="${agent.provider.model}", notify=True)</garcon-script>`);
      const admitted = admission((await ack.received).lastUserText, 'pending');
      await child.received;
      ack.releaseText('Pending admission observed.');
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Pending admission observed.'),
        'pending acknowledgment consumed', { afterIndex: cursor },
      );
      const requestCount = model.requests().length;
      await Promise.all([child.expectAbort(), fixture.restartGarcon()]);
      expect(model.requests()).toHaveLength(requestCount);
      expect((await fixture.client.getChatSnapshot(admitted.chatId)).chat.title).toBe('Synthetic pending child');
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === admitted.chatId)?.parentChatId)
        .toEqual(parent);
      const next = model.holdNext({ lastUserTextIncludes: 'Fresh turn after restart.' });
      const nextCursor = fixture.client.markEvents();
      const fresh = await fixture.client.runDirectChat({ chatId: admitted.chatId, content: 'Fresh turn after restart.', agent });
      await next.received;
      next.releaseText('Fresh result has no recovered callback.');
      await fixture.client.waitForTurnTerminal(admitted.chatId, fresh.turnId!, { afterIndex: nextCursor });
      const notices = messagesOfType((await fixture.client.getMessages(parent)).messages, 'transcript-notice')
        .filter((notice) => notice.detail?.type === 'script-outcome');
      expect(notices.map((notice) => notice.detail)).toMatchObject([{ requestViewId: admitted.requestViewId, requestOrdinal: admitted.requestOrdinal, status: 'ok', effectCount: 1 }]);
      expect(model.requests()).toHaveLength(requestCount + 1);
    });
  }, 60_000);

  for (const crossAgent of [false, true]) test(`${crossAgent ? 'cross-agent' : 'same-agent'} snapshot child resumes and reports exact turns`, async () => {
    await withIntegrationFixture(`child-results-${crossAgent}`, async (fixture) => {
      await enableAgentScripts(fixture, delegationRules);
      const parentAgent = fixture.directAgents.openAiResponses;
      const childAgent = crossAgent ? fixture.directAgents.openAi : parentAgent;
      const parentModel = fixture.fakeProviders.openAiResponses;
      const childModel = crossAgent ? fixture.fakeProviders.openAi : parentModel;
      const parent = fixture.newChatId();
      const prompt = 'Review the synthetic snapshot.';
      const childPrompt = 'Inspect the copied discussion.';
      const carriedPrompt = '<carried-context version="3">\n'
        + '  <instructions>Previous conversation context follows. Continue from it without repeating it.</instructions>\n'
        + '  <transcript>\n    <user>Review the synthetic snapshot.</user>\n'
        + '    <assistant>Copied source conclusion.</assistant>\n  </transcript>\n</carried-context>\n\n'
        + childPrompt;
      const followup = 'Inspect the next synthetic revision.';
      const initial = parentModel.holdNext({ lastUserText: prompt });
      const child = childModel.holdNext({ lastUserText: carriedPrompt });
      const acknowledgment = parentModel.holdNext({ lastUserTextIncludes: '<garcon-script-result>' });
      const result = parentModel.holdNext({ lastUserTextIncludes: '<garcon-child-result>' });
      const cursor = fixture.client.markEvents();
      await fixture.client.startDirectChat({ chatId: parent, projectPath: fixture.dirs.project, content: prompt, agent: parentAgent });
      await initial.received;
      initial.releaseText(`Copied source conclusion.\n<garcon-script>return start_chat("${childPrompt}", ref="snapshot", copy_history=True, title="Synthetic snapshot review", agent_id="${childAgent.agentId}", provider_id="${childAgent.provider.providerId}", model="${childAgent.provider.model}", notify=True)</garcon-script>`);
      const admitted = admission((await acknowledgment.received).lastUserText, 'snapshot');
      const request = await child.received;
      expect(request.lastUserText).toBe(carriedPrompt);
      const serialized = JSON.stringify(request.body);
      expect(serialized).toContain(prompt);
      expect(serialized).toContain('Copied source conclusion.');
      expect(serialized).not.toContain('Later parent output.');
      expect(serialized.split(childPrompt)).toHaveLength(2);
      expect((await fixture.client.getChatSnapshot(admitted.chatId)).chat.title).toBe('Synthetic snapshot review');
      acknowledgment.releaseText('Later parent output.');
      child.releaseText('Only the new child answer.');
      const completed = childResult((await result.received).lastUserText);
      expect(completed).toMatchObject({ ...admitted, status: 'completed', output: { availability: 'available', text: 'Only the new child answer.', completeness: 'complete' } });
      const resumedChild = childModel.holdNext({ lastUserText: followup });
      const resumeAck = parentModel.holdNext({ lastUserTextIncludes: '<garcon-script-result>' });
      const resumeResult = parentModel.holdNext({ lastUserTextIncludes: '<garcon-child-result>' });
      result.releaseText(`<garcon-script>return resume_chat("${admitted.chatId}", "${followup}", ref="followup", notify=True)</garcon-script>`);
      const resumed = admission((await resumeAck.received).lastUserText, 'followup', 'resume_chat');
      expect(resumed).toMatchObject({ kind: 'resume_chat', chatId: admitted.chatId });
      expect((await resumedChild.received).lastUserText).toBe(followup);
      resumeAck.releaseText('Resume admission received.');
      resumedChild.releaseText('Only the resumed answer.');
      const resumedResult = childResult((await resumeResult.received).lastUserText);
      expect(resumedResult).toMatchObject({ ...resumed, status: 'completed', output: { text: 'Only the resumed answer.' } });
      resumeResult.releaseText('Resume completion received.');
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Resume completion received.'),
        'resume completion acknowledged', { afterIndex: cursor },
      );
      const parentHistory = await fixture.client.getMessages(parent);
      expect(userContents(parentHistory.messages)).toEqual([prompt]);
      const childHistory = await fixture.client.getMessages(admitted.chatId);
      expect(userContents(childHistory.messages)).toEqual([prompt, childPrompt, followup]);
      const beforeRestart = childHistory.messages;
      const persisted: ChatRegistrySnapshot = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
      expect(persisted.sessions[admitted.chatId]?.preambleSelection).toEqual({ revision: 0, orderedPreambleIds: [] });
      const requestCount = childModel.requests().length;
      await fixture.restartGarcon();
      expect((await fixture.client.getChatSnapshot(admitted.chatId)).chat.title).toBe('Synthetic snapshot review');
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === admitted.chatId)?.parentChatId)
        .toEqual(parent);
      await fixture.client.deleteChat(parent);
      expect((await fixture.client.getMessages(admitted.chatId)).messages).toEqual(beforeRestart);
      expect(childModel.requests()).toHaveLength(requestCount);
    });
  }, 60_000);
});
