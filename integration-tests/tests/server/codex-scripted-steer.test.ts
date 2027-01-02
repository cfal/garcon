import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { ChatActivityUpdatedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { codexLedgerPath, codexRowValue, readCodexLedger } from '../../support/codex-ledger-probe.js';
import { withTimeout } from '../../support/deferred.js';
import {
  codexAssistantMessage,
  codexExecCommandCall,
} from '../../support/fake-codex-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { directScriptRunner, prepareScriptWorkspace, waitForApproval } from '../../support/garcon-script.js';
import {
  expectFinished,
  LIVE_TURN_TIMEOUT_MS,
  reloadUntilNativeContains,
} from '../../support/live-agent.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { createLiveCodexProtocolProbe } from '../../support/live-codex-protocol-probe.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';

describe('scripted Codex strict steering', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment();
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test('steers the active turn once ahead of a paused future queue', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const firstPrompt = marker('FIRST_PROMPT');
    const steerPrompt = marker('STEER_PROMPT');
    const futurePrompt = marker('FUTURE_PROMPT');
    const publishedReply = marker('PUBLISHED_REPLY');
    const firstReply = marker('FIRST_REPLY');
    const steerReply = marker('STEER_REPLY');
    const futureReply = marker('FUTURE_REPLY');
    const toolMarker = marker('TOOL_OUTPUT');
    testEnvironment.model.scriptTurn([
      { ...codexAssistantMessage(publishedReply), phase: 'commentary' },
      codexExecCommandCall('call_steer_context', `printf ${toolMarker}`),
    ]);
    const held = testEnvironment.model.scriptHeldStreamTurn([codexAssistantMessage(firstReply)]);
    const steeredHeld = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(steerReply)]);
    testEnvironment.model.scriptTurn([codexAssistantMessage(futureReply)]);

    await withIntegrationFixture('codex-scripted-steer', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: firstPrompt,
        permissionMode: 'bypassPermissions',
      }));
      const firstTurnId = first.turnId;
      if (!firstTurnId) throw new Error('Scripted Codex start did not return a turn identity.');
      await held.requested;
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && assistantContents(event.messages).includes(publishedReply),
        'completed assistant output before steering',
        { afterIndex: firstCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );

      const orderAt = async () => (await fixture.client.listChats()).sessions[0].activity.activeOrderAt;
      expect(await orderAt()).toBe(first.chat?.activity.activeOrderAt);
      await fixture.client.enqueueNew(chatId, futurePrompt);
      const paused = await fixture.client.pauseQueue(chatId);
      expect(paused.control.queue.entries.map((entry) => entry.content)).toEqual([futurePrompt]);
      expect(paused.control.queue.pause?.kind).toBe('manual');
      const beforeSteer = await fixture.client.getExecutionControl(chatId);
      const request = {
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content: steerPrompt,
      };

      const steerCursor = fixture.client.markEvents();
      const steered = await fixture.client.steer(request);
      const afterSteer = await orderAt();
      expect(afterSteer).toBeString();
      await fixture.client.waitForEvent(
        (event): event is ChatActivityUpdatedMessage => event.type === 'chat-activity-updated' && event.chatId === chatId
          && event.activeOrderAt === afterSteer,
        'steer activity matches the refreshed list',
        { afterIndex: steerCursor },
      );
      const duplicate = await fixture.client.steer(request);
      expect(await orderAt()).toBe(afterSteer);

      expect(steered.turnId).toBe(firstTurnId);
      expect(duplicate).toMatchObject({ status: 'duplicate', turnId: firstTurnId });
      expect(await fixture.client.getExecutionControl(chatId)).toEqual(beforeSteer);

      await withTimeout(steeredHeld.requested, 10_000,
        () => 'Codex did not preempt the original held HTTP response.');
      held.release();
      steeredHeld.release();
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, firstTurnId, {
        afterIndex: firstCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const activeRequests = testEnvironment.model.requests();
      expect(activeRequests).toHaveLength(3);
      const steeredModelRequest = activeRequests[2];
      if (!steeredModelRequest) throw new Error('Codex did not make the steered model request.');
      expect(steeredModelRequest.lastUserText).toContain(steerPrompt);
      expect(steeredModelRequest.functionCallOutputs).toContainEqual(expect.objectContaining({
        callId: 'call_steer_context',
        output: expect.stringContaining(toolMarker),
      }));
      expect(activeRequests.filter((requestRecord) =>
        requestRecord.lastUserText.includes(steerPrompt))).toHaveLength(1);

      const stillPaused = await fixture.client.getExecutionControl(chatId);
      expect(stillPaused.queue.entries.map((entry) => entry.content)).toEqual([futurePrompt]);
      expect(stillPaused.queue.pause?.kind).toBe('manual');
      const futureCursor = fixture.client.markEvents();
      await fixture.client.resumeQueue(chatId, stillPaused.queue.pause!.id);
      const futureInput = await fixture.client.waitForCommittedUserInput(
        chatId,
        futurePrompt,
        { afterIndex: futureCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex: fixture.client.events().lastIndexOf(futureInput) + 1,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([firstPrompt, steerPrompt, futurePrompt]);
      const assistants = assistantContents(transcript.messages);
      expect(assistants.filter((content) => content === publishedReply)).toHaveLength(1);
      expect(assistants).not.toContain(firstReply);
      expect(assistants.filter((content) => content === steerReply)).toHaveLength(1);
      expect(assistants.filter((content) => content === futureReply)).toHaveLength(1);
      await reloadUntilNativeContains(fixture, chatId, futureReply);
      const reloaded = assistantContents((await fixture.client.getMessages(chatId)).messages);
      expect(reloaded.filter((content) => content === publishedReply)).toHaveLength(1);
      expect(reloaded).not.toContain(firstReply);
      expect(reloaded.filter((content) => content === steerReply)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    }).finally(() => {
      held.release();
      steeredHeld.release();
      testEnvironment.model.reset();
    });
  }, 120_000);

  test('[TLV5-CHAT-ID-DISCOVERY.05-CODEX-SCRIPTED-01] immediately steers sequential chat ID requests in one run without creating user input', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    let firstReleasePath = '';
    let secondReleasePath = '';
    const gates = ['call_first_chat_id_gate', 'call_second_chat_id_gate'] as const;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const protocol = createLiveCodexProtocolProbe(serverEnvironment, { chatIdSteerAfterCommandStarts: gates });
    const receivedReply = marker('CHAT_ID_RECEIVED');
    testEnvironment.model.scriptTurn(() => [
      codexAssistantMessage(`<garcon-get-chat-id />${marker('CHAT_ID_REQUEST')}`),
      codexExecCommandCall(
        gates[0],
        `while [ ! -f "${firstReleasePath}" ]; do sleep 0.05; done`,
      ),
    ]);
    const firstSteeredHeld = testEnvironment.model.scriptHeldTurn(() => [
      codexAssistantMessage(`<garcon-get-chat-id />${marker('CHAT_ID_SECOND_REQUEST')}`),
      codexExecCommandCall(
        gates[1],
        `while [ ! -f "${secondReleasePath}" ]; do sleep 0.05; done`,
      ),
    ]);
    const secondSteeredHeld = testEnvironment.model.scriptHeldTurn([
      codexAssistantMessage(receivedReply),
    ]);

    try {
      await withIntegrationFixture('codex-scripted-chat-id-discovery', async (fixture) => {
        const chatId = fixture.newChatId();
        firstReleasePath = path.join(fixture.dirs.project, 'release-first-chat-id-tool');
        secondReleasePath = path.join(fixture.dirs.project, 'release-second-chat-id-tool');
        const cursor = fixture.client.markEvents();
        const active = await fixture.client.startChat(liveCodexStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: marker('CHAT_ID_FIRST_PROMPT'),
          permissionMode: 'bypassPermissions',
        }));

        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages'
            && event.chatId === chatId
            && event.messages.some((entry) => (
              entry.message.type === 'transcript-notice'
              && entry.message.detail?.type === 'chat-id-disclosure'
            )),
          `Codex chat ID disclosure for ${chatId}`,
          { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        await writeFile(firstReleasePath, 'release', 'utf8');

        const firstSteeredRequest = await firstSteeredHeld.requested;
        expect(firstSteeredRequest.userTexts.join('\n')).toContain(
          `<garcon-chat-id>${chatId}</garcon-chat-id>`,
        );
        const secondCursor = fixture.client.markEvents();
        firstSteeredHeld.release();
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages'
            && event.chatId === chatId
            && event.messages.some((entry) => (
              entry.message.type === 'transcript-notice'
              && entry.message.detail?.type === 'chat-id-disclosure'
            )),
          `second Codex chat ID disclosure for ${chatId}`,
          { afterIndex: secondCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        await writeFile(secondReleasePath, 'release', 'utf8');

        const secondSteeredRequest = await secondSteeredHeld.requested;
        expect(secondSteeredRequest.userTexts.join('\n')).toContain(
          `<garcon-chat-id>${chatId}</garcon-chat-id>`,
        );
        secondSteeredHeld.release();
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, active.turnId, {
          afterIndex: cursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);

        const page = await fixture.client.getMessages(chatId);
        expect(userContents(page.messages)).toHaveLength(1);
        expect(JSON.stringify(page.messages)).not.toContain('<garcon-get-chat-id />');
        expect(JSON.stringify(page.messages)).not.toContain('<garcon-chat-id>');
        expect(messagesOfType(page.messages, 'transcript-notice')
          .filter((message) => message.detail?.type.startsWith('chat-id-')))
          .toEqual([
            expect.objectContaining({
              title: 'Chat ID auto-discovery',
              content: `Sent chat ID ${chatId} to agent.`,
              detail: { type: 'chat-id-disclosure' },
            }),
            expect.objectContaining({
              title: 'Chat ID auto-discovery',
              content: `Sent chat ID ${chatId} to agent.`,
              detail: { type: 'chat-id-disclosure' },
            }),
          ]);

        await reloadUntilNativeContains(fixture, chatId, receivedReply);
        const reloaded = await fixture.client.getMessages(chatId);
        expect(userContents(reloaded.messages)).toHaveLength(1);
        expect(JSON.stringify(reloaded.messages)).not.toContain('<garcon-chat-id>');
        expect(reloaded.lastOrdinal).toBe(13);
        expect(fixture.client.events().findLast(event => event.type === 'chat-reload-progress'
          && event.chatId === chatId && event.phase === 'saving')).toMatchObject({ rows: 12 });
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment,
        async prepareWorkspace(directories) {
          await testEnvironment.prepareWorkspace(directories);
          await protocol.prepareWorkspace(directories);
        },
      });
    } finally {
      if (firstReleasePath) {
        await writeFile(firstReleasePath, 'release', 'utf8').catch(() => undefined);
      }
      if (secondReleasePath) {
        await writeFile(secondReleasePath, 'release', 'utf8').catch(() => undefined);
      }
      firstSteeredHeld.release();
      secondSteeredHeld.release();
      testEnvironment.model.reset();
    }
  }, 120_000);

  test('delivers concurrent steers in committed ledger order', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const firstPrompt = marker('BATCH_FIRST_PROMPT');
    const firstSteer = marker('BATCH_FIRST_STEER');
    const secondSteer = `/review\n${marker('BATCH_SECOND_STEER')}`;
    const firstReply = marker('BATCH_FIRST_REPLY');
    const steeredReply = marker('BATCH_STEERED_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    const held = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(firstReply)]);
    const steeredHeld = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(steeredReply)]);

    await withIntegrationFixture('codex-scripted-steer-batch', async (fixture) => {
      const chatId = fixture.newChatId();
      const eventCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: firstPrompt,
        permissionMode: 'bypassPermissions',
      }));
      if (!first.turnId) throw new Error('Scripted Codex start did not return a turn identity.');
      await held.requested;

      const [plainSteer, reviewSteer] = [
        {
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          chatId,
          content: firstSteer,
        },
        {
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          chatId,
          content: secondSteer,
        },
      ] as const;
      const [plainView, reviewView] = await Promise.all([
        fixture.client.getMessages(chatId, { limit: 1 }),
        fixture.client.getMessages(chatId, { limit: 1 }),
      ]);
      expect(plainView.chatId).toBe(chatId);
      expect(reviewView).toMatchObject({ chatId, transcriptViewId: plainView.transcriptViewId });
      const [firstResult, secondResult] = await Promise.all([
        fixture.client.steer({ ...plainSteer, transcriptViewId: plainView.transcriptViewId }),
        fixture.client.steer({ ...reviewSteer, transcriptViewId: reviewView.transcriptViewId }),
      ]);
      for (const [input, result] of [[plainSteer, firstResult], [reviewSteer, secondResult]] as const) {
        expect(result).toMatchObject({ clientRequestId: input.clientRequestId, chatId, status: 'accepted', turnId: first.turnId });
      }

      held.release();
      await withTimeout(steeredHeld.requested, 10_000,
        () => 'Codex did not sample the committed concurrent steers.');
      steeredHeld.release();
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId, {
        afterIndex: eventCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      const steeredRequest = requests.at(-1);
      if (!steeredRequest) throw new Error('Codex did not make the batched steering request.');

      const ledger = readCodexLedger(codexLedgerPath(fixture.dirs.workspace, chatId));
      const inputs = [plainSteer, reviewSteer];
      for (const input of inputs) {
        const rows = ledger.filter(row => row.clientMessageId === input.clientMessageId);
        expect(rows, 'each steer message ID is committed once').toHaveLength(1);
        expect(rows[0]!.kind).toBe('user-input');
        expect(codexRowValue(rows[0]!)).toMatchObject({
          clientMessageId: input.clientMessageId, steer: true, message: { type: 'user-message', content: input.content },
        });
      }
      const committedSteers = ledger.flatMap(row => {
        const input = inputs.find(steer => steer.clientMessageId === row.clientMessageId);
        return input ? [{ ordinal: row.ordinal, clientMessageId: input.clientMessageId, content: input.content }] : [];
      });
      const liveMessages = fixture.client.eventsSince(eventCursor).filter((event): event is ChatMessagesMessage =>
        event.type === 'chat-messages' && event.chatId === chatId);
      expect(liveMessages[0]).toMatchObject({ transcriptViewId: plainView.transcriptViewId });
      const liveInput = liveMessages.flatMap(event => event.messages)
        .flatMap(({ ordinal, message }) => message.type === 'user-message'
          ? [{ ordinal, clientMessageId: message.metadata?.clientMessageId, content: message.content }] : []);
      expect(liveInput[0]?.content).toBe(firstPrompt);
      expect(liveInput.slice(1), 'origin socket follows committed steer identities and ordinals exactly once')
        .toEqual(committedSteers);
      const committedContents = committedSteers.map(row => row.content);
      expect(steeredRequest.userTexts.filter((text) => (
        text === firstSteer || text === secondSteer
      )), 'pinned model input follows the committed steer order exactly once').toEqual(committedContents);
      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([firstPrompt, ...committedContents]);
      const assistants = assistantContents(transcript.messages);
      expect(assistants.filter((content) => content === firstReply).length).toBeLessThanOrEqual(1);
      expect(assistants.filter((content) => content === steeredReply)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    }).finally(() => {
      held.release();
      steeredHeld.release();
      testEnvironment.model.reset();
    });
  }, 120_000);
  test('resume_chat steers an unrelated running turn and preserves its bypass setting', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const initial = testEnvironment.model.scriptHeldStreamTurn([codexAssistantMessage('Initial reply')]);
    const steered = testEnvironment.model.scriptHeldTurn([codexAssistantMessage('Steered reply')]);
    try {
      await withIntegrationFixture('script-independent-steering', async fixture => {
        const caller = fixture.newChatId();
        const run = directScriptRunner(fixture, caller, 'steer an independent chat');
        const chatId = fixture.newChatId();
        const turn = await fixture.client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Independent task', permissionMode: 'bypassPermissions',
        }));
        await withTimeout(initial.requested, 15_000, () => 'Missing initial request');
        const receipt = await run(`return resume_chat("${chatId}", "New direction", allow_steer=True)`, async () => {
          const route = '/api/v1/chats/script-permissions';
          const approval = await waitForApproval(() => fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
          expect(approval.operation.details).toContain(`<garcon-message from="${caller}">\nNew direction\n</garcon-message>`);
          expect(approval.operation.details.join(' ')).toContain('codex (counts as bypassPermissions)');
          await fixture.client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'allow-once' });
        });
        expect(receipt).toMatchObject({ status: 'ok', value: { chat_id: chatId, delivery: 'steered' } });
        expect(receipt.value).not.toHaveProperty('turn_id');
        const request = await withTimeout(steered.requested, 15_000, () => 'Missing steered request');
        expect(request.lastUserText).toContain(`<garcon-message from="${caller}">\nNew direction\n</garcon-message>`);
        steered.release();
        await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
        expect((await fixture.client.getChatSnapshot(chatId)).chat.permissionMode).toBe('bypassPermissions');
      }, {
        serverEnvironment: testEnvironment.serverEnvironment,
        prepareWorkspace: testEnvironment.prepareWorkspace,
        prepareControllerWorkspace: prepareScriptWorkspace({ run_chats: 'allow' }),
      });
    } finally {
      initial.release();
      steered.release();
      testEnvironment.model.reset();
    }
  }, 90_000);
});

function marker(label: string): string {
  return `SCRIPTED_CODEX_STEER_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
