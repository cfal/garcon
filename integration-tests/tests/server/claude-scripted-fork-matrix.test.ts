import { afterAll, afterEach, beforeAll, describe, expect, test } from 'bun:test';
import {
  access,
  appendFile,
  mkdir,
  readFile,
  readdir,
  rename,
  rmdir,
  stat,
  writeFile,
} from 'node:fs/promises';
import { dirname, join } from 'node:path';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { isRecord } from '../../../contract/json.js';
import { GarconApiError } from '../../support/garcon-client.js';
import {
  assistantContents,
  countUserContent,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import {
  type ClaudeTranscriptEntry,
  conversationalRows,
  persistedAgentSessionId,
  relocatedClaudeProfile,
} from '../../support/claude-relocated-profile.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  claudeModelInputText,
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { restartWithSeededChat } from '../../support/persisted-chat.js';
import { decodeStoredLedgerRow } from '../../support/ledger-fixture.js';
import { readPublicationLedger } from '../../support/ledger-publication-witness.js';
import { directScriptRunner, prepareScriptWorkspace } from '../../support/garcon-script.js';
import {
  expectTranscriptNotYetPersisted,
  forkAfterSourceSettles,
  forkWhenTranscriptPersists,
} from '../../support/fork-test-support.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadUntilNativeContains,
  reloadUntilNativeHasRows,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  liveClaudeRunRequest,
  liveClaudeStartRequest,
} from '../../support/live-claude.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';

interface PersistedClaudeChatRecord {
  agentSessionId: string | null;
  nativeSession: {
    ownerId: string;
    schemaVersion: number;
    value: {
      path: string;
      agentSessionId: string;
    };
  } | null;
}

interface PersistedClaudeChat extends PersistedClaudeChatRecord {
  agentSessionId: string;
  nativeSession: {
    ownerId: string;
    schemaVersion: number;
    value: {
      path: string;
      agentSessionId: string;
    };
  };
}

interface ClaudeGraph {
  sessionId: string;
  uuids: Set<string>;
}

describe('scripted Claude fork lifecycle matrix', () => {
  let environment: ScriptedClaudeTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  afterEach(() => {
    environment?.model.reset();
  });

  test('forks immediately after start while the first model request is held', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('IMMEDIATE_PROMPT');
    const reply = marker('IMMEDIATE_REPLY');
    const childPrompt = marker('IMMEDIATE_CHILD_PROMPT');
    const childReply = marker('IMMEDIATE_CHILD_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-fork-immediate', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await held.requested;
      const forkChatId = fixture.newChatId();
      try {
        await forkWhenTranscriptPersists(fixture, sourceChatId, forkChatId);
        const forkedWhileRunning = await fixture.client.getMessages(forkChatId);
        expect(userContents(forkedWhileRunning.messages)).toEqual([prompt]);
        expect(assistantContents(forkedWhileRunning.messages)).toEqual([]);
      } finally {
        held.release();
      }
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(assistantContents((await fixture.client.getMessages(forkChatId)).messages))
        .not.toContain(reply);

      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(childPrompt);
        expect(JSON.stringify(request.body.messages)).toContain(prompt);
        expect(JSON.stringify(request.body.messages)).not.toContain(reply);
        return [claudeText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const child = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: forkChatId,
        turnId: child.turnId,
        marker: childReply,
        afterIndex: childCursor,
      });

      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([prompt, childPrompt]);
      expect(assistantContents(fork.messages)).not.toContain(reply);
      expect(assistantContents(fork.messages)).toContain(childReply);
      await waitForNativeFileContains(fixture.dirs.workspace, forkChatId, childReply);
      const materialized = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'claude',
      }) as unknown as PersistedClaudeChat;
      expect(materialized.agentSessionId).toEqual(expect.any(String));
      expect(materialized.nativeSession.value.agentSessionId).toBe(
        materialized.agentSessionId,
      );
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);

  test('forks while the first turn is running a tool', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('FIRST_TOOL_PROMPT');
    const reply = marker('FIRST_TOOL_REPLY');
    const startedFile = '.claude-scripted-first-tool';
    const command = `touch ${startedFile} && sleep 5`;
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_first_tool', 'Bash', { command }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-fork-first-tool', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForFile(join(fixture.dirs.project, startedFile));

      const forkChatId = fixture.newChatId();
      await forkWhenTranscriptPersists(fixture, sourceChatId, forkChatId);
      expect(userContents((await fixture.client.getMessages(forkChatId)).messages)).toEqual([
        prompt,
      ]);
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test('forks immediately after the first turn settles', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('SETTLED_PROMPT');
    const reply = marker('SETTLED_REPLY');
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-fork-settled', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      await reloadUntilNativeContains(fixture, sourceChatId, reply);

      const forkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, sourceChatId, forkChatId);
      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([prompt]);
      expect(assistantContents(fork.messages)).toContain(reply);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test('a script of another agent forks a chat in bypass mode without running it', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const prompt = marker('SCRIPT_FORK_PROMPT');
    const reply = marker('SCRIPT_FORK_REPLY');
    model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-script-fork', async (fixture) => {
      const { client, dirs } = fixture;
      const source = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: source,
        projectPath: fixture.executionDirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId: source, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      await reloadUntilNativeContains(fixture, source, reply);

      const run = directScriptRunner(fixture, fixture.newChatId(), 'fork');
      const result = await run(`return fork_chat("${source}")`);
      expect(result).toMatchObject({
        status: 'ok',
        effects: [{ kind: 'workspace', operation: 'fork_chat', callIndex: 0, status: 'accepted' }],
      });
      const { chat_id: forkId } = result.value as { chat_id: string };
      expect((await client.listChats()).sessions.find(chat => chat.id === forkId)).toMatchObject({
        agentId: 'claude', permissionMode: 'bypassPermissions', isProcessing: false,
      });
      const { messages } = await client.getMessages(forkId);
      expect(userContents(messages)).toEqual([prompt]);
      expect(assistantContents(messages)).toContain(reply);
      const native = (chatId: string) => waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      expect((await native(forkId)).agentSessionId).not.toBe((await native(source)).agentSessionId);
      model.assertSettled();
    }, { serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace('privileged') });
  }, 120_000);

  test('a script returns what it read from a Claude child that it deletes', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const reply = marker('SCRIPT_DELETE_REPLY');
    model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-script-delete', async (fixture) => {
      const { client } = fixture;
      const parent = fixture.newChatId();
      const child = fixture.newChatId();
      const run = directScriptRunner(fixture, parent, 'read and delete');
      expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
      const cursor = client.markEvents();
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: child, projectPath: fixture.executionDirs.project, command: marker('SCRIPT_DELETE_PROMPT'),
      }));
      await waitForVisibleResponse({ fixture, chatId: child, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      await client.waitForProcessing(child, false);
      await client.put('/api/v1/chats/parent', { chatId: child, parentChatId: parent });
      expect(await run([
        `rows = read_chat("${child}")["messages"]`,
        `delete_child_chat("${child}")`,
        'return rows[-1]["message"]["content"]',
      ].join('\n'))).toMatchObject({ status: 'ok', value: reply });
      expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([parent]);
      model.assertSettled();
    }, { serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace('privileged') });
  });

  test('forks while the second turn is running a tool', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const firstPrompt = marker('SECOND_STAGE_FIRST_PROMPT');
    const firstReply = marker('SECOND_STAGE_FIRST_REPLY');
    const secondPrompt = marker('SECOND_STAGE_TOOL_PROMPT');
    const secondReply = marker('SECOND_STAGE_TOOL_REPLY');
    const startedFile = '.claude-scripted-second-tool';
    const command = `touch ${startedFile} && sleep 5`;
    testEnvironment.model.scriptTurn([claudeText(firstReply)]);
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_second_tool', 'Bash', { command }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(secondReply)]);

    await withIntegrationFixture('claude-scripted-fork-second-tool', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: firstPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: first.turnId,
        marker: firstReply,
        afterIndex: firstCursor,
      });
      await waitForNativeFileContains(fixture.dirs.workspace, sourceChatId, firstReply);

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: sourceChatId,
        command: secondPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForFile(join(fixture.dirs.project, startedFile));
      await waitForNativeFileContains(fixture.dirs.workspace, sourceChatId, secondPrompt);
      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      expect(userContents((await fixture.client.getMessages(forkChatId)).messages)).toEqual([
        firstPrompt,
        secondPrompt,
      ]);

      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: second.turnId,
        marker: secondReply,
        afterIndex: secondCursor,
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test.each(['fork', 'fork-run'])('can retry a native fork after a settings write fails (%s)', async route => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('ROLLBACK_PROMPT');
    const reply = marker('ROLLBACK_REPLY');
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture(`claude-scripted-rollback-${route}`, async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      await reloadUntilNativeContains(fixture, sourceChatId, reply);
      await waitForNativeFileContains(fixture.dirs.workspace, sourceChatId, reply);
      const persisted = await readClaudeChat(fixture.dirs.workspace, sourceChatId);
      const nativeDirectory = dirname(persisted.nativeSession.value.path);
      const histories = async () => (await readdir(nativeDirectory)).filter(name => name.endsWith('.jsonl')).sort();
      const before = await histories();
      const settings = join(fixture.dirs.workspace, 'project-settings.json');
      const backup = settings + '.saved';
      const chatId = fixture.newChatId();
      const request = {
        sourceChatId, chatId, command: marker('ROLLBACK_CHILD'),
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
        clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
      };
      const fork = () => route === 'fork-run'
        ? fixture.client.forkRunChat(request)
        : fixture.client.forkChat({ sourceChatId, chatId });
      await rename(settings, backup);
      await mkdir(settings);
      try {
        expect(await rejectionOf(fork())).toMatchObject({ status: 500 });
      } finally {
        await rmdir(settings);
        await rename(backup, settings);
      }
      const listed = await fixture.client.listChats();
      expect(listed.sessions.some(chat => chat.id === chatId)).toBe(false);
      const registry = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8')) as {
        sessions: Record<string, PersistedClaudeChatRecord>;
      };
      expect(registry.sessions[chatId]).toBeUndefined();
      expect(await histories()).toEqual(before);
      expect(await rejectionOf(access(join(fixture.dirs.workspace, 'transcript-ledgers', chatId)))).toMatchObject({ code: 'ENOENT' });
      if (route === 'fork-run') {
        const childReply = marker('ROLLBACK_CHILD_REPLY');
        testEnvironment.model.scriptTurn([claudeText(childReply)]);
        const afterIndex = fixture.client.markEvents();
        const child = await retryAfterRelease(() => fixture.client.forkRunChat(request));
        await waitForVisibleResponse({ fixture, chatId, turnId: child.turnId, marker: childReply, afterIndex });
      } else {
        await retryAfterRelease(() => fixture.client.forkChat({ sourceChatId, chatId }));
      }
      expect(assistantContents((await fixture.client.getMessages(chatId)).messages)).toContain(reply);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test('resumes a fork with messages kept through microcompaction re-appends', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('COMPACTED_PROMPT');
    const reply = marker('COMPACTED_REPLY');
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-fork-compacted', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      await reloadUntilNativeContains(fixture, sourceChatId, reply);
      await waitForNativeFileContains(fixture.dirs.workspace, sourceChatId, reply);
      const persisted = await readClaudeChat(fixture.dirs.workspace, sourceChatId);
      await appendMicrocompaction(persisted);

      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      const fork = await fixture.client.getMessages(forkChatId);
      expect(countUserContent(fork.messages, prompt)).toBe(1);
      expect(assistantContents(fork.messages).filter((content) => content === reply)).toHaveLength(1);
      const childPrompt = marker('COMPACTED_CHILD_PROMPT');
      const childReply = marker('COMPACTED_CHILD_REPLY');
      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(childPrompt);
        const messages = JSON.stringify(request.body.messages);
        expect(messages).toContain(prompt);
        expect(messages).toContain(reply);
        return [claudeText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const childTurn = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: forkChatId,
        turnId: childTurn.turnId,
        marker: childReply,
        afterIndex: childCursor,
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test('forks and reforks a transcript whose hook parent appears later in the file', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const sourcePrompt = marker('FORWARD_PARENT_SOURCE_PROMPT');
    const sourceReply = marker('FORWARD_PARENT_SOURCE_REPLY');
    const childPrompt = marker('FORWARD_PARENT_CHILD_PROMPT');
    const childReply = marker('FORWARD_PARENT_CHILD_REPLY');
    testEnvironment.model.scriptTurn([claudeText(sourceReply)]);

    await withIntegrationFixture('claude-scripted-fork-forward-parent', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const sourceCursor = fixture.client.markEvents();
      const sourceTurn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: sourcePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: sourceTurn.turnId,
        marker: sourceReply,
        afterIndex: sourceCursor,
      });
      await reloadUntilNativeContains(fixture, sourceChatId, sourceReply);
      await waitForNativeFileContains(fixture.dirs.workspace, sourceChatId, sourceReply);
      const source = await readClaudeChat(fixture.dirs.workspace, sourceChatId);
      const hookUuids = await injectOutOfOrderHookAttachments(source);

      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([sourcePrompt]);
      expect(assistantContents(fork.messages)).toContain(sourceReply);

      const forkedChat = await readClaudeChat(fixture.dirs.workspace, forkChatId);
      const forkedEntries = await readClaudeEntries(forkedChat.nativeSession.value.path);
      const entriesBySourceUuid = new Map(forkedEntries.map((entry) => [
        (entry.forkedFrom as { messageUuid?: unknown } | undefined)?.messageUuid,
        entry,
      ]));
      const hookSuccess = entriesBySourceUuid.get(hookUuids.success);
      const hookError = entriesBySourceUuid.get(hookUuids.error);
      expect(hookSuccess).toBeDefined();
      expect(hookError).toBeDefined();
      expect(forkedEntries.indexOf(hookSuccess!)).toBeLessThan(forkedEntries.indexOf(hookError!));
      expect(hookSuccess?.parentUuid).toBe(hookError?.uuid);

      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(childPrompt);
        expect(JSON.stringify(request.body.messages)).toContain(sourcePrompt);
        expect(JSON.stringify(request.body.messages)).toContain(sourceReply);
        return [claudeText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const childTurn = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: forkChatId,
        turnId: childTurn.turnId,
        marker: childReply,
        afterIndex: childCursor,
      });
      await waitForNativeFileContains(fixture.dirs.workspace, forkChatId, childReply);

      const reforkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, forkChatId, reforkChatId);
      const refork = await fixture.client.getMessages(reforkChatId);
      expect(userContents(refork.messages)).toEqual([sourcePrompt, childPrompt]);
      expect(assistantContents(refork.messages)).toEqual(expect.arrayContaining([
        sourceReply,
        childReply,
      ]));
      await expectIndependentClaudeGraphs(fixture.dirs.workspace, [
        sourceChatId,
        forkChatId,
        reforkChatId,
      ]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test('forks a never-run chat as an unmaterialized child that starts fresh', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const sourceChatId = String(Date.now() * 1_000 + 901);
    const childPrompt = marker('EMPTY_CHILD_PROMPT');
    const childReply = marker('EMPTY_CHILD_REPLY');

    await withIntegrationFixture('claude-scripted-fork-empty', async (fixture) => {
      await restartWithSeededChat(fixture, sourceChatId, {
        agentId: 'claude', model: 'haiku', permissionMode: 'bypassPermissions', thinkingMode: 'low',
      });
      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      expect((await fixture.client.getMessages(forkChatId)).messages).toEqual([]);
      expect(await readClaudeChatRecord(fixture.dirs.workspace, forkChatId)).toMatchObject({
        agentSessionId: null,
        nativeSession: null,
      });

      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(childPrompt);
        const messages = Array.isArray(request.body.messages) ? request.body.messages : [];
        expect(messages.filter((message) => isRecord(message)
          && (message.role === 'user' || message.role === 'assistant'))).toHaveLength(1);
        expect(request.toolResults).toEqual([]);
        return [claudeText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const child = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: forkChatId,
        turnId: child.turnId,
        marker: childReply,
        afterIndex: childCursor,
      });

      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([childPrompt]);
      expect(assistantContents(fork.messages)).toContain(childReply);
      const materialized = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'claude',
      }) as unknown as PersistedClaudeChat;
      expect(materialized.agentSessionId).toEqual(expect.any(String));
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);

  test('requires consent before substituting an unmaterialized whole-chat fork', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const sourceChatId = String(Date.now() * 1_000 + 902);

    await withIntegrationFixture('claude-scripted-fork-unmaterialized', async (fixture) => {
      await prepareUnmaterializedChat(fixture, sourceChatId);
      const forkChatId = fixture.newChatId();
      await expectTranscriptNotYetPersisted(fixture.client.forkChat({
        sourceChatId,
        chatId: forkChatId,
      }));

      await fixture.client.forkChat({
        sourceChatId,
        chatId: forkChatId,
        allowHandoffFork: true,
      });

      expect((await fixture.client.getMessages(forkChatId)).messages).toEqual([]);
      expect(await readClaudeChatRecord(fixture.dirs.workspace, forkChatId)).toMatchObject({
        agentSessionId: null,
        nativeSession: null,
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test.each([
    {
      kind: 'shell',
      toolName: 'Bash',
      input: { command: 'sleep 600', run_in_background: true },
      activationMarker: 'backgroundTaskId',
    },
    {
      kind: 'fork',
      toolName: 'Agent',
      input: {
        subagent_type: 'fork', description: 'Synthetic outstanding fork',
        prompt: 'Synthetic held fork directive',
      },
      activationMarker: 'async_launched',
    },
    {
      kind: 'monitor',
      toolName: 'Monitor',
      input: { command: 'sleep 600', description: 'Synthetic outstanding monitor', timeout_ms: 600_000 },
      activationMarker: '"timeoutMs"',
    },
  ])('does not inherit task notification state from an outstanding $kind task', async ({ kind, toolName, input, activationMarker }) => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const sourcePrompt = marker('BACKGROUND_SOURCE_PROMPT');
    const launchedReply = marker('BACKGROUND_LAUNCHED_REPLY');
    const childPrompt = marker('BACKGROUND_CHILD_PROMPT');
    const childReply = marker('BACKGROUND_CHILD_REPLY');
    const forkGate = Promise.withResolvers<void>();
    const forkRequested = Promise.withResolvers<void>();
    if (kind === 'monitor') {
      testEnvironment.model.scriptTurn([
        claudeToolUse('toolu_discover_monitor', 'ToolSearch', { query: 'select:Monitor', max_results: 1 }),
      ]);
    }
    testEnvironment.model.scriptTurn([claudeToolUse('toolu_background', toolName, input)]);
    for (let index = 0; index < (kind === 'fork' ? 2 : 1); index += 1) {
      testEnvironment.model.scriptTurn(async (request) => {
        if (JSON.stringify(request.body.messages).includes('<fork-boilerplate>')) {
          forkRequested.resolve();
          await forkGate.promise;
          return [claudeText('Synthetic held fork report')];
        }
        return [claudeText(launchedReply)];
      });
    }

    await withIntegrationFixture('claude-scripted-fork-background-task', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const sourceCursor = fixture.client.markEvents();
      await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: sourcePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage =>
          event.type === 'chat-messages'
          && event.chatId === sourceChatId
          && event.messages.some((entry) =>
            entry.message.type === 'assistant-message'
            && entry.message.content.includes(launchedReply)),
        'scripted Claude background launch reply',
        { afterIndex: sourceCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect((await fixture.client.ping()).processing).toEqual({
        outcome: 'snapshot',
        chats: [{ chatId: sourceChatId, phase: 'running' }],
      });
      await waitForNativeFileContains(
        fixture.dirs.workspace,
        sourceChatId,
        activationMarker,
      );
      if (kind === 'fork') await forkRequested.promise;
      const forkChatId = fixture.newChatId();
      await forkWhenTranscriptPersists(fixture, sourceChatId, forkChatId);
      expect(JSON.stringify((await fixture.client.getMessages(forkChatId)).messages))
        .not.toContain('task-notification');

      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(childPrompt);
        expect(request.lastUserText).not.toContain(sourcePrompt);
        expect(JSON.stringify(request.body.messages)).not.toContain('task-notification');
        return [claudeText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const child = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
        permissionMode: 'bypassPermissions',
      }));
      try {
        await waitForVisibleResponse({
          fixture,
          chatId: forkChatId,
          turnId: child.turnId,
          marker: childReply,
          afterIndex: childCursor,
        });
        expect(JSON.stringify((await fixture.client.getMessages(forkChatId)).messages))
          .not.toContain('task-notification');
      } finally {
        const stopCursor = fixture.client.markEvents();
        await fixture.client.stopChat({
          clientRequestId: crypto.randomUUID(),
          chatId: sourceChatId,
        });
        await fixture.client.waitForProcessing(sourceChatId, false, {
          afterIndex: stopCursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        forkGate.resolve();
      }
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);

  test('starts a prompted whole fork through the native CLI and resumes the child by its own session', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const mark = testEnvironment.model.markRequests();
    const sourcePrompt = marker('WHOLE_SOURCE_PROMPT');
    const sourceReply = marker('WHOLE_SOURCE_REPLY');
    const laterPrompt = marker('WHOLE_LATER_PROMPT');
    const laterReply = marker('WHOLE_LATER_REPLY');
    const forkPrompt = marker('WHOLE_FORK_PROMPT');
    const forkReply = marker('WHOLE_FORK_REPLY');
    const childPrompt = marker('WHOLE_CHILD_PROMPT');
    const childReply = marker('WHOLE_CHILD_REPLY');
    for (const reply of [sourceReply, laterReply, forkReply, childReply]) {
      testEnvironment.model.scriptTurn([claudeText(reply)]);
    }
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const profile = relocatedClaudeProfile(serverEnvironment);

    await withIntegrationFixture('claude-scripted-fork-prompted-whole', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      let cursor = fixture.client.markEvents();
      const sourceTurn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: sourcePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: sourceTurn.turnId, marker: sourceReply, afterIndex: cursor,
      });
      cursor = fixture.client.markEvents();
      const laterTurn = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: sourceChatId,
        command: laterPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: laterTurn.turnId, marker: laterReply, afterIndex: cursor,
      });
      const sourceSessionId = await persistedAgentSessionId(fixture.dirs, sourceChatId);
      const sourceEntries = await waitForNativeTranscript(profile, sourceSessionId, laterReply);
      const sourceRows = conversationalRows(sourceEntries);
      const tip = sourceEntries.findLast((entry) => entry.type === 'assistant'
        && JSON.stringify(entry.message).includes(laterReply))?.uuid;
      if (typeof tip !== 'string') throw new Error('Missing native entry for the latest source reply.');

      const forkChatId = fixture.newChatId();
      cursor = fixture.client.markEvents();
      const forkTurn = await fixture.client.forkRunChat({
        sourceChatId,
        chatId: forkChatId,
        command: forkPrompt,
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
      });
      await waitForVisibleResponse({
        fixture, chatId: forkChatId, turnId: forkTurn.turnId, marker: forkReply, afterIndex: cursor,
      });
      const forkSessionId = await persistedAgentSessionId(fixture.dirs, forkChatId);
      const warmLaunches = await profile.launches();
      expect(warmLaunches).toEqual([
        { resume: null, session: sourceSessionId, at: null, fork: false },
        { resume: sourceSessionId, session: forkSessionId, at: tip, fork: true },
      ]);
      await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'claude',
      });

      await fixture.restartGarcon();
      cursor = fixture.client.markEvents();
      const childTurn = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId: forkChatId, turnId: childTurn.turnId, marker: childReply, afterIndex: cursor,
      });

      expect(await profile.launches()).toEqual([...warmLaunches, {
        resume: forkSessionId, session: null, at: null, fork: false,
      }]);
      expect(conversationalRows(await profile.transcript(sourceSessionId))).toEqual(sourceRows);
      const requests = testEnvironment.model.requestsSince(mark);
      expect(requests).toHaveLength(4);
      const [forkRequest, childRequest] = requests.slice(2);
      expect(forkRequest.body.model).toBe(requests[0].body.model);
      expect(childRequest.body.model).toBe(requests[0].body.model);
      const sourceAndLater = [sourcePrompt, sourceReply, laterPrompt, laterReply];
      for (const text of [...sourceAndLater, forkPrompt]) {
        expect(claudeModelInputText(forkRequest)).toContain(text);
      }
      for (const text of [...sourceAndLater, forkPrompt, forkReply, childPrompt]) {
        expect(claudeModelInputText(childRequest)).toContain(text);
      }
      for (const text of sourceAndLater) {
        expect(sourceRows.filter((row) => row.includes(text))).toHaveLength(1);
      }
      const childRows = conversationalRows(await waitForNativeTranscript(profile, forkSessionId, childReply));
      for (const text of [...sourceAndLater, forkPrompt, forkReply, childPrompt, childReply]) {
        expect(childRows.filter((row) => row.includes(text))).toHaveLength(1);
      }
      const source = await fixture.client.getMessages(sourceChatId);
      expect(userContents(source.messages)).toEqual([sourcePrompt, laterPrompt]);
      expect(assistantContents(source.messages)).toEqual(expect.arrayContaining([sourceReply, laterReply]));
      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([sourcePrompt, laterPrompt, forkPrompt, childPrompt]);
      const forkReplies = assistantContents(fork.messages);
      for (const reply of [sourceReply, laterReply, forkReply, childReply]) {
        expect(forkReplies.filter((text) => text === reply)).toHaveLength(1);
      }
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment,
      prepareWorkspace: (dirs) => profile.install(dirs.home),
    });
  }, 120_000);

  test('forks a point inside the inherited replies of a native-forked child of a Reloaded source before Reload', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const mark = testEnvironment.model.markRequests();
    const sourcePrompt = marker('NESTED_SOURCE_PROMPT');
    const sourceReply = marker('NESTED_SOURCE_REPLY');
    const laterPrompt = marker('NESTED_LATER_PROMPT');
    const laterReply = marker('NESTED_LATER_REPLY');
    const forkPrompt = marker('NESTED_FORK_PROMPT');
    const forkReply = marker('NESTED_FORK_REPLY');
    const pointPrompt = marker('NESTED_POINT_PROMPT');
    const pointReply = marker('NESTED_POINT_REPLY');
    for (const reply of [sourceReply, laterReply, forkReply, pointReply]) {
      testEnvironment.model.scriptTurn([claudeText(reply)]);
    }

    await withIntegrationFixture('claude-scripted-fork-nested-point', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      let cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: sourcePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: first.turnId, marker: sourceReply, afterIndex: cursor,
      });
      cursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: sourceChatId,
        command: laterPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: second.turnId, marker: laterReply, afterIndex: cursor,
      });
      const liveSource = await assistantProviderRows(fixture, sourceChatId);
      await reloadUntilNativeContains(fixture, sourceChatId, laterReply);
      const reloadedSource = await waitForNativePositions(fixture, sourceChatId);
      expect(reloadedSource.map((row) => [row.content, row.meta.entryId]))
        .toEqual(liveSource.map((row) => [row.content, row.meta.entryId]));
      const inheritedMeta = reloadedSource.find((row) => row.content === laterReply)?.meta;
      if (typeof inheritedMeta?.entryId !== 'string') throw new Error('Missing native entry for the source reply.');

      cursor = fixture.client.markEvents();
      const forkChatId = fixture.newChatId();
      const fork = await fixture.client.forkRunChat({
        sourceChatId,
        chatId: forkChatId,
        command: forkPrompt,
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
      });
      await waitForVisibleResponse({
        fixture, chatId: forkChatId, turnId: fork.turnId, marker: forkReply, afterIndex: cursor,
      });
      await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'claude',
      });
      await waitForNativeFileContains(fixture.dirs.workspace, forkChatId, forkReply);
      const nativeChild = await assistantProviderRows(fixture, forkChatId);
      expect(nativeChild.find((row) => row.content === forkReply)?.meta.lineNumber).toBeUndefined();
      expect(await nativeEntryLine(fixture.dirs.workspace, forkChatId, inheritedMeta.entryId))
        .not.toBe(inheritedMeta.lineNumber);

      const forked = await fixture.client.getMessages(forkChatId);
      expect(userContents(forked.messages)).toEqual([sourcePrompt, laterPrompt, forkPrompt]);
      const inherited = forked.messages.find(({ message }) =>
        message.type === 'assistant-message' && message.content === laterReply);
      if (!inherited) throw new Error('Missing inherited reply in the native-forked child.');
      const pointChatId = fixture.newChatId();
      await fixture.client.forkChat({
        sourceChatId: forkChatId,
        chatId: pointChatId,
        transcriptViewId: forked.transcriptViewId,
        upToOrdinal: inherited.ordinal,
      });
      const point = await fixture.client.getMessages(pointChatId);
      expect(userContents(point.messages)).toEqual([sourcePrompt, laterPrompt]);
      expect(assistantContents(point.messages)).toEqual([sourceReply, laterReply]);

      cursor = fixture.client.markEvents();
      const pointTurn = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: pointChatId,
        command: pointPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId: pointChatId, turnId: pointTurn.turnId, marker: pointReply, afterIndex: cursor,
      });
      const requests = testEnvironment.model.requestsSince(mark);
      expect(requests).toHaveLength(4);
      const pointInput = claudeModelInputText(requests[3]);
      for (const text of [sourcePrompt, sourceReply, laterPrompt, laterReply, pointPrompt]) {
        expect(pointInput).toContain(text);
      }
      for (const text of [forkPrompt, forkReply]) {
        expect(pointInput).not.toContain(text);
      }
      expect(userContents((await fixture.client.getMessages(pointChatId)).messages))
        .toEqual([sourcePrompt, laterPrompt, pointPrompt]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);

  test('reloads a prompted fork of a chat handed off to Claude without repeating the carried history', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const mark = testEnvironment.model.markRequests();
    const directPrompts = ['carried-first', 'carried-second'];
    const claudePrompt = marker('CARRIED_CLAUDE_PROMPT');
    const claudeReply = marker('CARRIED_CLAUDE_REPLY');
    const forkPrompt = marker('CARRIED_FORK_PROMPT');
    const forkReply = marker('CARRIED_FORK_REPLY');
    const laterPrompt = marker('CARRIED_LATER_PROMPT');
    const laterReply = marker('CARRIED_LATER_REPLY');
    for (const reply of [claudeReply, forkReply, laterReply]) {
      testEnvironment.model.scriptTurn([claudeText(reply)]);
    }
    const prefix = expectedCarriedInput(directPrompts.flatMap((prompt) => [prompt, `echo:${prompt}`]), '');
    const count = (text: string, needle: string) => text.split(needle).length - 1;

    await withIntegrationFixture('claude-scripted-fork-carried-reload', async (fixture) => {
      const { client } = fixture;
      const sourceChatId = fixture.newChatId();
      const first = await client.startDirectChat({
        chatId: sourceChatId,
        content: directPrompts[0],
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await client.waitForTurnTerminal(sourceChatId, first.turnId);
      const second = await client.runDirectChat({
        chatId: sourceChatId,
        content: directPrompts[1],
        agent: fixture.directAgents.openAi,
      });
      await client.waitForTurnTerminal(sourceChatId, second.turnId);

      const target = liveClaudeStartRequest({
        chatId: sourceChatId, projectPath: fixture.dirs.project, command: claudePrompt,
      });
      if (!target.model) throw new Error('Synthetic handoff model is required.');
      const snapshot = await client.getChatSnapshot(sourceChatId);
      let cursor = client.markEvents();
      const handedOff = await client.runChat({
        chatId: sourceChatId,
        command: claudePrompt,
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: snapshot.chat.agentOwnershipEpoch,
          target: {
            agentId: 'claude', model: target.model, permissionMode: target.permissionMode,
            thinkingMode: target.thinkingMode, agentSettings: target.agentSettings,
          },
        },
      });
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: handedOff.turnId, marker: claudeReply, afterIndex: cursor,
      });
      const handoffInput = testEnvironment.model.requestsSince(mark)[0].lastUserText;
      expect(count(handoffInput, prefix)).toBe(1);
      expect(count(handoffInput, claudePrompt)).toBe(1);

      const forkChatId = fixture.newChatId();
      cursor = client.markEvents();
      const fork = await client.forkRunChat({
        sourceChatId,
        chatId: forkChatId,
        command: forkPrompt,
        expectedSource: await client.captureForkSource(sourceChatId),
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
      });
      await waitForVisibleResponse({
        fixture, chatId: forkChatId, turnId: fork.turnId, marker: forkReply, afterIndex: cursor,
      });
      const forkRequest = testEnvironment.model.requestsSince(mark)[1];
      expect(count(forkRequest.lastUserText, forkPrompt)).toBe(1);
      expect(count(forkRequest.lastUserText, prefix)).toBe(0);
      for (const prompt of directPrompts) {
        expect(count(claudeModelInputText(forkRequest), prompt)).toBe(2);
        expect(count(claudeModelInputText(forkRequest), `echo:${prompt}`)).toBe(1);
      }

      const reloaded = await client.reloadChat(forkChatId);
      expect(userContents(reloaded.messages)).toEqual([...directPrompts, claudePrompt, forkPrompt]);
      cursor = client.markEvents();
      const later = await client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: laterPrompt,
      }));
      await waitForVisibleResponse({
        fixture, chatId: forkChatId, turnId: later.turnId, marker: laterReply, afterIndex: cursor,
      });
      const requests = testEnvironment.model.requestsSince(mark);
      expect(requests).toHaveLength(3);
      const laterInput = claudeModelInputText(requests[2]);
      expect(count(requests[2].lastUserText, prefix)).toBe(0);
      for (const prompt of directPrompts) {
        expect(count(laterInput, prompt)).toBe(2);
        expect(count(laterInput, `echo:${prompt}`)).toBe(1);
      }
      for (const text of [claudePrompt, claudeReply, forkPrompt, forkReply, laterPrompt]) {
        expect(count(laterInput, text)).toBe(1);
      }
      expect(count(laterInput, laterReply)).toBe(0);
      const afterReload = await client.getMessages(forkChatId);
      expect(userContents(afterReload.messages)).toEqual([...directPrompts, claudePrompt, forkPrompt, laterPrompt]);
      const afterReloadReplies = assistantContents(afterReload.messages);
      for (const reply of [claudeReply, forkReply, laterReply]) {
        expect(afterReloadReplies.filter((text) => text === reply)).toHaveLength(1);
      }
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);

  test('keeps earlier messages once when a prompted whole fork of a compacted chat is Reloaded', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const mark = testEnvironment.model.markRequests();
    const prompts = [marker('COMPACT_EARLY_PROMPT'), marker('COMPACT_MIDDLE_PROMPT'), marker('COMPACT_TRIGGER_PROMPT')];
    const replies = [marker('COMPACT_EARLY_REPLY'), marker('COMPACT_MIDDLE_REPLY'), marker('COMPACT_TRIGGER_REPLY')];
    const [earlyPrompt, middlePrompt, triggerPrompt] = prompts;
    const [earlyReply, middleReply, triggerReply] = replies;
    const summary = marker('COMPACT_SUMMARY');
    const forkPrompt = marker('COMPACT_FORK_PROMPT');
    const forkReply = marker('COMPACT_FORK_REPLY');
    const model = 'integration-context-model[922k]';
    const compactionTurn = (request: { readonly lastUserText: string }) => {
      if (request.lastUserText.includes(triggerPrompt)) {
        testEnvironment.model.scriptTurn([claudeText(forkReply)]);
        return [claudeText(triggerReply)];
      }
      testEnvironment.model.scriptTurn(compactionTurn);
      return [claudeText(summary)];
    };
    testEnvironment.model.scriptTurn([claudeText(earlyReply)]);
    testEnvironment.model.scriptTurn([claudeText(middleReply)], { inputTokens: 900_000 });
    testEnvironment.model.scriptTurn(compactionTurn);

    await withIntegrationFixture('claude-scripted-fork-compacted-reload', async (fixture) => {
      const note = 'Synthetic context entry for the scripted fork compaction test.';
      const settled = async (chatId: string, turn: { turnId: string }, reply: string, cursor: number) =>
        waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const native = async (chatId: string) => {
        await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'claude' });
        return readClaudeEntries((await readClaudeChat(fixture.dirs.workspace, chatId)).nativeSession.value.path);
      };
      const expectTranscript = (messages: readonly TranscriptMessage[], expectedPrompts: readonly string[], expectedReplies: readonly string[]) => {
        expect(markerRows(userContents(messages), expectedPrompts)).toEqual(expectedPrompts.map((text) => [text]));
        expect(markerRows(assistantContents(messages), expectedReplies)).toEqual(expectedReplies.map((text) => [text]));
        expect(messagesOfType(messages, 'compaction').map((row) => row.summary.includes(summary))).toEqual([true]);
      };
      const sourceChatId = fixture.newChatId();
      let cursor = fixture.client.markEvents();
      const early = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId: sourceChatId,
          projectPath: fixture.dirs.project,
          command: `${earlyPrompt}\n${`${note}\n`.repeat(4_000)}`,
          permissionMode: 'bypassPermissions',
        }),
        model,
      });
      await settled(sourceChatId, early, earlyReply, cursor);
      for (const [command, reply] of [[middlePrompt, middleReply], [triggerPrompt, triggerReply]] as const) {
        cursor = fixture.client.markEvents();
        const turn = await fixture.client.runChat({
          ...liveClaudeRunRequest({ chatId: sourceChatId, command, permissionMode: 'bypassPermissions' }),
          model,
        });
        await settled(sourceChatId, turn, reply, cursor);
      }

      expectTranscript((await fixture.client.getMessages(sourceChatId)).messages, prompts, replies);
      expect((await native(sourceChatId)).filter((entry) => entry.subtype === 'compact_boundary')).toHaveLength(1);
      const sourceRequests = testEnvironment.model.requestsSince(mark);
      expect(sourceRequests.length).toBeGreaterThanOrEqual(4);
      expect(sourceRequests.slice(2, -1).length).toBeGreaterThanOrEqual(1);
      expect(sourceRequests.slice(2, -1).every((request) => !request.lastUserText.includes(triggerPrompt))).toBe(true);

      cursor = fixture.client.markEvents();
      const forkChatId = fixture.newChatId();
      const fork = await fixture.client.forkRunChat({
        sourceChatId,
        chatId: forkChatId,
        command: forkPrompt,
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
      });
      await settled(forkChatId, fork, forkReply, cursor);
      await waitForNativeFileContains(fixture.dirs.workspace, forkChatId, forkReply);
      const forkedNative = JSON.stringify(await native(forkChatId));
      for (const text of [...prompts, ...replies, forkPrompt, forkReply]) {
        expect(forkedNative.includes(text)).toBe(true);
      }
      expect(testEnvironment.model.requestsSince(mark)).toHaveLength(sourceRequests.length + 1);

      const forkPrompts = [...prompts, forkPrompt];
      const forkReplies = [...replies, forkReply];
      expectTranscript((await fixture.client.getMessages(forkChatId)).messages, forkPrompts, forkReplies);
      const reloaded = await reloadUntilNativeHasRows(fixture, forkChatId,
        (rows) => assistantContents(rows).some((content) => content.includes(forkReply)), forkReply);
      expectTranscript(reloaded.messages, forkPrompts, forkReplies);

      const nestedChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, forkChatId, nestedChatId);
      expectTranscript((await fixture.client.getMessages(nestedChatId)).messages, forkPrompts, forkReplies);
      expect(testEnvironment.model.requestsSince(mark)).toHaveLength(sourceRequests.length + 1);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);
});

function markerRows(contents: readonly string[], markers: readonly string[]): string[][] {
  return contents.map((content) => markers.filter((marker) => content.includes(marker)));
}

function marker(label: string): string {
  return `SCRIPTED_CLAUDE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

async function retryAfterRelease<T>(attempt: () => Promise<T>): Promise<T> {
  const deadline = performance.now() + 10_000;
  for (;;) {
    try {
      return await attempt();
    } catch (error) {
      if (!(error instanceof GarconApiError) || error.status !== 409 || !isRecord(error.body)
        || error.body.errorCode !== 'OWNERSHIP_TRANSFER_PENDING' || error.body.retryable !== true
        || performance.now() >= deadline) throw error;
    }
    await Bun.sleep(10);
  }
}

async function waitForNativeTranscript(
  profile: ReturnType<typeof relocatedClaudeProfile>,
  sessionId: string,
  marker: string,
): Promise<ClaudeTranscriptEntry[]> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const entries = await profile.transcript(sessionId);
    if (conversationalRows(entries).some((row) => row.includes(marker))) return entries;
    await Bun.sleep(25);
  }
  throw new Error(`Claude native transcript for session ${sessionId} never contained ${marker}.`);
}

interface AssistantProviderRow {
  readonly content: string;
  readonly meta: Readonly<Record<string, unknown>>;
}

async function assistantProviderRows(fixture: IntegrationFixture, chatId: string): Promise<AssistantProviderRow[]> {
  return readPublicationLedger(fixture.dirs.workspace, chatId).rows.map(decodeStoredLedgerRow).flatMap((row) =>
    row.kind !== 'provider-row' || row.message.type !== 'assistant-message'
      ? []
      : [{ content: row.message.content, meta: { ...(row.providerMeta ?? {}) } }]);
}

async function waitForNativePositions(fixture: IntegrationFixture, chatId: string): Promise<AssistantProviderRow[]> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  for (;;) {
    const rows = await assistantProviderRows(fixture, chatId);
    if (rows.length > 0
      && rows.every((row) => typeof row.meta.entryId === 'string' && typeof row.meta.lineNumber === 'number')) {
      return rows;
    }
    if (Date.now() >= deadline) {
      throw new Error(`Reload of ${chatId} did not record native positions for its replies.`);
    }
    await Bun.sleep(25);
  }
}

async function nativeEntryLine(workspace: string, chatId: string, entryId: string): Promise<number> {
  const chat = await readClaudeChat(workspace, chatId);
  const index = (await readFile(chat.nativeSession.value.path, 'utf8')).split('\n').filter(Boolean)
    .findIndex((line) => (JSON.parse(line) as { uuid?: unknown }).uuid === entryId);
  if (index < 0) throw new Error(`Entry ${entryId} is missing from the native transcript of ${chatId}.`);
  return index + 1;
}

async function prepareUnmaterializedChat(
  fixture: IntegrationFixture,
  chatId: string,
): Promise<void> {
  const agentSessionId = crypto.randomUUID();
  const nativePath = join(fixture.executionDirs.home, `${agentSessionId}.jsonl`);
  await writeFile(nativePath, [
    JSON.stringify({ type: 'mode', sessionId: agentSessionId }),
    JSON.stringify({ type: 'queue-operation', sessionId: agentSessionId }),
    JSON.stringify({ type: 'last-prompt', sessionId: agentSessionId }),
    '',
  ].join('\n'));
  await restartWithSeededChat(fixture, chatId, {
    agentId: 'claude', model: 'haiku', permissionMode: 'bypassPermissions', thinkingMode: 'low',
    agentSessionId,
    nativeSession: {
      ownerId: 'claude', schemaVersion: 1,
      value: { path: nativePath, agentSessionId, modelEndpointId: null },
    },
  });
}

async function waitForFile(path: string): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      await access(path);
      return;
    } catch {
      await Bun.sleep(25);
    }
  }
  throw new Error(`Claude never created ${path}.`);
}

async function waitForNativeFileContains(
  workspace: string,
  chatId: string,
  marker: string,
): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      const chat = await readClaudeChat(workspace, chatId);
      if ((await readFile(chat.nativeSession.value.path, 'utf8')).includes(marker)) return;
    } catch {
    }
    await Bun.sleep(25);
  }
  throw new Error(`Claude native transcript for ${chatId} never contained ${marker}.`);
}

async function readClaudeChat(workspace: string, chatId: string): Promise<PersistedClaudeChat> {
  const chat = await readClaudeChatRecord(workspace, chatId);
  if (
    typeof chat.agentSessionId !== 'string'
    || !chat.nativeSession?.value.path
  ) {
    throw new Error(`Claude chat ${chatId} has no persisted native path.`);
  }
  return chat as PersistedClaudeChat;
}

async function readClaudeChatRecord(
  workspace: string,
  chatId: string,
): Promise<PersistedClaudeChatRecord> {
  const registry = JSON.parse(await readFile(join(workspace, 'chats.json'), 'utf8')) as {
    sessions: Record<string, PersistedClaudeChatRecord>;
  };
  const chat = registry.sessions[chatId];
  if (!chat) throw new Error(`Claude chat ${chatId} was not persisted.`);
  return chat;
}

async function appendMicrocompaction(chat: PersistedClaudeChat): Promise<void> {
  const raw = await readFile(chat.nativeSession.value.path, 'utf8');
  const entries = raw
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
  const user = entries.find((entry) => entry.type === 'user' && typeof entry.uuid === 'string');
  const assistant = entries.find(
    (entry) => entry.type === 'assistant' && typeof entry.uuid === 'string',
  );
  if (!user || !assistant) throw new Error('Claude transcript lacks a compactable turn.');
  const timestamp = new Date().toISOString();
  const boundaryUuid = crypto.randomUUID();
  const summaryUuid = crypto.randomUUID();
  const appended = [
    { ...user, parentUuid: assistant.uuid },
    { ...assistant, parentUuid: user.uuid },
    {
      type: 'system',
      subtype: 'compact_boundary',
      uuid: boundaryUuid,
      parentUuid: null,
      logicalParentUuid: assistant.uuid,
      sessionId: chat.agentSessionId,
      timestamp,
      isSidechain: false,
      compactMetadata: {
        trigger: 'auto',
        pre_tokens: 200_000,
        preservedMessages: {
          anchorUuid: summaryUuid,
          uuids: [user.uuid, assistant.uuid],
          allUuids: [user.uuid, assistant.uuid],
        },
      },
    },
    {
      type: 'user',
      uuid: summaryUuid,
      parentUuid: boundaryUuid,
      sessionId: chat.agentSessionId,
      timestamp,
      isSidechain: false,
      isCompactSummary: true,
      message: { role: 'user', content: 'Summary: scripted compacted session' },
    },
  ];
  await appendFile(
    chat.nativeSession.value.path,
    `${raw.endsWith('\n') || raw.length === 0 ? '' : '\n'}${appended.map((entry) => JSON.stringify(entry)).join('\n')}\n`,
    'utf8',
  );
}

async function injectOutOfOrderHookAttachments(
  chat: PersistedClaudeChat,
): Promise<{ success: string; error: string }> {
  const entries = await readClaudeEntries(chat.nativeSession.value.path);
  const assistantIndex = entries.findIndex(
    (entry) => entry.type === 'assistant'
      && typeof entry.uuid === 'string'
      && typeof entry.parentUuid === 'string',
  );
  const assistant = entries[assistantIndex];
  if (!assistant || typeof assistant.parentUuid !== 'string') {
    throw new Error('Claude transcript lacks an assistant with a parent graph.');
  }

  const success = crypto.randomUUID();
  const error = crypto.randomUUID();
  const assistantTimestamp = typeof assistant.timestamp === 'string'
    ? Date.parse(assistant.timestamp)
    : Date.now();
  const baseTimestamp = Number.isFinite(assistantTimestamp) ? assistantTimestamp : Date.now();
  const hookEntries = [
    {
      type: 'attachment',
      uuid: success,
      parentUuid: error,
      sessionId: chat.agentSessionId,
      timestamp: new Date(baseTimestamp - 1).toISOString(),
      isSidechain: false,
      attachment: { type: 'hook_success' },
    },
    {
      type: 'attachment',
      uuid: error,
      parentUuid: assistant.parentUuid,
      sessionId: chat.agentSessionId,
      timestamp: new Date(baseTimestamp - 2).toISOString(),
      isSidechain: false,
      attachment: { type: 'hook_non_blocking_error' },
    },
  ];
  entries.splice(assistantIndex, 0, ...hookEntries);
  entries[assistantIndex + hookEntries.length] = { ...assistant, parentUuid: success };
  await writeFile(
    chat.nativeSession.value.path,
    `${entries.map((entry) => JSON.stringify(entry)).join('\n')}\n`,
    'utf8',
  );
  return { success, error };
}

async function readClaudeEntries(path: string): Promise<Record<string, unknown>[]> {
  return (await readFile(path, 'utf8'))
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
}

async function expectIndependentClaudeGraphs(
  workspace: string,
  chatIds: readonly string[],
): Promise<void> {
  const graphs = await Promise.all(chatIds.map((chatId) => readClaudeGraph(workspace, chatId)));
  for (let left = 0; left < graphs.length; left += 1) {
    for (let right = left + 1; right < graphs.length; right += 1) {
      const leftGraph = graphs[left]!;
      const rightGraph = graphs[right]!;
      expect(leftGraph.sessionId).not.toBe(rightGraph.sessionId);
      expect([...leftGraph.uuids].some((uuid) => rightGraph.uuids.has(uuid))).toBe(false);
    }
  }
}

async function readClaudeGraph(workspace: string, chatId: string): Promise<ClaudeGraph> {
  const chat = await readClaudeChat(workspace, chatId);
  expect(chat.nativeSession.ownerId).toBe('claude');
  expect(chat.nativeSession.schemaVersion).toBe(1);
  expect(chat.nativeSession.value.agentSessionId).toBe(chat.agentSessionId);
  expect((await stat(chat.nativeSession.value.path)).mode & 0o777).toBe(0o600);

  const entries = await readClaudeEntries(chat.nativeSession.value.path);
  const uuidEntries = entries.filter(
    (entry): entry is Record<string, unknown> & { uuid: string } =>
      typeof entry.uuid === 'string',
  );
  const uuids = new Set(uuidEntries.map((entry) => entry.uuid));
  expect(uuids.size).toBe(uuidEntries.length);
  expect(uuidEntries.every((entry) =>
    typeof entry.sessionId !== 'string' || entry.sessionId === chat.agentSessionId)).toBe(true);
  expect(uuidEntries.every((entry) =>
    entry.parentUuid === null
    || entry.parentUuid === undefined
    || (typeof entry.parentUuid === 'string' && uuids.has(entry.parentUuid)))).toBe(true);
  return { sessionId: chat.agentSessionId, uuids };
}
