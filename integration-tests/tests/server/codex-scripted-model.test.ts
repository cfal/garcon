import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { isRecord } from '../../../contract/json.js';
import {
  assistantContents,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import {
  codexAssistantMessage,
  codexCodeModeCall,
  codexExecCommandCall,
  type CodexScriptedFault,
} from '../../support/fake-codex-model.js';
import { acceptPermissionReview } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';

describe('Codex against a scripted model', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment();
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test('completes a scripted tool turn end to end', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const marker = `GARCON_SCRIPTED_CODEX_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_DONE_${crypto.randomUUID().replaceAll('-', '')}`;
    testEnvironment.model.scriptTurn([codexExecCommandCall('call_1', `echo ${marker}`)]);
    testEnvironment.model.scriptTurn([codexAssistantMessage(reply)]);

    await withIntegrationFixture('codex-scripted-model', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'Run the scripted command.',
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });

      const transcript = await fixture.client.getMessages(chatId);
      const bash = messagesOfType(transcript.messages, 'bash-tool-use').find(
        (message) => message.command.includes(`echo ${marker}`),
      );
      if (!bash) throw new Error('Scripted Codex shell tool use was not rendered.');
      const result = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === bash.toolId,
      );
      expect(result?.isError).toBe(false);
      expect(JSON.stringify(result?.content)).toContain(marker);

      const commandIndex = transcript.messages.findIndex((entry) => (
        entry.message.type === 'bash-tool-use' && entry.message.toolId === bash.toolId
      ));
      expect(commandIndex).toBeGreaterThanOrEqual(0);
      const observedTail = transcript.messages.slice(commandIndex);
      const commandOrdinal = observedTail[0]!.ordinal;
      expect(observedTail.map((entry) => [entry.ordinal, entry.message.type])).toEqual([
        [commandOrdinal, 'bash-tool-use'],
        [commandOrdinal + 1, 'tool-result'],
        [commandOrdinal + 2, 'assistant-message'],
      ]);
      expect(observedTail.at(-1)!.message).toMatchObject({
        type: 'assistant-message',
        content: reply,
      });

      const requests = testEnvironment.model.requests();
      expect(requests).toHaveLength(2);
      expect(requests[0].lastUserText).toContain('Run the scripted command.');
      expect(requests[1].functionCallOutputs).toHaveLength(1);
      expect(requests[1].functionCallOutputs[0].callId).toBe('call_1');
      expect(requests[1].functionCallOutputs[0].output).toContain(marker);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    });
  });

  test('executes Terra Code Mode tools using its published Responses Lite metadata', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const marker = 'SCRIPTED_TERRA_COMMAND_OUTPUT';
    const reply = 'SCRIPTED_TERRA_COMMAND_FINISHED';
    const requestIndex = testEnvironment.model.requests().length;
    testEnvironment.model.scriptTurn([codexCodeModeCall(
      'call_terra_exec',
      `text((await tools.exec_command({cmd: "printf ${marker}"})).output);`,
    )]);
    testEnvironment.model.scriptTurn((request) => {
      const items = Array.isArray(request.body.input) ? request.body.input : [];
      const output = items.find((item) => isRecord(item)
        && item.type === 'custom_tool_call_output' && item.call_id === 'call_terra_exec');
      if (!isRecord(output)) throw new Error('Terra Code Mode output is missing.');
      expect(JSON.stringify(output.output)).toContain(marker);
      return [codexAssistantMessage(reply)];
    });

    await withIntegrationFixture('codex-scripted-terra-code-mode', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat({
        ...liveCodexStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: 'Run the scripted Terra command.',
          permissionMode: 'bypassPermissions',
        }),
        model: 'gpt-6.1-terra',
        thinkingMode: 'none',
      });
      await waitForVisibleResponse({
        fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor,
      });

      const { messages } = await fixture.client.getMessages(chatId);
      const commands = messagesOfType(messages, 'bash-tool-use')
        .filter((message) => message.command.includes(`printf ${marker}`));
      expect(commands).toHaveLength(1);
      const results = messagesOfType(messages, 'tool-result')
        .filter((message) => message.toolId === commands[0]?.toolId);
      expect(results).toHaveLength(1);
      expect(results[0]?.isError).toBe(false);
      expect(JSON.stringify(results[0]?.content)).toContain(marker);
      expect(assistantContents(messages).filter((content) => content === reply)).toHaveLength(1);

      const requests = testEnvironment.model.requests().slice(requestIndex);
      expect(requests).toHaveLength(2);
      for (const request of requests) {
        expect(request.body).toMatchObject({
          model: 'gpt-6.1-terra',
          reasoning: { effort: 'low', context: 'all_turns' },
          parallel_tool_calls: false,
        });
        expect(request.body).not.toHaveProperty('tools');
        expect(request.body.input).toEqual(expect.arrayContaining([
          expect.objectContaining({ type: 'additional_tools', role: 'developer' }),
        ]));
      }
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: {
        ...testEnvironment.serverEnvironment,
        OPENAI_API_KEY: 'garcon-scripted-terra-catalog-key',
      },
      prepareWorkspace: (directories) => testEnvironment.prepareWorkspace(directories, {
        useFixtureModelCatalog: false,
      }),
    });
  }, 120_000);

  test('holds a model request while the chat remains processing', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const reply = `SCRIPTED_HELD_${crypto.randomUUID().replaceAll('-', '')}`;
    const held = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(reply)]);

    await withIntegrationFixture('codex-scripted-held-model', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'Wait for the held scripted response.',
        permissionMode: 'bypassPermissions',
      }));
      await held.requested;
      expect((await fixture.client.ping()).processing).toEqual({
        outcome: 'snapshot',
        chats: [{ chatId, phase: 'running' }],
      });

      held.release();
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    });
  });

  test('keeps persisted user, command, and assistant items exact-once from a partial view', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const initialReply = `SCRIPTED_INITIAL_${crypto.randomUUID().replaceAll('-', '')}`;
    const continuedPrompt = `Continue ${crypto.randomUUID()}.`;
    const continuedReply = `SCRIPTED_CONTINUED_${crypto.randomUUID().replaceAll('-', '')}`;
    const commandMarker = `COMMAND_${crypto.randomUUID().replaceAll('-', '')}`;
    const commandCallId = 'call_partial_view_command';
    testEnvironment.model.scriptTurn([codexAssistantMessage(initialReply)]);

    await withIntegrationFixture('codex-scripted-page-revalidation', async (fixture) => {
      const chatId = fixture.newChatId();
      const initialCursor = fixture.client.markEvents();
      const initial = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'Create persisted history for a continuation.',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: initial.turnId,
        marker: initialReply,
        afterIndex: initialCursor,
      });

      await fixture.restartGarcon();
      const partial = await fixture.client.getMessages(chatId, { limit: 1 });
      expect(partial.hasMore).toBe(true);

      testEnvironment.model.scriptTurn([
        codexExecCommandCall(commandCallId, `printf ${commandMarker}`),
      ]);
      const held = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(continuedReply)]);
      const continuedCursor = fixture.client.markEvents();
      const continuedRequest = liveCodexRunRequest({
        chatId,
        command: continuedPrompt,
        permissionMode: 'bypassPermissions',
      });
      const continued = await acceptPermissionReview((permissionConfirmation) =>
        fixture.client.runChat({ ...continuedRequest, permissionConfirmation }));
      const heldRequest = await held.requested;
      try {
        expect(heldRequest.functionCallOutputs).toHaveLength(1);
        expect(heldRequest.functionCallOutputs[0]?.callId).toBe(commandCallId);
        expect(heldRequest.functionCallOutputs[0]?.output).toContain(commandMarker);
      } finally {
        held.release();
      }

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: continued.turnId,
        marker: continuedReply,
        afterIndex: continuedCursor,
      });
      const settled = await fixture.client.getMessages(chatId);
      expect(userContents(settled.messages).filter((content) => content === continuedPrompt))
        .toHaveLength(1);
      expect(messagesOfType(settled.messages, 'bash-tool-use')
        .filter((message) => message.toolId === commandCallId)).toHaveLength(1);
      expect(messagesOfType(settled.messages, 'tool-result')
        .filter((message) => message.toolId === commandCallId)).toHaveLength(1);
      expect(assistantContents(settled.messages).filter((content) => content === continuedReply))
        .toHaveLength(1);

      const emitted = fixture.client.eventsSince(continuedCursor)
        .flatMap((event) => (
          event.type === 'chat-messages'
          && event.chatId === chatId
            ? event.messages
            : []
        ));
      expect(messagesOfType(emitted, 'bash-tool-use')
        .filter((message) => message.toolId === commandCallId)).toHaveLength(1);
      expect(messagesOfType(emitted, 'tool-result')
        .filter((message) => message.toolId === commandCallId)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    });
  }, 120_000);

  test('fails a throwing script without retrying or contaminating the next fixture', async () => {
    const failing = await startScriptedCodexTestEnvironment();
    try {
      failing.model.scriptTurn(() => { throw new Error('Synthetic callback failure'); });
      await withIntegrationFixture('codex-scripted-callback-failure', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
          chatId, projectPath: fixture.dirs.project, command: 'Synthetic failing request.',
        }));
        const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor });
        expect(terminal.type).toBe('agent-run-failed');
        expect(failing.model.requests()).toHaveLength(1);
        expect(failing.model.issues()).toHaveLength(1);
        expect(() => failing.model.assertSettled()).toThrow('Synthetic callback failure');
      }, {
        ...failing,
        extraDiagnostics: () => ({ codexModelIssues: failing.model.issues() }),
      });
    } finally {
      await failing.dispose();
    }
  }, 120_000);

  test('reloads a paginated thread after a terminal project spend limit', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const prompt = 'Synthetic spend limit request.';
    const first = testEnvironment.model.requests().length;
    testEnvironment.model.scriptFault({
      kind: 'stream-error', code: 'project_spend_limit_exceeded', message: 'Synthetic project limit.',
    });
    await withIntegrationFixture('codex-scripted-spend-limit', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveCodexStartRequest({
        chatId, projectPath: fixture.dirs.project, command: prompt,
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor });
      expect(terminal).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('spend limit') });
      await fixture.client.reloadChat(chatId);
      expect(userContents((await fixture.client.getMessages(chatId)).messages)).toContain(prompt);
      expect(testEnvironment.model.requests().slice(first)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, testEnvironment);
  }, 120_000);

  for (const fault of [
    { kind: 'http-error', status: 500, message: 'transient scripted HTTP failure' },
    {
      kind: 'http-error',
      status: 429,
      message: 'transient scripted rate limit',
      headers: { 'Retry-After': '1' },
    },
    { kind: 'stream-error', message: 'transient scripted SSE failure' },
    { kind: 'truncated-stream' },
  ] satisfies CodexScriptedFault[]) {
    const faultName = fault.kind === 'http-error' ? `${fault.kind}-${fault.status}` : fault.kind;
    test(`retries a transient ${faultName}`, async () => {
      if (!environment) throw new Error('Scripted Codex environment was not initialized.');
      const testEnvironment = environment;
      const reply = `SCRIPTED_FAULT_RECOVERY_${crypto.randomUUID().replaceAll('-', '')}`;
      const prompt = `Recover from the ${faultName} response.`;
      const requestStart = testEnvironment.model.requests().length;
      testEnvironment.model.scriptFault(fault);
      testEnvironment.model.scriptTurn([codexAssistantMessage(reply)]);

      await withIntegrationFixture(`codex-scripted-${faultName}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(liveCodexStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: prompt,
          permissionMode: 'bypassPermissions',
        }));
        await waitForVisibleResponse({
          fixture,
          chatId,
          turnId: turn.turnId,
          marker: reply,
          afterIndex: cursor,
        });

        const requests = testEnvironment.model.requests().slice(requestStart);
        expect(requests).toHaveLength(2);
        expect(requests.map((request) => request.lastUserText)).toEqual([prompt, prompt]);
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment: testEnvironment.serverEnvironment,
        prepareWorkspace: testEnvironment.prepareWorkspace,
      });
    });
  }
});
