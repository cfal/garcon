import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { join } from 'node:path';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { antigravityPermissionRaceEnvironment, writeAntigravitySteerProbe } from '../../support/antigravity-steer-probe.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { geminiFunctionCall, geminiText } from '../../support/fake-gemini-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { expectFinished } from '../../support/live-agent.js';
import {
  ANTIGRAVITY_BINARY,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
  waitForScriptedFixtureSettings,
  type ScriptedAntigravityTestEnvironment,
} from '../../support/scripted-antigravity.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

describe.skipIf(!ANTIGRAVITY_BINARY)('scripted Antigravity chat ID discovery', () => {
  let environment: ScriptedAntigravityTestEnvironment;

  beforeAll(() => { environment = startScriptedAntigravityTestEnvironment(); });
  afterAll(() => { environment?.dispose(); });

  test.each(['at turn end', 'before a permission request'] as const)(
    'delivers a split command %s in a separate hidden turn',
    async (location) => {
      const { model, prepareWorkspace, serverEnvironment } = environment;
      const beforePermission = location === 'before a permission request';
      const prompt = 'Find the chat ID.';
      const retained = 'Checking the chat ID.';
      const originalReply = 'The tool step finished.';
      const reply = 'I received the chat ID.';
      const toolCallId = 'requires-approval';
      const requestCursor = model.markRequests();
      model.scriptTurn([
        geminiText(retained + '\n<garcon-get-'),
        geminiText('chat-id />'),
        geminiText('\n'),
        ...(beforePermission ? [geminiFunctionCall(toolCallId, 'run_command', {
          CommandLine: 'touch garcon-discovery-fixture',
          toolSummary: 'Create a fixture marker',
          WaitMsBeforeAsync: 1_000,
        })] : []),
      ], { frameIntervalMs: 30 });
      if (beforePermission) model.scriptTurn([geminiText(originalReply)]);
      model.scriptTurn([geminiText(reply)]);

      await withIntegrationFixture('antigravity-scripted-chat-id-discovery', async (fixture) => {
        const { client, executionDirs } = fixture;
        const chatId = fixture.newChatId();
        const since = { afterIndex: client.markEvents(), timeoutMs: 25_000 };
        await waitForScriptedFixtureSettings(client);
        const started = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
          chatId, projectPath: executionDirs.project, command: prompt,
        }));
        if (beforePermission) {
          const permission = await client.waitForTransientPermission(chatId, undefined, since);
          if (permission.message.type !== 'permission-request') throw new Error('Expected a permission request.');
          await client.sendPermissionDecision({
            clientRequestId: crypto.randomUUID(), chatId,
            permissionOccurrenceId: permission.message.permissionOccurrenceId, allow: true, alwaysAllow: false,
          });
        }

        const first = await client.waitForTurnTerminal(chatId, started.turnId, since);
        expectFinished(first.type);
        const notice = await client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'transcript-notice'
              && (message.detail?.type === 'chat-id-disclosure' || message.detail?.type === 'chat-id-discovery-failure')),
          'the chat ID discovery outcome', since,
        );
        expect(messagesOfType(notice.messages, 'transcript-notice').map((message) => message.detail?.type))
          .toContain('chat-id-disclosure');
        const afterFirst = since.afterIndex + client.eventsSince(since.afterIndex).indexOf(first) + 1;
        const followUp = await client.waitForTurnTerminal(chatId, undefined, { ...since, afterIndex: afterFirst });
        expectFinished(followUp.type);
        expect(followUp.turnId).not.toBe(first.turnId);

        const requests = model.requestsSince(requestCursor);
        expect(requests).toHaveLength(beforePermission ? 3 : 2);
        const disclosure = `<garcon-chat-id>${chatId}</garcon-chat-id>`;
        expect(requests.at(-1)?.lastUserText).toContain(disclosure);
        if (beforePermission) {
          expect(requests[1]?.functionResponses.map(({ id }) => id)).toEqual([toolCallId]);
          expect(requests[1]?.lastUserText).not.toContain(disclosure);
        }
        const { messages } = await client.getMessages(chatId);
        expect(assistantContents(messages).map((content) => content.trim()))
          .toEqual(beforePermission ? [retained, originalReply, reply] : [retained, reply]);
        expect(userContents(messages)).toEqual([prompt]);
        expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        model.assertSettled();
      }, beforePermission ? {
        serverEnvironment: { ...serverEnvironment, ...antigravityPermissionRaceEnvironment(ANTIGRAVITY_BINARY, toolCallId) },
        resolveServerEnvironment: (dirs) => ({ GARCON_ANTIGRAVITY_BINARY: join(dirs.home, 'hold-steer') }),
        async prepareWorkspace(dirs) {
          await prepareWorkspace(dirs);
          await writeAntigravitySteerProbe(dirs.home);
        },
      } : { prepareWorkspace, serverEnvironment }).finally(() => model.reset());
    }, 120_000,
  );

  test('delivers another chat ID after a real user steer into the hidden control turn', async () => {
    const { model, prepareWorkspace, serverEnvironment } = environment;
    const prompt = 'Find the chat ID.';
    const steer = 'Find the chat ID again.';
    const marker = '<garcon-get-chat-id />';
    const reply = 'I received the chat ID again.';
    const requestCursor = model.markRequests();
    model.scriptTurn([geminiText(marker)]);
    const hidden = model.scriptHeldTurn([geminiText('Ready for the next request.')]);
    model.scriptTurn([geminiText(marker)]);
    model.scriptTurn([geminiText(reply)]);

    await withIntegrationFixture('antigravity-scripted-chat-id-after-steer', async ({ client, executionDirs, newChatId }) => {
      const chatId = newChatId();
      const disclosure = `<garcon-chat-id>${chatId}</garcon-chat-id>`;
      const since = { afterIndex: client.markEvents(), timeoutMs: 25_000 };
      await waitForScriptedFixtureSettings(client);
      const started = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
        chatId, projectPath: executionDirs.project, command: prompt,
      }));
      expect((await withTimeout(hidden.requested, since.timeoutMs, () => 'Missing first disclosure')).lastUserText)
        .toContain(disclosure);

      const guided = await client.steer({
        chatId, content: steer, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
      });
      if (guided.delivery === 'queued') throw new Error('Expected to steer the hidden control turn.');
      expect(guided.status).toBe('accepted');
      expect(guided.turnId).not.toBe(started.turnId);
      hidden.release();
      const terminal = await client.waitForTurnTerminal(chatId, guided.turnId, since);
      expectFinished(terminal.type);
      const afterSteered = since.afterIndex + client.eventsSince(since.afterIndex).indexOf(terminal) + 1;
      expectFinished((await client.waitForTurnTerminal(chatId, undefined, { ...since, afterIndex: afterSteered })).type);

      const requests = model.requestsSince(requestCursor);
      expect(requests).toHaveLength(4);
      expect(requests[2]?.lastUserText).toContain(steer);
      expect(requests[3]?.lastUserText).toContain(disclosure);
      const { messages } = await client.getMessages(chatId);
      expect(userContents(messages)).toEqual([prompt, steer]);
      expect(assistantContents(messages).at(-1)).toBe(reply);
      expect(messagesOfType(messages, 'transcript-notice').filter(({ detail }) => detail?.type === 'chat-id-disclosure'))
        .toHaveLength(2);
      model.assertSettled();
    }, { prepareWorkspace, serverEnvironment }).finally(() => { hidden.release(); model.reset(); });
  }, 120_000);
});
