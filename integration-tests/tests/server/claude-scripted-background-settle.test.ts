import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import {
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import {
  expectFinished,
  LIVE_TURN_TIMEOUT_MS,
  reloadUntilNativeContains,
  reloadUntilNativeHasRows,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';

describe('scripted Claude background settlement', () => {
  let environment: ScriptedClaudeTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  test('retains native cron requests and their results on reload', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const prompt = 'Schedule a synthetic review';
    const reply = 'Schedule checked';
    model.scriptTurn([claudeToolUse('toolu_discover_cron', 'ToolSearch', { query: 'select:CronCreate,CronList' })]);
    model.scriptTurn([claudeToolUse('toolu_create', 'CronCreate', { cron: '0 9 1 1 *', prompt: 'Review fixture', recurring: false })]);
    model.scriptTurn([claudeToolUse('toolu_list', 'CronList', {})]);
    model.scriptTurn([claudeText(reply)]);
    await withIntegrationFixture('claude-scripted-cron', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
      const live = await fixture.client.getMessages(chatId);
      const reloaded = await reloadUntilNativeHasRows(fixture, chatId, (rows) => (
        assistantContents(rows).includes(reply)
        && messagesOfType(rows, 'schedule-tool-use').some((row) => row.toolId === 'toolu_list')
        && messagesOfType(rows, 'tool-result').some((row) => row.toolId === 'toolu_create')
      ), 'the cron list request, creation result, and final reply');
      for (const { messages } of [live, reloaded]) {
        expect(messagesOfType(messages, 'schedule-tool-use')).toMatchObject([
          { toolId: 'toolu_create', nativeName: 'CronCreate', request: { action: 'cron', expression: '0 9 1 1 *', prompt: 'Review fixture', recurring: false } },
          { toolId: 'toolu_list', nativeName: 'CronList', request: { action: 'list' } },
        ]);
        const result = messagesOfType(messages, 'tool-result').find(row => row.toolId === 'toolu_create');
        expect(result).toMatchObject({ isError: false, content: { toolUseResult: { id: expect.any(String), recurring: false } } });
      }
      model.assertSettled();
    }, { serverEnvironment });
  }, 120_000);

  test('keeps a rejected TaskStop paired with its target on live delivery and native reload', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const prompt = 'Check the synthetic task';
    const reply = 'No such task';
    model.scriptTurn([claudeToolUse('toolu_discover_stop', 'ToolSearch', { query: 'select:TaskStop' })]);
    model.scriptTurn([claudeToolUse('toolu_stop', 'TaskStop', { task_id: 'missing-job' })]);
    model.scriptTurn([claudeText(reply)]);
    await withIntegrationFixture('claude-scripted-task-stop', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
      const live = await fixture.client.getMessages(chatId);
      const reloaded = await reloadUntilNativeHasRows(fixture, chatId, (rows) => (
        assistantContents(rows).includes(reply)
        && messagesOfType(rows, 'background-task-tool-use').some((row) => row.toolId === 'toolu_stop')
        && messagesOfType(rows, 'tool-result').some((row) => row.toolId === 'toolu_stop')
      ), 'the TaskStop request, paired result, and final reply');
      for (const { messages } of [live, reloaded]) {
        expect(messagesOfType(messages, 'background-task-tool-use')).toMatchObject([
          { toolId: 'toolu_stop', action: 'stop', taskId: 'missing-job' },
        ]);
        expect(messagesOfType(messages, 'tool-result').find(row => row.toolId === 'toolu_stop')?.isError).toBe(true);
      }
      model.assertSettled();
    }, { serverEnvironment });
  }, 120_000);

  test('keeps fork internals out of the main transcript through peer and task continuations', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = 'Synthetic fork parent prompt';
    const launched = 'Synthetic parent launched';
    const peer = 'Synthetic fork peer message';
    const peerReply = 'Synthetic parent peer reply';
    const settled = 'Synthetic parent settled';
    const childText = 'Synthetic child private text';
    const childReport = 'Synthetic child private report';
    const childGate = Promise.withResolvers<void>();
    const reportGate = Promise.withResolvers<void>();
    const requestStart = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_fork_parent', 'Agent', {
        subagent_type: 'fork', description: 'Synthetic fork', prompt: 'Synthetic fork directive',
      }),
    ]);
    for (let index = 0; index < 6; index += 1) {
      testEnvironment.model.scriptTurn(async (request) => {
        const messages = JSON.stringify(request.body.messages);
        if (messages.includes('<fork-boilerplate>')) {
          if (!messages.includes('toolu_fork_bash')) {
            await childGate.promise;
            return [claudeText(childText), claudeToolUse('toolu_fork_bash', 'Bash', {
              command: 'printf synthetic-child-output',
            })];
          }
          if (!messages.includes('toolu_fork_peer')) {
            return [claudeToolUse('toolu_fork_peer', 'SendMessage', {
              to: 'main', message: peer, summary: 'Synthetic peer update',
            })];
          }
          await reportGate.promise;
          return [claudeText(childReport)];
        }
        if (request.lastUserText.includes('<task-notification>')) return [claudeText(settled)];
        return [claudeText(request.lastUserText.includes(peer) ? peerReply : launched)];
      });
    }

    try {
      await withIntegrationFixture('claude-scripted-fork-continuations', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(liveClaudeStartRequest({
          chatId, projectPath: fixture.dirs.project, command: prompt, permissionMode: 'bypassPermissions',
        }));
        for (const [reply, gate] of [[launched, childGate], [peerReply, reportGate]] as const) {
          await fixture.client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages'
              && event.chatId === chatId && event.messages.some((entry) =>
                entry.message.type === 'assistant-message' && entry.message.content === reply),
            'synthetic parent response', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
          );
          expect(fixture.client.eventsSince(cursor)).not.toContainEqual(expect.objectContaining({
            type: 'agent-run-finished', chatId, turnId: turn.turnId,
          }));
          gate.resolve();
        }
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: settled, afterIndex: cursor });
        const live = await fixture.client.getMessages(chatId);
        expect(assistantContents(live.messages)).toEqual([launched, peerReply, settled]);
        expect(userContents(live.messages)).toEqual([prompt]);
        expect(messagesOfType(live.messages, 'task-tool-use')).toContainEqual(expect.objectContaining({
          toolId: 'toolu_fork_parent', subagentType: 'fork',
        }));
        expect(messagesOfType(live.messages, 'bash-tool-use')).toEqual([]);
        expect(messagesOfType(live.messages, 'tool-result').map((message) => message.toolId))
          .not.toContain('toolu_fork_bash');
        expect(messagesOfType(live.messages, 'tool-result').map((message) => message.toolId))
          .not.toContain('toolu_fork_peer');
        await reloadUntilNativeContains(fixture, chatId, settled);
        const reloaded = await fixture.client.getMessages(chatId);
        expect(assistantContents(reloaded.messages)).toEqual(assistantContents(live.messages));
        expect(userContents(reloaded.messages)).toEqual([prompt]);
        const parentRequests = testEnvironment.model.requestsSince(requestStart)
          .filter((request) => !JSON.stringify(request.body.messages).includes('<fork-boilerplate>'));
        expect(parentRequests.some((request) => request.lastUserText.includes(peer))).toBe(true);
        expect(parentRequests.some((request) => request.lastUserText.includes('<task-notification>'))).toBe(true);
        testEnvironment.model.assertSettled();
      }, { serverEnvironment: testEnvironment.serverEnvironment });
    } finally {
      childGate.resolve();
      reportGate.resolve();
    }
  }, 60_000);

  test('settles background work before queued input and preserves continuation output on reload', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('BG_SETTLE_PROMPT');
    const launched = marker('BG_SETTLE_LAUNCHED');
    const finished = marker('BG_SETTLE_FINISHED');
    const successorPrompt = marker('BG_SETTLE_SUCCESSOR_PROMPT');
    const successorReply = marker('BG_SETTLE_SUCCESSOR_REPLY');
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_bg_settle', 'Bash', {
        command: 'sleep 1',
        run_in_background: true,
      }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(launched)]);
    testEnvironment.model.scriptTurn((request) => {
      const messages = JSON.stringify(request.body.messages);
      expect(messages).toContain(launched);
      expect(messages).toContain('<task-notification>');
      return [claudeText(finished)];
    });
    testEnvironment.model.scriptTurn([claudeText(successorReply)]);

    await withIntegrationFixture('claude-scripted-background-settle', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage =>
          event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some((entry) =>
            entry.message.type === 'assistant-message'
            && entry.message.content.includes(launched)),
        'scripted Claude background launch response',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(fixture.client.eventsSince(cursor)).not.toContainEqual(expect.objectContaining({
        type: 'agent-run-finished',
        chatId,
        turnId: turn.turnId,
      }));

      const queueCursor = fixture.client.markEvents();
      const queued = await fixture.client.enqueueNew(chatId, successorPrompt);
      expect(queued.control.queue.entries.map((entry) => entry.content)).toEqual([
        successorPrompt,
      ]);
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: finished,
        afterIndex: cursor,
      });
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const successorInput = await fixture.client.waitForCommittedUserInput(
        chatId,
        successorPrompt,
        { afterIndex: queueCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex: fixture.client.events().lastIndexOf(successorInput) + 1,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const live = await fixture.client.getMessages(chatId);
      const assistant = assistantContents(live.messages);
      const launchedIndex = assistant.findIndex((content) => content.includes(launched));
      const finishedIndex = assistant.findIndex((content) => content.includes(finished));
      const successorIndex = assistant.findIndex((content) => content.includes(successorReply));
      expect(launchedIndex).toBeGreaterThanOrEqual(0);
      expect(finishedIndex).toBeGreaterThan(launchedIndex);
      expect(successorIndex).toBeGreaterThan(finishedIndex);
      expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
      expect((await fixture.client.ping()).processing).toEqual({
        outcome: 'snapshot',
        chats: [],
      });
      expect(userContents(live.messages)).toEqual([prompt, successorPrompt]);
      const reloaded = await reloadUntilNativeHasRows(fixture, chatId, (rows) => (
        userContents(rows).includes(successorPrompt)
        && assistant.every((content) => assistantContents(rows).includes(content))
      ), 'the background continuation replies and queued successor');
      expect(userContents(reloaded.messages)).toEqual([prompt, successorPrompt]);
      expect(assistantContents(reloaded.messages)).toEqual(assistant);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);
});

function marker(label: string): string {
  return `SCRIPTED_CLAUDE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
