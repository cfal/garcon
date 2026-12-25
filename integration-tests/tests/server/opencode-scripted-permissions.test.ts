import { access, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import {
  chatCompletionsText,
  chatCompletionsToolUse,
} from '../../support/fake-chat-completions-model.js';
import type { ChatMessagesPage, GarconTestClient } from '../../support/garcon-client.js';
import {
  withIntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  openCodeNativeSession,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { rejectionOf } from '../../support/promise-assertions.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

const PERMISSION_OCCURRENCE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

describe.skipIf(process.platform !== 'linux')('scripted OpenCode permissions', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  for (const permissionMode of ['bypassPermissions', 'acceptEdits'] as const) {
    test(`refuses a stricter saved mode while a ${permissionMode} turn is running`, async () => {
      const { model } = requireEnvironment();
      const reply = marker('HELD');
      const held = model.scriptHeldTurn([chatCompletionsText(reply)]);
      await withIntegrationFixture(`opencode-running-${permissionMode}`, async fixture => {
        const chatId = fixture.newChatId();
        const afterIndex = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode,
        }));
        try {
          await held.requested;
          const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
            method: 'PATCH',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ chatId, permissionMode: 'default' }),
          });
          expect(response.ok).toBe(false);
          expect(await response.text()).toContain('Stop the turn before you choose a stricter permission mode');
        } finally {
          held.release();
        }
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
        model.assertSettled();
      }, withScriptedOpenCode());
    }, 120_000);
  }

  for (const scenario of ['saved', 'one-off', 'restart'] as const) {
    test(`restores Default after Bypass (${scenario})`, async () => {
      const { model } = requireEnvironment();
      await withIntegrationFixture(`opencode-mode-${scenario}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const denied = join(fixture.dirs.project, 'private.txt');
        const initial = marker('INITIAL');
        if (scenario === 'one-off') {
          await writeFile(denied, 'synthetic content');
          model.scriptTurn([chatCompletionsToolUse('call_fresh', 'read', { filePath: denied })]);
        }
        model.scriptTurn([chatCompletionsText(initial)]);
        const cursor = fixture.client.markEvents();
        const start = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: marker('START'),
          permissionMode: scenario === 'saved' ? 'bypassPermissions' : 'default',
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: start.turnId, marker: initial, afterIndex: cursor });
        if (scenario === 'one-off') {
          const page = await fixture.client.getMessages(chatId);
          const fresh = messagesOfType(page.messages, 'tool-result').find(row => row.toolId === 'call_fresh');
          expect(fresh?.isError).toBe(true);
        }
        const rounds = scenario === 'one-off' ? 2 : 1;
        for (let round = 0; round < rounds; round++) {
          if (scenario === 'saved') {
            const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
              method: 'PATCH',
              headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ chatId, permissionMode: 'default' }),
            });
            expect(response.status).toBe(200);
          } else {
            const reply = marker('BYPASSED');
            model.scriptTurn([chatCompletionsToolUse(`call_bypass_${round}`, 'bash', {
              command: `printf bypass > bypass-${round}.txt`,
            })]);
            model.scriptTurn([chatCompletionsText(reply)]);
            const afterIndex = fixture.client.markEvents();
            const turn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
              chatId, command: marker('BYPASS'), permissionMode: 'bypassPermissions',
            }));
            await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
            expect(await readMarker(fixture.dirs.project, `bypass-${round}.txt`)).toBe('bypass');
            if (scenario === 'restart') await fixture.restartGarcon();
          }
          model.scriptTurn([chatCompletionsToolUse(`call_default_${round}`, 'bash', {
            command: 'printf default > default.txt',
          })]);
          const done = marker('DONE');
          model.scriptTurn([chatCompletionsText(done)]);
          const afterIndex = fixture.client.markEvents();
          const request = scriptedOpenCodeRunRequest({ chatId, command: marker('DEFAULT') });
          delete request.permissionMode;
          const turn = await fixture.client.runChat(request);
          const permissionOccurrenceId = await waitForToolPermissionRequest(fixture.client, chatId, afterIndex);
          await fixture.client.sendPermissionDecision({
            clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
          });
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: done, afterIndex });
          expect(await readMarker(fixture.dirs.project, 'default.txt')).toBe('default');
          if (scenario === 'one-off') {
            for (const [name, filePath] of [
              ['env', join(fixture.dirs.project, '.env')],
              ['outside', join(fixture.dirs.root, 'outside.txt')],
              ['denied', denied],
            ] as const) {
              await writeFile(filePath, 'synthetic content');
              const callId = `call_read_${round}_${name}`;
              model.scriptTurn([chatCompletionsToolUse(callId, 'read', { filePath })]);
              const answer = marker('READ');
              model.scriptTurn([chatCompletionsText(answer)]);
              const index = fixture.client.markEvents();
              const read = await fixture.client.runChat({
                ...request, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
                command: marker('READ_PROMPT'),
              });
              if (name !== 'denied') {
                const occurrence = await waitForToolPermissionRequest(fixture.client, chatId, index);
                await fixture.client.sendPermissionDecision({
                  clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: occurrence,
                  allow: true, alwaysAllow: false,
                });
              }
              await waitForVisibleResponse({
                fixture, chatId, turnId: read.turnId, marker: answer, afterIndex: index,
              });
              const page = await fixture.client.getMessages(chatId);
              const result = messagesOfType(page.messages, 'tool-result').find(row => row.toolId === callId);
              expect(result?.isError).toBe(name === 'denied');
            }
          }
        }
        model.assertSettled();
      }, {
        ...withScriptedOpenCode(),
        serverEnvironment: {
          OPENCODE_CONFIG_CONTENT: JSON.stringify({
            agent: {
              build: { disable: true },
              plan: { name: 'alternate', permission: { read: { '*private.txt': 'allow' } } },
              alternate: { name: 'plan', mode: 'primary', permission: { read: { '*private.txt': 'deny' } } },
            },
          }),
        },
      });
    }, 180_000);
  }

  test('[TLV5-PERM.02-OPENCODE-SCRIPTED-01] asks in default mode, resolves allow-once, executes the tool, and continues', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('ALLOWED_OUTPUT');
    const reply = marker('ALLOWED_REPLY');
    const command = `printf %s ${toolMarker} > allowed-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_allowed', 'bash', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-allow', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('ALLOWED_PROMPT'),
        permissionMode: 'default',
      }));

      const permissionOccurrenceId = await waitForToolPermissionRequest(
        fixture.client,
        chatId,
        cursor,
      );
      const pending = await fixture.client.getMessages(chatId);
      expectPendingPermission(pending, permissionOccurrenceId);
      const decision = await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      });
      expect(decision.status).toBe('accepted');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await readMarker(fixture.dirs.project, 'allowed-marker.txt')).toBe(toolMarker);

      const transcript = await fixture.client.getMessages(chatId);
      expectPermissionTerminal(pending, transcript, permissionOccurrenceId, {
        type: 'permission-resolved', allowed: true,
      });
      const bash = messagesOfType(transcript.messages, 'bash-tool-use').find(
        (message) => message.command === command,
      );
      if (!bash) throw new Error('Allowed OpenCode shell tool use was not rendered.');
      const result = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === bash.toolId,
      );
      expect(result?.isError).toBe(false);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-PERM.01-OPENCODE-SCRIPTED-01] allocates a fresh occurrence UUID for each permission on a resumed session', async () => {
    const { model } = requireEnvironment();
    await withIntegrationFixture('opencode-distinct-permission-occurrences', async (fixture) => {
      const chatId = fixture.newChatId();
      const occurrences: string[] = [];
      for (const phase of ['start', 'resume'] as const) {
        const output = marker(phase);
        const reply = `Reply for ${output}`;
        model.scriptTurn([chatCompletionsToolUse(`call_${phase}`, 'bash', {
          command: `printf %s ${output} > ${phase}.marker`,
        })]);
        model.scriptTurn([chatCompletionsText(reply)]);
        const input = { chatId, command: `Request ${output}`, permissionMode: 'default' as const };
        const cursor = fixture.client.markEvents();
        const turn = phase === 'start'
          ? await fixture.client.startChat(scriptedOpenCodeStartRequest({ ...input, projectPath: fixture.dirs.project }))
          : await fixture.client.runChat(scriptedOpenCodeRunRequest(input));
        const permissionOccurrenceId = await waitForToolPermissionRequest(fixture.client, chatId, cursor);
        expect(permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
        expect(occurrences).not.toContain(permissionOccurrenceId);
        occurrences.push(permissionOccurrenceId);
        expect((await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
        })).status).toBe('accepted');
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
        expect(await readMarker(fixture.dirs.project, `${phase}.marker`)).toBe(output);
      }
      const { messages } = await fixture.client.getMessages(chatId);
      expect(messagesOfType(messages, 'permission-request').map(({ permissionOccurrenceId }) => permissionOccurrenceId))
        .toEqual(occurrences);
      expect(messagesOfType(messages, 'permission-resolved').map(({ permissionOccurrenceId }) => permissionOccurrenceId))
        .toEqual(occurrences);
      const native = await openCodeNativeSession(fixture, chatId);
      expect(model.requests().map(({ sessionIdHeader }) => sessionIdHeader))
        .toEqual(Array(4).fill(native.agentSessionId));
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-PERM.02-OPENCODE-SCRIPTED-02] resolves rejection without executing the command or wedging the chat', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('REJECTED_REPLY');
    const command = `printf %s nope > rejected-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_rejected', 'bash', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-reject', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('REJECTED_PROMPT'),
        permissionMode: 'default',
      }));

      const permissionOccurrenceId = await waitForToolPermissionRequest(
        fixture.client,
        chatId,
        cursor,
      );
      const pending = await fixture.client.getMessages(chatId);
      expectPendingPermission(pending, permissionOccurrenceId);
      expect(await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
      })).toMatchObject({ status: 'accepted' });

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await rejectionOf(access(join(fixture.dirs.project, 'rejected-marker.txt')))).toMatchObject({ code: 'ENOENT' });

      const transcript = await fixture.client.getMessages(chatId);
      expectPermissionTerminal(pending, transcript, permissionOccurrenceId, {
        type: 'permission-resolved', allowed: false,
      });
      const rejectedTool = messagesOfType(transcript.messages, 'bash-tool-use').find(
        (message) => message.command === command,
      );
      if (!rejectedTool) throw new Error('Rejected OpenCode shell tool use was not rendered.');
      const rejectedResult = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === rejectedTool.toolId,
      );
      expect(rejectedResult?.isError).toBe(true);
      expect(messagesOfType(transcript.messages, 'error')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('answers the question tool through the permission channel in bypass mode', async () => {
    const testEnvironment = requireEnvironment();
    const reply = 'SCRIPTED_OPENCODE_QUESTION_ANSWERED_REPLY';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_answered',
      'question',
      {
        questions: [
          {
            header: 'Mode',
            question: 'Which mode?',
            options: [
              { label: 'Fast', description: 'Complete quickly.' },
              { label: 'Careful', description: 'Check boundaries.' },
            ],
          },
          {
            header: 'Checks',
            question: 'Which checks?',
            multiple: true,
            options: [
              { label: 'Unit', description: 'Run unit tests.' },
              { label: 'Integration', description: 'Run integration tests.' },
            ],
          },
        ],
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-question-answer', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_ANSWERED_PROMPT',
        permissionMode: 'bypassPermissions',
      }));

      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (
        permission.message.type !== 'permission-request'
        || permission.message.requestedTool.type !== 'ask-user-question-tool-use'
      ) {
        throw new Error('OpenCode question permission request was not found.');
      }
      expect(permission.message.permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
      expect(permission.message.permissionOccurrenceId).not.toBe('call_question_answered');
      expect(permission.message.requestedTool.questions).toEqual([
        {
          id: 'question-1',
          prompt: 'Which mode?',
          header: 'Mode',
          options: [
            {
              id: 'question-1-option-1',
              label: 'Fast',
              description: 'Complete quickly.',
            },
            {
              id: 'question-1-option-2',
              label: 'Careful',
              description: 'Check boundaries.',
            },
          ],
          allowMultiple: false,
        },
        {
          id: 'question-2',
          prompt: 'Which checks?',
          header: 'Checks',
          options: [
            {
              id: 'question-2-option-1',
              label: 'Unit',
              description: 'Run unit tests.',
            },
            {
              id: 'question-2-option-2',
              label: 'Integration',
              description: 'Run integration tests.',
            },
          ],
          allowMultiple: true,
        },
      ]);

      const decision = await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: [
            { questionId: 'question-1', selectedOptionIds: ['question-1-option-2'] },
            {
              questionId: 'question-2',
              selectedOptionIds: ['question-2-option-1', 'question-2-option-2'],
            },
          ],
        },
      });
      expect(decision.status).toBe('accepted');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.toolResults).toEqual([{
        toolCallId: 'call_question_answered',
        content: expect.stringContaining('"Which mode?"="Careful"'),
      }]);

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'ask-user-question-tool-use')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'unknown-tool-use')).toEqual([]);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allowed: true,
        }),
      ]);

      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(transcript.transcriptViewId);
      expect(messagesOfType(reloaded.messages, 'ask-user-question-tool-use')).toHaveLength(1);
      expect(messagesOfType(reloaded.messages, 'unknown-tool-use')).toEqual([]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-PERM.02-OPENCODE-SCRIPTED-03] [TLV5-PERM.07-OPENCODE-SCRIPTED-01] cancels a pending question once on interrupt and leaves the next turn clean', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_interrupted',
      'question',
      {
        questions: [{
          header: 'Interrupt',
          question: 'Continue this turn?',
          options: [{ label: 'Continue', description: 'Continue the active turn.' }],
        }],
      },
    )]);

    await withIntegrationFixture('opencode-question-interrupt', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'ask-user-question-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Interrupted OpenCode question request was not found.');
      }
      const permissionOccurrenceId = permission.message.permissionOccurrenceId;
      const pending = await fixture.client.getMessages(chatId);
      expectPendingPermission(pending, permissionOccurrenceId);
      const beforeStop = await fixture.client.getChatSnapshot(chatId, 0);
      expect(beforeStop.transientFeed.rows).toContainEqual(permission);
      const staleControl = {
        serverInstanceId: beforeStop.transientFeed.serverInstanceId,
        chatId,
        runId: permission.runId,
        permissionOccurrenceId,
      };
      const native = await openCodeNativeSession(fixture, chatId);

      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({
        clientRequestId: crypto.randomUUID(),
        chatId,
      })).toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForSessionStopped(chatId, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some((entry) => entry.message.type === 'permission-cancelled'
            && entry.message.permissionOccurrenceId
              === permissionOccurrenceId),
        'OpenCode question cancellation',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );

      const stopped = await fixture.client.getMessages(chatId);
      expectPermissionTerminal(pending, stopped, permissionOccurrenceId, { type: 'permission-cancelled' });
      const afterStop = await fixture.client.getChatSnapshot(chatId, 0);
      expect(afterStop.transientFeed.serverInstanceId).toBe(staleControl.serverInstanceId);
      expect(afterStop.transientFeed.rows.some(row => row.permissionOccurrenceId === permissionOccurrenceId)).toBe(false);
      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: staleControl,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'Stopped question',
        },
      }))).toMatchObject({
        status: 409,
        body: { errorCode: 'PERMISSION_NOT_ACTIONABLE', retryable: false },
      });

      testEnvironment.model.reset();
      const recoveryReply = 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_RECOVERY_REPLY';
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_RECOVERY_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });

      const recovered = await fixture.client.getMessages(chatId);
      expect(recovered.transcriptViewId).toBe(stopped.transcriptViewId);
      expect(permissionLifecycle(recovered)).toEqual(permissionLifecycle(stopped));
      expect(messagesOfType(recovered.messages, 'unknown-tool-use')).toEqual([]);
      expect(testEnvironment.model.requests().map(({ sessionIdHeader, lastUserText }) => ({
        sessionIdHeader, lastUserText,
      }))).toEqual([
        { sessionIdHeader: native.agentSessionId, lastUserText: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_PROMPT' },
        { sessionIdHeader: native.agentSessionId, lastUserText: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_RECOVERY_PROMPT' },
      ]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('delivers steering accepted during a pending question exactly once', async () => {
    const testEnvironment = requireEnvironment();
    const reply = 'SCRIPTED_OPENCODE_QUESTION_STEER_REPLY';
    const steering = 'SCRIPTED_OPENCODE_QUESTION_STEER_GUIDANCE';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_steered',
      'question',
      {
        questions: [{
          header: 'Mode',
          question: 'Which mode?',
          options: [{ label: 'Careful', description: 'Check each boundary.' }],
        }],
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-question-steer', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_STEER_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'ask-user-question-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Steered OpenCode question request was not found.');
      }

      expect(await fixture.client.steer({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content: steering,
      })).toMatchObject({ status: 'accepted', turnId: turn.turnId });
      expect(await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: [{
            questionId: 'question-1',
            selectedOptionIds: ['question-1-option-1'],
          }],
        },
      })).toMatchObject({ status: 'accepted' });

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.userTexts.filter((text) => text === steering)).toHaveLength(1);
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'permission-resolved',
      )).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('keeps a pending question inert after restart and rejects its stale control', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_stale',
      'question',
      {
        questions: [{
          header: 'Restart',
          question: 'Keep this request active?',
          options: [{ label: 'No', description: 'Leave the old request inert.' }],
        }],
      },
    )]);

    await withIntegrationFixture('opencode-question-restart', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_RESTART_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'ask-user-question-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Restarted OpenCode question request was not found.');
      }
      const beforeRestart = await fixture.client.getChatSnapshot(chatId, 0);
      const staleControl = {
        serverInstanceId: beforeRestart.transientFeed.serverInstanceId,
        chatId,
        runId: permission.runId,
        permissionOccurrenceId: permission.permissionOccurrenceId,
      };

      await fixture.restartGarcon();

      const restarted = await fixture.client.getChatSnapshot(chatId, 0);
      expect(restarted.transientFeed.serverInstanceId).not.toBe(staleControl.serverInstanceId);
      expect(restarted.transientFeed.rows).toEqual([]);
      const transcript = await fixture.client.getMessages(chatId);
      const durableRequests = messagesOfType(transcript.messages, 'permission-request');
      expect(durableRequests).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
        }),
      ]);
      expect(durableRequests[0]?.requestedTool.type).toBe('ask-user-question-tool-use');
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([]);

      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: staleControl,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'The server restarted',
        },
      }))).toMatchObject({
        status: 409,
        body: {
          errorCode: 'PERMISSION_NOT_ACTIONABLE',
          retryable: false,
        },
      });
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'permission-resolved',
      )).toEqual([]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('rejects Skip without letting manual bypass hide the question', async () => {
    const testEnvironment = requireEnvironment();
    const reply = 'SCRIPTED_OPENCODE_QUESTION_SKIPPED_REPLY';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_skipped',
      'question',
      {
        questions: [{
          header: 'Continue',
          question: 'Continue?',
          options: [{ label: 'Yes', description: 'Continue.' }],
        }],
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-question-skip', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_SKIPPED_PROMPT',
        permissionMode: 'manualBypass',
      }));

      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (
        permission.message.type !== 'permission-request'
        || permission.message.requestedTool.type !== 'ask-user-question-tool-use'
      ) {
        throw new Error('OpenCode question permission request was not found.');
      }
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'User skipped question',
        },
      });

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-finished');

      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: 'SCRIPTED_OPENCODE_QUESTION_SKIPPED_RECOVERY_PROMPT',
        permissionMode: 'manualBypass',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: reply,
        afterIndex: recoveryCursor,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'ask-user-question-tool-use')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'unknown-tool-use')).toEqual([]);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allowed: false,
        }),
      ]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('rejects an empty question request instead of leaving the turn blocked', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_empty',
      'question',
      { questions: [] },
    )]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-question-empty', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_EMPTY_QUESTION_PROMPT',
        permissionMode: 'bypassPermissions',
      }));

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-finished');
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('rejects a partially unrenderable question request instead of shifting answers', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_gap',
      'question',
      {
        questions: [
          {
            header: 'Hidden',
            question: '',
            options: [{ label: 'Wrong answer', description: 'Must not receive a later answer.' }],
          },
          {
            header: 'Visible',
            question: 'SCRIPTED_OPENCODE_PERMISSION_QUESTION_GAP_VISIBLE',
            options: [
              { label: 'Yes', description: 'Choose yes.' },
              { label: 'No', description: 'Choose no.' },
            ],
          },
        ],
      },
    )]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-question-gap', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_PERMISSION_QUESTION_GAP_PROMPT',
        permissionMode: 'bypassPermissions',
      }));

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-finished');
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('surfaces a task child blocker without exposing its transcript', async () => {
    const testEnvironment = requireEnvironment();
    const childReply = marker('TASK_CHILD_REPLY');
    const finalReply = marker('TASK_PARENT_REPLY');
    const repeatedCommand = 'printf %s SCRIPTED_OPENCODE_TASK_CHILD_COMMAND';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_parent_task',
      'task',
      {
        subagent_type: 'general',
        description: 'Exercise a child blocker',
        prompt: 'Run the repeated command, then return the child marker.',
      },
    )]);
    testEnvironment.model.scriptTurn([
      chatCompletionsToolUse('call_child_bash_1', 'bash', { command: repeatedCommand }),
      chatCompletionsToolUse('call_child_bash_2', 'bash', { command: repeatedCommand }),
      chatCompletionsToolUse('call_child_bash_3', 'bash', { command: repeatedCommand }),
    ]);
    testEnvironment.model.scriptTurn([chatCompletionsText(childReply)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(finalReply)]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-task-child-permission', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('TASK_CHILD_PROMPT'),
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'request-permissions-tool-use'
          && row.message.requestedTool.reason === 'DoomLoop',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('OpenCode task child permission request was not found.');
      }
      const decision = await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      });
      expect(decision.status).toBe('accepted');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: finalReply,
        afterIndex: cursor,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'task-tool-use')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'bash-tool-use')).toEqual([]);
      expect(JSON.stringify(transcript.messages)).toContain(childReply);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allowed: true,
        }),
      ]);
      expect(fixture.executionLogs.filter((line) => (
        line.includes('Ignoring an OpenCode event without an operation identity')
      ))).toHaveLength(1);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(4);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('surfaces a nested task blocker through its exact ancestor operation', async () => {
    environment?.dispose();
    environment = startScriptedOpenCodeTestEnvironment({
      nestedTaskAgent: true,
      subagentDepth: 2,
    });
    const testEnvironment = requireEnvironment();
    const grandchildReply = 'SCRIPTED_OPENCODE_PERMISSION_TASK_GRANDCHILD_REPLY';
    const childReply = 'SCRIPTED_OPENCODE_PERMISSION_TASK_NESTED_CHILD_REPLY';
    const finalReply = 'SCRIPTED_OPENCODE_PERMISSION_TASK_NESTED_PARENT_REPLY';
    const repeatedCommand = 'printf %s SCRIPTED_OPENCODE_PERMISSION_TASK_NESTED_COMMAND';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_nested_parent_task',
      'task',
      {
        subagent_type: 'scripted-nested',
        description: 'Start nested child',
        prompt: 'Start another scripted nested task and return only the child marker.',
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_nested_child_task',
      'task',
      {
        subagent_type: 'scripted-nested',
        description: 'Exercise nested blocker',
        prompt: 'Run the repeated command, then return only the grandchild marker.',
      },
    )]);
    testEnvironment.model.scriptTurn([
      chatCompletionsToolUse('call_nested_bash_1', 'bash', { command: repeatedCommand }),
      chatCompletionsToolUse('call_nested_bash_2', 'bash', { command: repeatedCommand }),
      chatCompletionsToolUse('call_nested_bash_3', 'bash', { command: repeatedCommand }),
    ]);
    testEnvironment.model.scriptTurn([chatCompletionsText(grandchildReply)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(childReply)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(finalReply)]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-task-nested-permission', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_PERMISSION_TASK_NESTED_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'request-permissions-tool-use'
          && row.message.requestedTool.reason === 'DoomLoop',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('OpenCode nested task permission request was not found.');
      }
      const decision = await fixture.client.sendPermissionDecision({
        clientRequestId: '00000000-0000-4000-8000-000000000731',
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      });
      expect(decision.status).toBe('accepted');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: finalReply,
        afterIndex: cursor,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'task-tool-use')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'bash-tool-use')).toEqual([]);
      expect(JSON.stringify(transcript.messages)).toContain(childReply);
      expect(JSON.stringify(transcript.messages)).not.toContain(grandchildReply);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allowed: true,
        }),
      ]);
      expect(fixture.executionLogs.filter((line) => (
        line.includes('Ignoring an OpenCode event without an operation identity')
      ))).toHaveLength(1);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(6);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('auto-replies once in manualBypass without emitting a user permission row', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('MANUAL_BYPASS_OUTPUT');
    const reply = marker('MANUAL_BYPASS_REPLY');
    const command = `printf %s ${toolMarker} > manual-bypass-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_manual_bypass', 'bash', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-manual-bypass', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('MANUAL_BYPASS_PROMPT'),
        permissionMode: 'manualBypass',
      }));

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await readMarker(fixture.dirs.project, 'manual-bypass-marker.txt'))
        .toBe(toolMarker);

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('emits no permission request in bypassPermissions mode', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('BYPASS_OUTPUT');
    const reply = marker('BYPASS_REPLY');
    const command = `printf %s ${toolMarker} > bypass-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_bypass', 'bash', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-bypass', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('BYPASS_PROMPT'),
        permissionMode: 'bypassPermissions',
      }));

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await readMarker(fixture.dirs.project, 'bypass-marker.txt')).toBe(toolMarker);

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(fixture.client.eventsSince(cursor).some((event) =>
        event.type === 'chat-messages'
        && event.chatId === chatId
        && event.messages.some((entry) => entry.message.type === 'permission-request')
      )).toBe(false);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);
});

function permissionLifecycle(page: ChatMessagesPage) {
  return page.messages.filter(({ message }) =>
    message.type === 'permission-request' || message.type === 'permission-resolved'
    || message.type === 'permission-cancelled' || message.type === 'permission-expired');
}

function expectPendingPermission(page: ChatMessagesPage, permissionOccurrenceId: string): void {
  expect(permissionLifecycle(page)).toEqual([
    expect.objectContaining({
      ordinal: expect.any(Number),
      message: expect.objectContaining({ type: 'permission-request', permissionOccurrenceId }),
    }),
  ]);
}

function expectPermissionTerminal(
  pending: ChatMessagesPage,
  settled: ChatMessagesPage,
  permissionOccurrenceId: string,
  terminal: { type: 'permission-resolved'; allowed: boolean } | { type: 'permission-cancelled' },
): void {
  const [request] = permissionLifecycle(pending);
  if (!request) throw new Error('Missing the original durable permission request.');
  const lifecycle = permissionLifecycle(settled);
  expect(settled.chatId).toBe(pending.chatId);
  expect(settled.transcriptViewId).toBe(pending.transcriptViewId);
  expect(lifecycle).toEqual([
    request,
    expect.objectContaining({
      ordinal: expect.any(Number),
      message: expect.objectContaining({ ...terminal, permissionOccurrenceId }),
    }),
  ]);
  expect(lifecycle[1]!.ordinal).toBeGreaterThan(request.ordinal);
}

async function waitForToolPermissionRequest(
  client: GarconTestClient,
  chatId: string,
  cursor: number,
): Promise<string> {
  const permission = await client.waitForTransientPermission(
    chatId,
    () => true,
    { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
  if (permission.message.type !== 'permission-request') {
    throw new Error('OpenCode tool permission request was not found.');
  }
  expect(permission.message.requestedTool.type).toBe('request-permissions-tool-use');
  return permission.message.permissionOccurrenceId;
}

async function readMarker(projectDir: string, name: string): Promise<string> {
  return readFile(join(projectDir, name), 'utf8');
}

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  return requireEnvironment();
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_PERMISSION_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
