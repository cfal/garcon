import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { ChatSessionCreatedMessage } from '../../../contract/ws-events.js';
import {
  assistantContents,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import {
  chatCompletionsText,
  chatCompletionsToolUse,
} from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import {
  expectFinished,
  LIVE_TURN_TIMEOUT_MS,
  reloadUntilNativeContains,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  PI_TEST_CLAMPED_THINKING_MODEL,
  PI_TEST_MODEL,
  piNativeSession,
  scriptedPiRunRequest,
  scriptedPiStartRequest,
  startScriptedPiTestEnvironment,
  type ScriptedPiTestEnvironment,
} from '../../support/scripted-pi.js';
import { rejectionOf } from '../../support/promise-assertions.js';

// The real pinned Pi CLI runs the whole turn -- spawn, local tool execution, JSONL session
// persistence -- while the model behind it is a deterministic script. This suite remains the
// transport-neutral regression contract for the long-lived RPC runtime.
let environment: ScriptedPiTestEnvironment | undefined;

describe('Pi against a scripted model', () => {
  beforeEach(() => {
    environment = startScriptedPiTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('creates the session identity before the first turn settles', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('FIRST_REPLY');
    const prompt = marker('FIRST_PROMPT');
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_first', 'bash', {
      command: `printf %s ${marker('TOOL')}`,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('pi-scripted-session-created', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      if (!turn.turnId) throw new Error('Pi start response omitted its turn id.');

      const created = await fixture.client.waitForEvent(
        (event): event is ChatSessionCreatedMessage =>
          event.type === 'chat-session-created' && event.chatId === chatId,
        'pi session created',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(created.chatId).toBe(chatId);

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expectFinished(terminal.type);

      // Session identity must be established before the turn settles; the transcript and the
      // registry both expose it immediately after.
      const events = fixture.client.eventsSince(cursor);
      const createdIndex = events.findIndex((event) => event.type === 'chat-session-created');
      const terminalIndex = events.findIndex((event) =>
        event.type === 'agent-run-finished' && event.chatId === chatId);
      expect(createdIndex).toBeGreaterThanOrEqual(0);
      expect(terminalIndex).toBeGreaterThan(createdIndex);

      const native = await piNativeSession(fixture, chatId);
      expect(native.agentSessionId.length).toBeGreaterThan(0);
      // Locked explicitly: findPiSessionFileBySessionId, the transcript index source, and
      // fork all parse this shape.
      expect(native.path).toMatch(/\/\d{4}-\d{2}-\d{2}T[\d-]+Z_[0-9a-f-]+\.jsonl$/);
      const sessionDir = fixture.executionDirs.home.endsWith('/')
        ? fixture.executionDirs.home
        : `${fixture.executionDirs.home}/`;
      expect(native.path.startsWith(sessionDir)).toBe(true);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('publishes a boundary when the pinned Pi CLI automatically compacts', async () => {
    environment?.dispose();
    // Distinguishes the old turn-prefix cap (half the 8192 reserve) from the model's 8192 output limit.
    environment = startScriptedPiTestEnvironment({ compaction: { keepRecentTokens: 1, reserveTokens: 8192 } });
    const testEnvironment = environment;
    const prompt = marker('COMPACTION_PROMPT');
    const reply = marker('COMPACTION_REPLY');
    const summary = marker('COMPACTION_SUMMARY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(reply, {
      usage: {
        prompt_tokens: 120_000,
        completion_tokens: 1_000,
        total_tokens: 121_000,
      },
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(summary)]);

    await withIntegrationFixture('pi-scripted-compaction', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });

      const native = await piNativeSession(fixture, chatId);
      expect(await readFile(native.path, 'utf8')).toContain('"totalTokens":121000');
      const transcript = await fixture.client.getMessages(chatId);
      expect(transcript.messages.map(({ message }) => message.type)).toEqual([
        'user-message',
        'assistant-message',
        'compaction',
      ]);
      expect(messagesOfType(transcript.messages, 'compaction')).toEqual([
        expect.objectContaining({
          trigger: 'auto',
          summary: expect.stringContaining(summary),
          preTokens: 121_000,
        }),
      ]);
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]!.body).not.toHaveProperty('max_tokens');
      expect(requests[1]!.body.max_completion_tokens).toBe(8192);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('accepts Pi-clamped thinking for a model without an off level', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('CLAMPED_THINKING_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('pi-scripted-clamped-thinking', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('CLAMPED_THINKING_PROMPT'),
        model: PI_TEST_CLAMPED_THINKING_MODEL,
        thinkingMode: 'none',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('streams tool use and results before the turn terminal events', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('TOOL_OUTPUT');
    const reply = marker('TOOL_TURN_REPLY');
    const command = `printf %s ${toolMarker}`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_tool_turn', 'bash', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('pi-scripted-tool-turn', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('TOOL_TURN_PROMPT'),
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
        (message) => message.command === command,
      );
      if (!bash) throw new Error('Pi shell tool use was not rendered.');
      const result = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === bash.toolId,
      );
      expect(result?.isError).toBe(false);
      expect(JSON.stringify(result?.content)).toContain(toolMarker);

      // WS order contract: every chat-messages delivery for the turn precedes its terminal
      // events.
      const events = fixture.client.eventsSince(cursor);
      const lastMessages = events.map((event, index) => ({ event, index }))
        .filter(({ event }) => event.type === 'chat-messages' && event.chatId === chatId)
        .at(-1);
      const terminalIndex = events.findIndex((event) =>
        event.type === 'agent-run-finished' && event.chatId === chatId);
      if (!lastMessages) throw new Error('Turn delivered no chat-messages events.');
      expect(terminalIndex).toBeGreaterThan(lastMessages.index);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('[TLV5-L07.03-PI-SCRIPTED-01] accumulates transcript and preview across a second turn on the same session', async () => {
    const testEnvironment = requireEnvironment();
    const firstPrompt = marker('RESUME_FIRST_PROMPT');
    const firstReply = marker('RESUME_FIRST_REPLY');
    const secondPrompt = marker('RESUME_SECOND_PROMPT');
    const secondReply = marker('RESUME_SECOND_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(firstReply)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(secondReply)]);

    await withIntegrationFixture('pi-scripted-resume', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: firstPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: first.turnId,
        marker: firstReply,
        afterIndex: firstCursor,
      });
      const nativeAfterFirst = await piNativeSession(fixture, chatId);
      const sizeAfterFirst = (await readFile(nativeAfterFirst.path)).length;

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        command: secondPrompt,
        permissionMode: 'default',
        thinkingMode: 'none',
        agentSettings: { ownerId: 'pi', schemaVersion: 1, values: {} },
        model: PI_TEST_MODEL,
      });
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: second.turnId,
        marker: secondReply,
        afterIndex: secondCursor,
      });

      const nativeAfterSecond = await piNativeSession(fixture, chatId);
      expect(nativeAfterSecond.path).toBe(nativeAfterFirst.path);
      expect(nativeAfterSecond.agentSessionId).toBe(nativeAfterFirst.agentSessionId);
      expect((await readFile(nativeAfterSecond.path)).length).toBeGreaterThan(sizeAfterFirst);

      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([firstPrompt, secondPrompt]);
      const assistants = assistantContents(transcript.messages);
      expect(assistants.some((content) => content.includes(firstReply))).toBe(true);
      expect(assistants.some((content) => content.includes(secondReply))).toBe(true);
      const preview = (await fixture.client.listChats()).sessions.find(
        (entry) => entry.id === chatId,
      )?.preview.lastMessage;
      expect(preview).toContain(secondReply);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('resumes the same native session through the publisher issued after transcript reload', async () => {
    environment?.dispose();
    environment = startScriptedPiTestEnvironment({ extensionSource: `
export default function (pi) {
  pi.on('agent_end', ({ messages }) => {
    const message = messages.findLast(({ role }) => role === 'assistant');
    if (message) pi.appendUsage({ kind: 'synthetic-subagent', provider: message.provider,
      model: message.model, usage: message.usage });
  });
}
` });
    const testEnvironment = requireEnvironment();
    const firstPrompt = marker('RELOAD_FIRST_PROMPT');
    const firstReply = marker('RELOAD_FIRST_REPLY');
    const secondPrompt = marker('RELOAD_SECOND_PROMPT');
    const secondReply = marker('RELOAD_SECOND_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(firstReply)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(secondReply)]);

    await withIntegrationFixture('pi-scripted-reload-routing', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: firstPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: first.turnId,
        marker: firstReply,
        afterIndex: firstCursor,
      });
      const sessionBeforeReload = await piNativeSession(fixture, chatId);
      expect(await readFile(sessionBeforeReload.path, 'utf8')).toContain('"kind":"synthetic-subagent"');
      const beforeReload = await fixture.client.getMessages(chatId);
      expect(beforeReload.messages.map(({ message }) => message.type)).toEqual(['user-message', 'assistant-message']);

      await reloadUntilNativeContains(fixture, chatId, firstReply);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(beforeReload.transcriptViewId);
      expect(reloaded.messages.map(({ message }) => message.type)).toEqual(['user-message', 'assistant-message']);
      expect(userContents(reloaded.messages)).toEqual([firstPrompt]);
      expect(assistantContents(reloaded.messages)).toEqual([firstReply]);

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(scriptedPiRunRequest({
        chatId,
        command: secondPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: second.turnId,
        marker: secondReply,
        afterIndex: secondCursor,
      });

      const finalPage = await fixture.client.getMessages(chatId);
      expect(finalPage.transcriptViewId).toBe(reloaded.transcriptViewId);
      expect(userContents(finalPage.messages)).toEqual([firstPrompt, secondPrompt]);
      expect(assistantContents(finalPage.messages)).toEqual([firstReply, secondReply]);
      const sessionAfterReload = await piNativeSession(fixture, chatId);
      expect(sessionAfterReload.agentSessionId).toBe(sessionBeforeReload.agentSessionId);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('exposes the scripted model in the catalog and rejects the default model', async () => {
    const testEnvironment = requireEnvironment();
    await withIntegrationFixture('pi-scripted-catalog', async (fixture) => {
      const catalog = await fixture.client.listAgentCatalog();
      const pi = catalog.agents.find((agent) => agent.id === 'pi');
      if (!pi) throw new Error('Pi agent was not listed in the catalog.');
      expect(pi.models.map((model) => model.value)).toContain(PI_TEST_MODEL);
      // The catalog derives the capability from the integration facet.
      expect((pi as { supportsSteering?: boolean }).supportsSteering ?? false).toBe(true);

      testEnvironment.model.scriptTurn([chatCompletionsText(marker('UNUSED_DEFAULT_REPLY'))]);
      expect(await rejectionOf(fixture.client.startChat(scriptedPiStartRequest({
        chatId: fixture.newChatId(),
        projectPath: fixture.dirs.project,
        command: marker('DEFAULT_MODEL_PROMPT'),
        model: 'default',
      }), 'refusedPiDefaultModel'))).toMatchObject({
        status: 500, body: { errorCode: 'INTERNAL_ERROR', error: 'Internal server error' },
      });
      testEnvironment.model.reset();
    }, withScriptedPi());
  }, 120_000);

  test('discovers and selects a slash-containing provider over an overlapping provider prefix', async () => {
    const testEnvironment = requireEnvironment();
    const model = 'garcon-fake/region/fake-model';
    const reply = marker('SLASH_PROVIDER_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);
    await withIntegrationFixture('pi-scripted-slash-provider', async (fixture) => {
      const catalog = await fixture.client.listAgentCatalog();
      expect(catalog.agents.find((agent) => agent.id === 'pi')?.models.map((option) => option.value))
        .toContain(model);
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'select slash provider', model,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      expect(testEnvironment.model.requests()[0]?.body.model).toBe('fake-model');
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      async prepareWorkspace(directories) {
        await testEnvironment.prepareWorkspace(directories);
        const modelsPath = join(directories.home, '.pi', 'agent', 'models.json');
        const configuration = JSON.parse(await readFile(modelsPath, 'utf8'));
        configuration.providers['garcon-fake/region'] = configuration.providers['garcon-fake'];
        await writeFile(modelsPath, JSON.stringify(configuration), { mode: 0o600 });
      },
    });
  }, 120_000);

  test('generates chat titles through the unchanged single-query path', async () => {
    const testEnvironment = requireEnvironment();
    const title = marker('SCRIPTED_TITLE');
    // First scripted turn answers the chat's start turn; the second answers the title
    // single query (runSingleQuery uses --mode text --no-session --no-tools).
    testEnvironment.model.scriptTurn([chatCompletionsText(marker('TITLE_TURN_REPLY'))]);
    testEnvironment.model.scriptTurn([chatCompletionsText(title)]);

    await withIntegrationFixture('pi-scripted-title', async (fixture) => {
      // Explicit target with auto-generation disabled: only the explicit call below runs the
      // single query, so the scripted turn is consumed deterministically.
      await fixture.client.updateSettings({
        ui: {
          chatTitle: {
            executorId: fixture.client.executorId,
            enabled: false,
            agentId: 'pi',
            model: PI_TEST_MODEL,
            apiProviderId: null,
            modelEndpointId: null,
            modelProtocol: null,
            thinkingMode: 'none',
          },
        },
      });
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('TITLE_SOURCE_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        afterIndex: cursor,
      });
      const generated = await fixture.client.generateChatTitle({
        chatId,
        message: 'A conversation about scripted pi titles.',
      });
      expect(generated.success).toBe(true);
      const entry = (await fixture.client.listChats()).sessions.find(
        (session) => session.id === chatId,
      );
      expect(entry?.title).toContain(title);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);
});

function requireEnvironment(): ScriptedPiTestEnvironment {
  if (!environment) throw new Error('Scripted Pi environment was not initialized.');
  return environment;
}

function withScriptedPi(): {
  serverEnvironment: Record<string, string>;
  prepareWorkspace: ScriptedPiTestEnvironment['prepareWorkspace'];
} {
  const testEnvironment = requireEnvironment();
  return {
    serverEnvironment: testEnvironment.serverEnvironment,
    prepareWorkspace: testEnvironment.prepareWorkspace,
  };
}

function marker(label: string): string {
  return `SCRIPTED_PI_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
