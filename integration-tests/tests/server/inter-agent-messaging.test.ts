import { enableAgentScripts, scriptResult, sendMessageScript, waitForScriptOutcome } from '../../support/agent-scripts.js';
import { describe, expect, test } from 'bun:test';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import {
  assistantContents,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { withTimeout } from '../../support/deferred.js';

describe('inter-agent messaging', () => {
  test('broadcasts the triggering assistant row before the disabled send outcome on both sockets', async () => {
    await withIntegrationFixture('inter-agent-message-disabled-order', async (fixture) => {
      await enableAgentScripts(fixture, { send_message: 'deny' });
      const observer = await fixture.connectObserver('disabled-send-order');
      const sockets = [fixture.client, observer].map((client) => ({
        client,
        cursor: client.markEvents(),
      }));
      const chatId = fixture.newChatId();
      const recipient = fixture.newChatId();
      const prompt = 'Send a message while inter-agent messaging is disabled.';
      const text = 'Attempting to send the message.';
      const body = 'This message should not be delivered.';
      const turn = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const denied = fixture.fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      try {
        const started = await fixture.client.startDirectChat({
          chatId,
          content: prompt,
          projectPath: fixture.dirs.project,
          agent: fixture.directAgents.openAi,
        });
        await turn.received;
        turn.releaseText(`${text}\n\n${sendMessageScript(recipient, body)}`);

        const observed = await Promise.all(sockets.map(async ({ client, cursor }) => {
          const terminal = await client.waitForTurnTerminal(chatId, started.turnId, { afterIndex: cursor });
          expect(terminal.type).toBe('agent-run-finished');
          await client.waitForEvent((event): event is ChatMessagesMessage => event.type === 'chat-messages'
            && event.chatId === chatId && event.messages.some(({ message }) => message.type === 'transcript-notice'
              && message.detail?.type === 'script-outcome'), 'denied send', { afterIndex: cursor });
          return client.eventsSince(cursor).filter((event): event is ChatMessagesMessage =>
            event.type === 'chat-messages' && event.chatId === chatId);
        }));
        const history = await fixture.client.getMessages(chatId);
        expect(history.hasMore).toBe(false);
        const trigger = history.messages.findIndex(({ message }) =>
          message.type === 'assistant-message' && message.content === text);
        const outcome = history.messages.findIndex(({ message }) =>
          message.type === 'transcript-notice' && message.detail?.type === 'script-outcome');
        expect(trigger).toBeGreaterThanOrEqual(0);
        expect(outcome).toBeGreaterThan(trigger);
        expect(history.messages[outcome]!.message).toMatchObject({
          detail: { status: 'error', code: 'PERMISSION_DENIED', effectCount: 0 },
        });

        const liveOrder = observed.map((frames) => frames.flatMap(({ messages }) =>
          messages.map(({ ordinal }) => ordinal)));
        const historyOrder = history.messages.map(({ ordinal }) => ordinal);
        expect(liveOrder, 'both sockets publish the triggering row before the disabled outcome')
          .toEqual([historyOrder, historyOrder]);
        for (const frames of observed) {
          let through = 0;
          for (const { transcriptViewId, firstOrdinal, lastOrdinal } of frames) {
            expect(transcriptViewId).toBe(history.transcriptViewId);
            expect(firstOrdinal, 'live frame ranges are contiguous').toBe(through + 1);
            expect(lastOrdinal).toBeGreaterThanOrEqual(firstOrdinal);
            through = lastOrdinal;
          }
          expect(through).toBe(history.lastOrdinal);
          expect(frames.flatMap(({ messages }) => messages)).toEqual(history.messages);
        }
        const receipt = await denied.received;
        const result = scriptResult(receipt.lastUserText);
        expect(result).toMatchObject({
          requestViewId: history.transcriptViewId, status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [],
        });
        expect(history.messages[outcome]!.message).toMatchObject({
          detail: { requestViewId: result.requestViewId, requestOrdinal: result.requestOrdinal },
        });
        const replyCursor = fixture.client.markEvents();
        expect(denied.releaseText('Synthetic denial acknowledged.')).toBe(true);
        const reply = await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: replyCursor });
        expect(reply.type).toBe('agent-run-finished');
        expect(reply.turnId).not.toBe(started.turnId);
      } finally {
        denied.releaseText('');
        turn.releaseText('');
      }
    });
  }, 120_000);

  test('broadcasts the triggering assistant row before the immediate self-send outcome', async () => {
    await withIntegrationFixture('inter-agent-message-self-send-order', async (fixture) => {
      await enableAgentScripts(fixture, { send_message: 'allow' });
      const chatId = fixture.newChatId();
      const prompt = 'Test the ordering of a message to this chat.';
      const text = 'Sending the message now.';
      const turn = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const cursor = fixture.client.markEvents();
      const started = await fixture.client.startDirectChat({
        chatId,
        content: prompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await turn.received;
      turn.releaseText(`${text}\n\n${sendMessageScript(chatId, 'Test message.')}`);

      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'transcript-notice'
            && message.detail?.type === 'script-outcome'),
        'self-send outcome',
        { afterIndex: cursor },
      );
      const rows = fixture.client.eventsSince(cursor).flatMap((event) => (
        event.type === 'chat-messages' && event.chatId === chatId ? event.messages : []
      ));
      const trigger = rows.findIndex(({ message }) => message.type === 'assistant-message' && message.content === text);
      const outcome = rows.findIndex(({ message }) => message.type === 'transcript-notice'
        && message.detail?.type === 'script-outcome');
      expect(trigger).toBeGreaterThanOrEqual(0);
      expect(outcome).toBeGreaterThan(trigger);
      expect(rows[outcome]!.ordinal).toBeGreaterThan(rows[trigger]!.ordinal);
      expect(rows[outcome]!.message).toMatchObject({
        detail: {
          type: 'script-outcome',
          status: 'error', code: 'INVALID_ARGUMENTS', effectCount: 0,
        },
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId, { afterIndex: cursor })).type)
        .toBe('agent-run-finished');
    });
  }, 120_000);

  test('routes an assistant command through a hidden target turn with durable audit notices', async () => {
    await withIntegrationFixture('inter-agent-message-hidden-turn', async (fixture) => {
      await enableAgentScripts(fixture, { send_message: 'allow' });
      const targetChatId = fixture.newChatId();
      const sourceChatId = fixture.newChatId();
      const targetPrompt = 'Prepare to receive an inter-agent message.';
      const sourcePrompt = 'Send the requested message.';
      const body = 'Coordinate the next verification pass.';
      const envelope = `<garcon-message from="${sourceChatId}">\n${body}\n</garcon-message>`;
      const command = sendMessageScript(targetChatId, body);

      const targetInitial = fixture.fakeProviders.openAi.holdNext({ lastUserText: targetPrompt });
      const targetStarted = await fixture.client.startDirectChat({
        chatId: targetChatId,
        content: targetPrompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await targetInitial.received;
      targetInitial.releaseText('Target ready.');
      expect((await fixture.client.waitForTurnTerminal(targetChatId, targetStarted.turnId)).type)
        .toBe('agent-run-finished');

      const sourceTurn = fixture.fakeProviders.openAi.holdNext({ lastUserText: sourcePrompt });
      const hiddenTargetTurn = fixture.fakeProviders.openAi.holdNext({ lastUserText: envelope });
      const eventCursor = fixture.client.markEvents();
      const sourceStarted = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: sourcePrompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await sourceTurn.received;
      sourceTurn.releaseText(command);

      const hiddenRequest = await hiddenTargetTurn.received;
      expect(hiddenRequest.lastUserText).toBe(envelope);
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === sourceChatId
          && event.messages.some((entry) => (
            entry.message.type === 'transcript-notice'
            && entry.message.detail?.type === 'script-outcome'
          )),
        'source inter-agent message outcome',
        { afterIndex: eventCursor },
      );

      const source = await fixture.client.getMessages(sourceChatId);
      expect(userContents(source.messages)).toEqual([sourcePrompt]);
      expect(assistantContents(source.messages)).toEqual([]);
      expect(JSON.stringify(source.messages)).not.toContain('<garcon-script>');
      expect(messagesOfType(source.messages, 'transcript-notice')).toContainEqual(
        expect.objectContaining({
          detail: expect.objectContaining({ type: 'script-outcome', status: 'ok', effectCount: 1 }),
        }),
      );

      const targetDuringControl = await fixture.client.getMessages(targetChatId);
      expect(userContents(targetDuringControl.messages)).toEqual([targetPrompt]);
      expect(JSON.stringify(targetDuringControl.messages)).not.toContain('<garcon-message');
      expect(messagesOfType(targetDuringControl.messages, 'transcript-notice')).toContainEqual(
        expect.objectContaining({
          title: `Message from chat ${sourceChatId}`,
          content: body,
          detail: { type: 'inter-agent-message-received', fromChatId: sourceChatId },
        }),
      );
      expect((await fixture.client.getExecutionControl(targetChatId)).queue.entries).toEqual([]);

      hiddenTargetTurn.releaseText('Message received.');
      await fixture.client.waitForProcessing(targetChatId, false, { afterIndex: eventCursor });
      expect((await fixture.client.waitForTurnTerminal(
        sourceChatId,
        sourceStarted.turnId,
        { afterIndex: eventCursor },
      )).type).toBe('agent-run-finished');

      const targetCompleted = await fixture.client.getMessages(targetChatId);
      expect(userContents(targetCompleted.messages)).toEqual([targetPrompt]);
      expect(assistantContents(targetCompleted.messages)).toEqual(['Target ready.', 'Message received.']);
    });
  }, 120_000);

  test('keeps Stop usable while a message waits for a target turn that cannot be steered', async () => {
    await withIntegrationFixture('inter-agent-message-unsteerable-stop', async (fixture) => {
      await enableAgentScripts(fixture, { send_message: 'allow' });
      const targetChatId = fixture.newChatId();
      const sourceChatId = fixture.newChatId();
      const targetPrompt = 'Keep working until stopped.';
      const sourcePrompt = 'Message the busy chat.';
      const body = 'Pick this up after the current turn.';
      const envelope = `<garcon-message from="${sourceChatId}">\n${body}\n</garcon-message>`;
      const command = sendMessageScript(targetChatId, body);

      const heldTarget = fixture.fakeProviders.openAi.holdNext({ lastUserText: targetPrompt });
      const targetStarted = await fixture.client.startDirectChat({
        chatId: targetChatId,
        content: targetPrompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await heldTarget.received;

      const sourceTurn = fixture.fakeProviders.openAi.holdNext({ lastUserText: sourcePrompt });
      const hiddenTargetTurn = fixture.fakeProviders.openAi.holdNext({ lastUserText: envelope });
      const sourceCursor = fixture.client.markEvents();
      const sourceStarted = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: sourcePrompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await sourceTurn.received;
      sourceTurn.releaseText(command);
      expect((await fixture.client.waitForTurnTerminal(
        sourceChatId,
        sourceStarted.turnId,
        { afterIndex: sourceCursor },
      )).type).toBe('agent-run-finished');

      expect(await waitForScriptOutcome(fixture, sourceChatId, sourceCursor)).toMatchObject({ status: 'ok', effectCount: 1 });
      const targetAborted = heldTarget.expectAbort();
      const stopped = await withTimeout(
        fixture.client.stopChat({ chatId: targetChatId, clientRequestId: crypto.randomUUID() }),
        5_000,
        () => 'Stop waited behind the pending inter-agent message',
      );
      expect(stopped.outcome).toBe('interrupt-requested');
      await targetAborted;
      expect(await fixture.client.waitForTurnTerminal(targetChatId, targetStarted.turnId))
        .toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });

      const source = await fixture.client.getMessages(sourceChatId);
      expect(messagesOfType(source.messages, 'transcript-notice')).toContainEqual(expect.objectContaining({
        detail: expect.objectContaining({ type: 'script-outcome', status: 'ok', effectCount: 1 }),
      }));

      const { queue } = await fixture.client.getExecutionControl(targetChatId);
      expect(queue.entries).toEqual([]);
      expect(queue.pause?.kind).toBe('manual');
      if (!queue.pause) throw new Error('Stop did not pause the queued control input');
      const deliveries = () => fixture.fakeProviders.openAi.requests().filter(request => request.lastUserText === envelope);
      expect(deliveries()).toHaveLength(0);
      const resumed = await fixture.client.resumeQueue(targetChatId, queue.pause.id);
      expect(resumed.control.queue.pause).toBeNull();
      expect((await hiddenTargetTurn.received).lastUserText).toBe(envelope);
      const hiddenCursor = fixture.client.markEvents();
      hiddenTargetTurn.releaseText('Picked up after the stop.');
      expect((await fixture.client.waitForTurnTerminal(targetChatId, undefined, { afterIndex: hiddenCursor })).type)
        .toBe('agent-run-finished');
      expect(assistantContents((await fixture.client.getMessages(targetChatId)).messages))
        .toEqual(['Picked up after the stop.']);
      expect(deliveries()).toHaveLength(1);
    });
  }, 120_000);

  test('drops queued control input on restart without redispatching durable request evidence', async () => {
    await withIntegrationFixture('inter-agent-message-restart-loss', async (fixture) => {
      await enableAgentScripts(fixture, { send_message: 'allow' });
      const targetChatId = fixture.newChatId();
      const sourceChatId = fixture.newChatId();
      const targetPrompt = 'Hold the target while control input is queued.';
      const sourcePrompt = 'Queue the inter-agent message.';
      const queuedUserPrompt = 'This public queued input is also process-ephemeral.';
      const afterRestartPrompt = 'Continue after restart.';
      const body = 'This control input must not survive restart.';
      const envelope = `<garcon-message from="${sourceChatId}">\n${body}\n</garcon-message>`;
      const command = sendMessageScript(targetChatId, body);

      const heldTarget = fixture.fakeProviders.openAi.holdNext({ lastUserText: targetPrompt });
      const targetStarted = await fixture.client.startDirectChat({
        chatId: targetChatId,
        content: targetPrompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await heldTarget.received;
      await fixture.client.enqueueNew(targetChatId, queuedUserPrompt);
      const paused = await fixture.client.pauseQueue(targetChatId);
      expect(paused.control.queue.pause?.kind).toBe('manual');

      const sourceTurn = fixture.fakeProviders.openAi.holdNext({ lastUserText: sourcePrompt });
      const sourceCursor = fixture.client.markEvents();
      const sourceStarted = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: sourcePrompt,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await sourceTurn.received;
      sourceTurn.releaseText(command);
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === sourceChatId
          && event.messages.some((entry) => (
            entry.message.type === 'transcript-notice'
            && entry.message.detail?.type === 'script-outcome'
          )),
        'queued source inter-agent outcome',
        { afterIndex: sourceCursor },
      );
      expect((await fixture.client.waitForTurnTerminal(
        sourceChatId,
        sourceStarted.turnId,
        { afterIndex: sourceCursor },
      )).type).toBe('agent-run-finished');

      heldTarget.releaseText('Target remains paused.');
      expect((await fixture.client.waitForTurnTerminal(targetChatId, targetStarted.turnId)).type)
        .toBe('agent-run-finished');
      const beforeRestartTarget = await fixture.client.getMessages(targetChatId);
      expect(messagesOfType(beforeRestartTarget.messages, 'transcript-notice')).not.toContainEqual(
        expect.objectContaining({
          detail: { type: 'inter-agent-message-received', fromChatId: sourceChatId },
        }),
      );

      await fixture.restartGarcon();

      const restartedSource = await fixture.client.getMessages(sourceChatId);
      const sourceOutcomes = messagesOfType(
        restartedSource.messages,
        'transcript-notice',
      ).filter((message) => message.detail?.type === 'script-outcome');
      expect(sourceOutcomes).toEqual([
        expect.objectContaining({
          detail: expect.objectContaining({ type: 'script-outcome', status: 'ok', effectCount: 1 }),
        }),
      ]);
      expect(JSON.stringify(restartedSource.messages)).not.toContain('<garcon-script>');

      const restartedTarget = await fixture.client.getMessages(targetChatId);
      expect(messagesOfType(restartedTarget.messages, 'transcript-notice')).not.toContainEqual(
        expect.objectContaining({
          detail: { type: 'inter-agent-message-received', fromChatId: sourceChatId },
        }),
      );
      expect((await fixture.client.getExecutionControl(targetChatId)).queue).toMatchObject({
        entries: [],
        pause: null,
      });

      const postRestartTurn = fixture.fakeProviders.openAi.holdNext({
        lastUserText: afterRestartPrompt,
      });
      const postRestartStarted = await fixture.client.runDirectChat({
        chatId: targetChatId,
        content: afterRestartPrompt,
        agent: fixture.directAgents.openAi,
      });
      await postRestartTurn.received;
      postRestartTurn.releaseText('Restart completed without hidden delivery.');
      expect((await fixture.client.waitForTurnTerminal(
        targetChatId,
        postRestartStarted.turnId,
      )).type).toBe('agent-run-finished');

      expect(fixture.fakeProviders.openAi.requests().some((request) => (
        request.lastUserText.includes(envelope)
        || request.lastUserText.includes(queuedUserPrompt)
      ))).toBe(false);
      const completedTarget = await fixture.client.getMessages(targetChatId);
      expect(messagesOfType(completedTarget.messages, 'transcript-notice')).not.toContainEqual(
        expect.objectContaining({
          detail: { type: 'inter-agent-message-received', fromChatId: sourceChatId },
        }),
      );
    });
  }, 120_000);
});
